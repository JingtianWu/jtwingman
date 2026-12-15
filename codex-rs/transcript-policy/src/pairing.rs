//! Tool calls and their results paired for replay: each result follows its call, a missing one is
//! filled with an error, duplicates and orphans go, and a failed turn goes with its results.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ToolResultMessage;
use serde_json::json;

const SYNTHETIC_DETAIL_KEY: &str = "syntheticMissingToolResult";
const MISSING_RESULT_TEXT: &str = "[JT] missing tool result in session history; inserted synthetic error result for transcript repair.";

/// A call in an assistant turn and the result that answers it.
struct Occurrence {
    content_index: usize,
    id: String,
    name: String,
    result: Option<ToolResultMessage>,
    /// Where the result came from in the original history.
    source_index: Option<usize>,
}

/// An assistant turn with calls, up to the next such turn.
struct Frame {
    start: usize,
    end: usize,
    failed: bool,
    occurrences: Vec<Occurrence>,
    /// The frame's messages that are not results, in order.
    remainder: Vec<usize>,
    /// Results no call of this frame claimed: their index and normalized form.
    unclaimed: Vec<(usize, ToolResultMessage)>,
}

pub(crate) fn calls(message: &Message) -> Vec<(usize, String, String)> {
    let Message::Assistant(assistant) = message else {
        return Vec::new();
    };
    assistant
        .content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            AssistantBlock::ToolCall(call) if !call.id.is_empty() => {
                Some((index, call.id.clone(), call.name.clone()))
            }
            _ => None,
        })
        .collect()
}

fn result_id(result: &ToolResultMessage) -> Option<String> {
    let id = result.tool_call_id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

/// A result without an id answers the frame's only call, as an error.
pub(crate) fn normalize_legacy_id(
    result: &ToolResultMessage,
    calls: &[(usize, String, String)],
) -> ToolResultMessage {
    let mut result = result.clone();
    if result_id(&result).is_some() || calls.len() != 1 {
        return result;
    }
    let (_, id, name) = &calls[0];
    let result_name = result.tool_name.trim();
    let call_name = name.trim();
    if !result_name.is_empty() && !call_name.is_empty() && result_name != call_name {
        return result;
    }
    result.tool_call_id = id.clone();
    result.is_error = true;
    result
}

/// A result's tool name, else the call's, else `unknown`.
fn with_name(mut result: ToolResultMessage, fallback: &str) -> ToolResultMessage {
    if result.tool_name.trim().is_empty() {
        result.tool_name = if fallback.trim().is_empty() {
            "unknown".to_string()
        } else {
            fallback.trim().to_string()
        };
    } else {
        result.tool_name = result.tool_name.trim().to_string();
    }
    result
}

pub(crate) fn is_synthetic_missing(result: &ToolResultMessage) -> bool {
    result.is_error
        && (result
            .details
            .as_ref()
            .and_then(|details| details.get(SYNTHETIC_DETAIL_KEY))
            == Some(&json!(true))
            || result.content.iter().any(
                |block| matches!(block, InputBlock::Text(text) if text.text == MISSING_RESULT_TEXT),
            ))
}

fn missing_result(id: &str, name: &str) -> ToolResultMessage {
    ToolResultMessage {
        tool_call_id: id.to_string(),
        tool_name: if name.is_empty() {
            "unknown".to_string()
        } else {
            name.to_string()
        },
        content: vec![InputBlock::Text(TextContent {
            text: MISSING_RESULT_TEXT.to_string(),
            text_signature: None,
        })],
        details: Some(json!({ SYNTHETIC_DETAIL_KEY: true, "reason": "missing_tool_result" })),
        is_error: true,
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            }),
    }
}

/// Each turn with calls, and the results that answer it.
fn classify(messages: &[Message]) -> Vec<Frame> {
    let starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| !calls(message).is_empty())
        .map(|(index, _)| index)
        .collect();
    let mut frames: Vec<Frame> = Vec::new();
    for (position, &start) in starts.iter().enumerate() {
        let frame_calls = calls(&messages[start]);
        let mut occurrences: Vec<Occurrence> = frame_calls
            .iter()
            .map(|(content_index, id, name)| Occurrence {
                content_index: *content_index,
                id: id.clone(),
                name: name.clone(),
                result: None,
                source_index: None,
            })
            .collect();
        let mut pending: HashMap<String, VecDeque<usize>> = HashMap::new();
        for (index, occurrence) in occurrences.iter().enumerate() {
            pending
                .entry(occurrence.id.clone())
                .or_default()
                .push_back(index);
        }
        let mut synthetic_by_id: HashMap<String, VecDeque<usize>> = HashMap::new();
        let end = starts.get(position + 1).copied().unwrap_or(messages.len());
        let mut remainder = Vec::new();
        let mut unclaimed = Vec::new();
        for (index, message) in messages.iter().enumerate().take(end).skip(start + 1) {
            let Message::ToolResult(result) = message else {
                remainder.push(index);
                continue;
            };
            let normalized = normalize_legacy_id(result, &frame_calls);
            let id = result_id(&normalized);
            let claimed = id
                .as_ref()
                .and_then(|id| pending.get_mut(id))
                .and_then(VecDeque::pop_front);
            if let Some(slot) = claimed {
                let occurrence = &mut occurrences[slot];
                let named = with_name(normalized, &occurrence.name);
                if is_synthetic_missing(&named) {
                    synthetic_by_id
                        .entry(occurrence.id.clone())
                        .or_default()
                        .push_back(slot);
                }
                occurrence.result = Some(named);
                occurrence.source_index = Some(index);
                continue;
            }
            let Some(id) =
                id.filter(|id| occurrences.iter().any(|occurrence| &occurrence.id == id))
            else {
                unclaimed.push((index, normalized));
                continue;
            };
            // A duplicate: a real result replaces a synthetic one; otherwise it goes.
            if !is_synthetic_missing(&normalized)
                && let Some(slot) = synthetic_by_id.get_mut(&id).and_then(VecDeque::pop_front)
            {
                let occurrence = &mut occurrences[slot];
                occurrence.result = Some(with_name(normalized, &occurrence.name));
                occurrence.source_index = Some(index);
            }
        }
        let failed = matches!(
            &messages[start],
            Message::Assistant(assistant)
                if matches!(assistant.stop_reason, StopReason::Error | StopReason::Aborted)
        );
        frames.push(Frame {
            start,
            end,
            failed,
            occurrences,
            remainder,
            unclaimed,
        });
    }
    // A displaced result crosses frames only when one unresolved call can own it.
    let mut unresolved: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for frame_index in 0..frames.len() {
        for (slot, occurrence) in frames[frame_index].occurrences.iter().enumerate() {
            if occurrence.result.as_ref().is_none_or(is_synthetic_missing) {
                unresolved
                    .entry(occurrence.id.clone())
                    .or_default()
                    .push((frame_index, slot));
            }
        }
        let records = std::mem::take(&mut frames[frame_index].unclaimed);
        for (index, record) in records {
            let candidates: Vec<(usize, usize)> = result_id(&record)
                .and_then(|id| unresolved.get(&id))
                .map(|candidates| {
                    candidates
                        .iter()
                        .copied()
                        .filter(
                            |(frame, slot)| match &frames[*frame].occurrences[*slot].result {
                                None => true,
                                Some(result) => {
                                    is_synthetic_missing(result) && !is_synthetic_missing(&record)
                                }
                            },
                        )
                        .collect()
                })
                .unwrap_or_default();
            if let [(frame, slot)] = candidates[..] {
                let occurrence = &mut frames[frame].occurrences[slot];
                occurrence.result = Some(with_name(record, &occurrence.name));
                occurrence.source_index = Some(index);
            }
        }
    }
    frames
}

/// The calls that have a real result: (message index, content index).
pub(crate) fn completed_calls(messages: &[Message]) -> HashSet<(usize, usize)> {
    classify(messages)
        .into_iter()
        .flat_map(|frame| {
            frame.occurrences.into_iter().filter_map(move |occurrence| {
                (occurrence.source_index.is_some()
                    && occurrence
                        .result
                        .as_ref()
                        .is_some_and(|result| !is_synthetic_missing(result)))
                .then_some((frame.start, occurrence.content_index))
            })
        })
        .collect()
}

/// Puts each result after its call, fills in the missing ones, and drops duplicates, orphans and
/// failed turns.
pub(crate) fn repair_pairing(messages: &mut Vec<Message>) {
    let frames = classify(messages);
    let original = std::mem::take(messages);
    let mut out: Vec<Message> = Vec::with_capacity(original.len());
    let mut cursor = 0;
    let push_unframed = |out: &mut Vec<Message>, cursor: &mut usize, end: usize| {
        for message in &original[*cursor..end] {
            // Results outside any call's turn are orphans.
            if !matches!(message, Message::ToolResult(_)) {
                out.push(message.clone());
            }
        }
        *cursor = end;
    };
    for frame in frames {
        push_unframed(&mut out, &mut cursor, frame.start);
        cursor = frame.end;
        if !frame.failed {
            out.push(original[frame.start].clone());
            for occurrence in frame.occurrences {
                out.push(Message::ToolResult(occurrence.result.unwrap_or_else(
                    || missing_result(&occurrence.id, &occurrence.name),
                )));
            }
        }
        for index in frame.remainder {
            out.push(original[index].clone());
        }
    }
    push_unframed(&mut out, &mut cursor, original.len());
    *messages = out;
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
