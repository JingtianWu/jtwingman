//! Anthropic's streamed usage as the contract's usage; prices are left to usage records.

use codex_protocol::conversation::ContextUsage;
use codex_protocol::conversation::Usage;
use serde_json::Value;

/// Prompt buckets from `message_start`, kept to prove later context sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptUsage {
    input: u64,
    cache_read: u64,
    cache_write: u64,
}

fn token_count(value: Option<&Value>) -> Option<u64> {
    value?.as_u64()
}

/// A null or absent cache counter is zero; any other non-count is invalid.
fn cache_count(value: Option<&Value>) -> Option<u64> {
    match value {
        None | Some(Value::Null) => Some(0),
        value => token_count(value),
    }
}

fn cache_write_1h(usage: &Value) -> Option<u64> {
    token_count(
        usage
            .get("cache_creation")?
            .get("ephemeral_1h_input_tokens"),
    )
}

fn prompt_usage(usage: &Value) -> Option<PromptUsage> {
    Some(PromptUsage {
        input: token_count(usage.get("input_tokens"))?,
        cache_read: cache_count(usage.get("cache_read_input_tokens"))?,
        cache_write: cache_count(usage.get("cache_creation_input_tokens"))?,
    })
}

enum IterationUsage {
    Absent,
    Invalid,
    /// Anthropic documents the final iteration as the true context window; the top-level
    /// counters stay cumulative billing totals.
    Valid {
        prompt_tokens: u64,
        total_tokens: u64,
    },
}

fn last_iteration_usage(usage: &Value) -> IterationUsage {
    let iterations = match usage.get("iterations") {
        None | Some(Value::Null) => return IterationUsage::Absent,
        Some(Value::Array(iterations)) if !iterations.is_empty() => iterations,
        Some(_) => return IterationUsage::Invalid,
    };
    let Some(iteration @ Value::Object(_)) = iterations.last() else {
        return IterationUsage::Invalid;
    };
    let counts = (
        token_count(iteration.get("input_tokens")),
        token_count(iteration.get("cache_read_input_tokens")),
        token_count(iteration.get("cache_creation_input_tokens")),
        token_count(iteration.get("output_tokens")),
    );
    let (Some(input), Some(cache_read), Some(cache_write), Some(output)) = counts else {
        return IterationUsage::Invalid;
    };
    let prompt_tokens = input + cache_read + cache_write;
    IterationUsage::Valid {
        prompt_tokens,
        total_tokens: prompt_tokens + output,
    }
}

/// One response's billed buckets; absent ones keep earlier values.
#[derive(Default)]
struct BilledUsage {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_write_1h: Option<u64>,
}

/// A response with a compaction iteration bills every iteration; malformed iterations leave the
/// top-level counters in charge.
fn compaction_billed_usage(iterations: Option<&Value>) -> Option<BilledUsage> {
    let iterations = iterations?
        .as_array()
        .filter(|iterations| !iterations.is_empty())?;
    let mut saw_compaction = false;
    let (mut input, mut output, mut cache_read, mut cache_write, mut cache_write_1h_total) =
        (0, 0, 0, 0, 0);
    for iteration in iterations {
        if !iteration.is_object() {
            return None;
        }
        input += token_count(iteration.get("input_tokens"))?;
        output += token_count(iteration.get("output_tokens"))?;
        cache_read += token_count(iteration.get("cache_read_input_tokens"))?;
        cache_write += token_count(iteration.get("cache_creation_input_tokens"))?;
        cache_write_1h_total += cache_write_1h(iteration).unwrap_or_default();
        saw_compaction |= iteration.get("type") == Some(&Value::String("compaction".to_string()));
    }
    saw_compaction.then_some(BilledUsage {
        input: Some(input),
        output: Some(output),
        cache_read: Some(cache_read),
        cache_write: Some(cache_write),
        cache_write_1h: Some(cache_write_1h_total),
    })
}

fn update_total(target: &mut Usage) {
    target.total_tokens = target.input + target.output + target.cache_read + target.cache_write;
}

/// Records `message_start`'s billing buckets, without taking zero placeholders as proof of
/// context size.
pub(crate) fn apply_message_start_usage(target: &mut Usage, usage: &Value) -> Option<PromptUsage> {
    let prompt = prompt_usage(usage);
    let prompt_tokens = prompt
        .map(|prompt| prompt.input + prompt.cache_read + prompt.cache_write)
        .unwrap_or_default();
    if let Some(input) = token_count(usage.get("input_tokens")) {
        target.input = input;
    }
    let output = token_count(usage.get("output_tokens"));
    if let Some(output) = output {
        target.output = output;
    }
    if let Some(cache_read) = cache_count(usage.get("cache_read_input_tokens")) {
        target.cache_read = cache_read;
    }
    if let Some(cache_write) = cache_count(usage.get("cache_creation_input_tokens")) {
        target.cache_write = cache_write;
    }
    if let Some(cache_write_1h) = cache_write_1h(usage) {
        target.cache_write_1h = Some(cache_write_1h);
    }
    update_total(target);
    if prompt_tokens > 0 && output.is_some() {
        target.context_usage = Some(ContextUsage::Available {
            prompt_tokens,
            total_tokens: prompt_tokens + target.output,
        });
    }
    prompt.filter(|_| prompt_tokens > 0)
}

/// Records `message_delta`'s usage: absent or null counters keep the earlier values, and
/// context size is reported only when proven.
pub(crate) fn apply_message_delta_usage(
    target: &mut Usage,
    usage: Option<&Value>,
    message_start_prompt: Option<PromptUsage>,
) {
    let Some(usage) = usage.filter(|usage| usage.is_object()) else {
        return;
    };
    let output = token_count(usage.get("output_tokens"));
    let cache_read = token_count(usage.get("cache_read_input_tokens"));
    let cache_write = token_count(usage.get("cache_creation_input_tokens"));
    let billed = compaction_billed_usage(usage.get("iterations")).unwrap_or_else(|| BilledUsage {
        input: token_count(usage.get("input_tokens")),
        output,
        cache_read,
        cache_write,
        cache_write_1h: cache_write_1h(usage),
    });
    // Absent or null counters keep earlier values, as Anthropic's SDK accumulates them.
    if let Some(input) = billed.input {
        target.input = input;
    }
    if let Some(output) = billed.output {
        target.output = output;
    }
    if let Some(cache_read) = billed.cache_read {
        target.cache_read = cache_read;
    }
    if let Some(cache_write) = billed.cache_write {
        target.cache_write = cache_write;
    }
    if let Some(cache_write_1h) = billed.cache_write_1h {
        target.cache_write_1h = Some(cache_write_1h);
    }
    update_total(target);
    target.context_usage = Some(match last_iteration_usage(usage) {
        IterationUsage::Valid {
            prompt_tokens,
            total_tokens,
        } => ContextUsage::Available {
            prompt_tokens,
            total_tokens,
        },
        IterationUsage::Invalid => ContextUsage::Unavailable,
        IterationUsage::Absent
            if output.is_some()
                && (message_start_prompt.is_some()
                    || ((cache_read.is_some() || cache_write.is_some())
                        && prompt_usage(usage).is_some())) =>
        {
            let prompt_tokens = target.input + target.cache_read + target.cache_write;
            ContextUsage::Available {
                prompt_tokens,
                total_tokens: prompt_tokens + target.output,
            }
        }
        IterationUsage::Absent => ContextUsage::Unavailable,
    });
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
