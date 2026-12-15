//! Shared byte/token truncation for tool and exec output.

use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;
pub use codex_utils_string::approx_bytes_for_tokens;
pub use codex_utils_string::approx_token_count;
pub use codex_utils_string::approx_tokens_from_byte_count;
use codex_utils_string::truncate_middle_chars;
use codex_utils_string::truncate_middle_with_token_budget;

pub use codex_protocol::protocol::TruncationPolicy;

/// Adds the existing 20% allowance for serialization and headers.
/// Saved history budgets already include this allowance.
pub fn with_serialization_allowance(policy: TruncationPolicy) -> TruncationPolicy {
    policy * 1.2
}

pub fn formatted_truncate_text(content: &str, policy: TruncationPolicy) -> String {
    if content.len() <= policy.byte_budget() {
        return content.to_string();
    }

    let original_token_count = approx_token_count(content);
    let total_lines = content.lines().count();
    let result = truncate_text(content, policy);
    format!(
        "Warning: truncated output (original token count: {original_token_count})\nTotal output lines: {total_lines}\n\n{result}"
    )
}

pub fn truncate_text(content: &str, policy: TruncationPolicy) -> String {
    match policy {
        TruncationPolicy::Bytes(bytes) => truncate_middle_chars(content, bytes),
        TruncationPolicy::Tokens(tokens) => truncate_middle_with_token_budget(content, tokens).0,
    }
}

/// Applies the byte/token budget to a tool's output without changing its media ordering.
pub fn truncate_tool_output(
    output: &mut ToolOutput,
    policy: TruncationPolicy,
    estimate_audio_token_count: impl Fn(&str) -> usize,
) {
    match output {
        ToolOutput::Text(text) => *text = truncate_text(text, policy),
        ToolOutput::Blocks(blocks) => {
            *blocks =
                truncate_tool_output_blocks_with_policy(blocks, policy, estimate_audio_token_count);
        }
    }
}

pub fn formatted_truncate_text_blocks_with_policy(
    blocks: &[ToolOutputBlock],
    policy: TruncationPolicy,
) -> (Vec<ToolOutputBlock>, Option<usize>) {
    let text_segments = blocks
        .iter()
        .filter_map(|block| match block {
            ToolOutputBlock::Text { text } => Some(text.as_str()),
            ToolOutputBlock::Image { .. }
            | ToolOutputBlock::Audio { .. }
            | ToolOutputBlock::ProviderState(_) => None,
        })
        .collect::<Vec<_>>();

    if text_segments.is_empty() {
        return (blocks.to_vec(), None);
    }

    let mut combined = String::new();
    for text in &text_segments {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(text);
    }

    if combined.len() <= policy.byte_budget() {
        return (blocks.to_vec(), None);
    }

    let original_token_count = approx_token_count(&combined);
    let mut out = vec![ToolOutputBlock::Text {
        text: formatted_truncate_text(&combined, policy),
    }];
    out.extend(
        blocks
            .iter()
            .filter(|block| !matches!(block, ToolOutputBlock::Text { .. }))
            .cloned(),
    );

    (out, Some(original_token_count))
}

pub fn truncate_tool_output_blocks_with_policy(
    blocks: &[ToolOutputBlock],
    policy: TruncationPolicy,
    estimate_audio_token_count: impl Fn(&str) -> usize,
) -> Vec<ToolOutputBlock> {
    let mut out: Vec<ToolOutputBlock> = Vec::with_capacity(blocks.len());
    let mut remaining_budget = match policy {
        TruncationPolicy::Bytes(_) => policy.byte_budget(),
        TruncationPolicy::Tokens(_) => policy.token_budget(),
    };
    let mut omitted_text_items = 0usize;
    let mut omitted_audio_items = 0usize;

    for block in blocks {
        match block {
            ToolOutputBlock::Text { text } => {
                // Empty text contributes no model content but still takes a content slot.
                if text.is_empty() {
                    continue;
                }
                if remaining_budget == 0 {
                    omitted_text_items += 1;
                    continue;
                }

                let cost = match policy {
                    TruncationPolicy::Bytes(_) => text.len(),
                    TruncationPolicy::Tokens(_) => approx_token_count(text),
                };

                if cost <= remaining_budget {
                    out.push(ToolOutputBlock::Text { text: text.clone() });
                    remaining_budget = remaining_budget.saturating_sub(cost);
                } else {
                    let snippet_policy = match policy {
                        TruncationPolicy::Bytes(_) => TruncationPolicy::Bytes(remaining_budget),
                        TruncationPolicy::Tokens(_) => TruncationPolicy::Tokens(remaining_budget),
                    };
                    let snippet = truncate_text(text, snippet_policy);
                    if snippet.is_empty() {
                        omitted_text_items += 1;
                    } else {
                        out.push(ToolOutputBlock::Text { text: snippet });
                    }
                    remaining_budget = 0;
                }
            }
            ToolOutputBlock::Audio { url } => {
                let token_cost = estimate_audio_token_count(url);
                let cost = match policy {
                    TruncationPolicy::Bytes(_) => approx_bytes_for_tokens(token_cost),
                    TruncationPolicy::Tokens(_) => token_cost,
                };
                if cost <= remaining_budget {
                    out.push(block.clone());
                    remaining_budget = remaining_budget.saturating_sub(cost);
                } else {
                    omitted_audio_items += 1;
                }
            }
            ToolOutputBlock::Image { .. } | ToolOutputBlock::ProviderState(_) => {
                out.push(block.clone());
            }
        }
    }

    if omitted_text_items > 0 {
        out.push(ToolOutputBlock::Text {
            text: format!("[omitted {omitted_text_items} text items ...]"),
        });
    }
    if omitted_audio_items > 0 {
        out.push(ToolOutputBlock::Text {
            text: format!("[omitted {omitted_audio_items} audio items ...]"),
        });
    }

    out
}

pub fn approx_tokens_from_byte_count_i64(bytes: i64) -> i64 {
    if bytes <= 0 {
        return 0;
    }

    let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
    i64::try_from(approx_tokens_from_byte_count(bytes)).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod truncate_tests;
