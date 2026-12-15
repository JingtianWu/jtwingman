//! A reply that is only plain-text calls, as real tool calls.

use std::collections::BTreeMap;
use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::ToolCall;
use uuid::Uuid;

use crate::ProtectedRanges;
use crate::ToolNames;
use crate::is_blank;
use crate::is_protected;
use crate::scan::ParseOptions;
use crate::scan::parse_standalone_plain_text_tool_call_blocks;
use crate::sequences::Projection;
use crate::sequences::ScrubOptions;
use crate::sequences::project_scrubbed_plain_text_tool_call_message;

/// What the terminal rule made of a finished reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Normalization {
    Promoted(Projection),
    Scrubbed(Projection),
}

fn promoted_call_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("call_{}", &hex[..24])
}

fn promoted_calls(
    text: &str,
    allowed: &HashSet<String>,
    protected: Option<&ProtectedRanges>,
    line_breaks: Option<&HashSet<usize>>,
) -> Option<Vec<ToolCall>> {
    let blocks =
        parse_standalone_plain_text_tool_call_blocks(text, &ParseOptions::default(), line_breaks)?;
    let ranges = protected.map(|resolve| resolve(text)).unwrap_or_default();
    if blocks
        .iter()
        .any(|block| is_protected(block.start, &ranges))
    {
        return None;
    }
    blocks
        .into_iter()
        .map(|block| {
            allowed.contains(&block.name).then(|| ToolCall {
                is_async: false,
                id: promoted_call_id(),
                name: block.name,
                arguments: block.arguments,
                thought_signature: None,
                execution_mode: None,
            })
        })
        .collect()
}

/// Consecutive text blocks read as one text; their joins count as line breaks.
fn promoted_calls_from_text_parts(
    parts: &[&str],
    allowed: &HashSet<String>,
    protected: Option<&ProtectedRanges>,
) -> Option<Vec<ToolCall>> {
    let text = parts.concat();
    if is_blank(&text) {
        return Some(Vec::new());
    }
    let mut offset = 0;
    let mut line_breaks: HashSet<usize> = parts[..parts.len() - 1]
        .iter()
        .map(|part| {
            offset += part.len();
            offset
        })
        .collect();
    line_breaks.remove(&text.len());
    promoted_calls(&text, allowed, protected, Some(&line_breaks))
}

/// The reply with its text promoted to calls, when all of its text is calls to `allowed` tools;
/// other blocks stay where they are.
pub fn project_standalone_plain_text_tool_call_message(
    message: &AssistantMessage,
    allowed: &HashSet<String>,
    protected: Option<&ProtectedRanges>,
) -> Option<Projection> {
    if allowed.is_empty() {
        return None;
    }
    let mut content = Vec::new();
    let mut source_to_projected = BTreeMap::new();
    let mut promoted_text = false;
    let mut text_parts: Vec<&str> = Vec::new();
    let mut flush = |parts: &mut Vec<&str>, content: &mut Vec<AssistantBlock>| -> bool {
        if parts.is_empty() {
            return true;
        }
        let calls = promoted_calls_from_text_parts(parts, allowed, protected);
        parts.clear();
        let Some(calls) = calls else {
            return false;
        };
        promoted_text |= !calls.is_empty();
        content.extend(calls.into_iter().map(AssistantBlock::ToolCall));
        true
    };
    for (source_index, block) in message.content.iter().enumerate() {
        if let AssistantBlock::Text(text) = block {
            text_parts.push(&text.text);
            continue;
        }
        if !flush(&mut text_parts, &mut content) {
            return None;
        }
        source_to_projected.insert(source_index, content.len());
        content.push(block.clone());
    }
    if !flush(&mut text_parts, &mut content) || !promoted_text {
        return None;
    }
    Some(Projection {
        message: AssistantMessage {
            content,
            stop_reason: StopReason::ToolUse,
            ..message.clone()
        },
        source_to_projected,
    })
}

/// A finished reply's repair: mixed or oversized calls are scrubbed; a reply that is only calls
/// is promoted when it ended normally or for tool use (a cut-off reply can look complete).
pub fn normalize_terminal_message(
    message: &AssistantMessage,
    allow_promotion: bool,
    tool_names: &ToolNames,
    protected: Option<&ProtectedRanges>,
    preserve_empty_text_blocks: bool,
) -> Option<Normalization> {
    if let Some(scrubbed) = project_scrubbed_plain_text_tool_call_message(
        message,
        tool_names,
        protected,
        ScrubOptions {
            preserve_empty_text_blocks,
            ..ScrubOptions::default()
        },
    ) {
        return Some(Normalization::Scrubbed(scrubbed));
    }
    if !allow_promotion
        || message
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
    {
        return None;
    }
    project_standalone_plain_text_tool_call_message(message, &tool_names.0, protected)
        .map(Normalization::Promoted)
}

/// Each promoted call's start, arguments and end.
pub(crate) fn promoted_tool_call_events(message: &AssistantMessage) -> Vec<AssistantMessageEvent> {
    message
        .content
        .iter()
        .enumerate()
        .filter_map(|(content_index, block)| match block {
            AssistantBlock::ToolCall(call) => Some((content_index, call)),
            _ => None,
        })
        .flat_map(|(content_index, call)| {
            let arguments = serde_json::Value::Object(call.arguments.clone()).to_string();
            [
                AssistantMessageEvent::ToolCallStart {
                    content_index,
                    partial: message.clone(),
                },
                AssistantMessageEvent::ToolCallDelta {
                    content_index,
                    delta: arguments,
                    partial: Some(message.clone()),
                },
                AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    tool_call: call.clone(),
                    partial: message.clone(),
                },
            ]
        })
        .collect()
}
