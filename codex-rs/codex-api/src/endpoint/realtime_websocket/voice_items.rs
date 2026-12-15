//! JT's conversation entries as OpenAI Realtime conversation items.

use codex_history::entry::ContextEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_history::entry::ToolResultEntry;
use codex_protocol::models::ImageDetail;
use serde_json::Value;
use serde_json::json;
use sha1::Digest;
use std::collections::HashSet;

/// Realtime's longest call id.
const MAX_CALL_ID_CHARS: usize = 32;

/// The items one entry becomes, without ids. Content Realtime cannot take, such as audio,
/// reasoning or hosted tools, has no item.
pub(super) fn entry_items(entry: &ConversationEntry) -> Vec<Value> {
    match &entry.body {
        EntryBody::Message(MessageEntry { role, content, .. }) => {
            let role = match role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
            };
            message(role, content).into_iter().collect()
        }
        // Realtime has no developer role.
        EntryBody::Context(ContextEntry { content, .. }) => {
            message("system", content).into_iter().collect()
        }
        EntryBody::ToolCall(call) => vec![function_call(call)],
        EntryBody::ToolResult(result) => tool_result_items(result),
        EntryBody::Thinking(_)
        | EntryBody::AgentMessage(_)
        | EntryBody::HostedTool(_)
        | EntryBody::Compaction(_)
        | EntryBody::Configuration(_)
        | EntryBody::Provider(_) => Vec::new(),
    }
}

/// The provider id of an entry's `index`th item: Realtime ids are at most 32 characters, so
/// JT's ids are hashed, the same way every time.
pub(super) fn item_id(entry_id: &str, index: usize) -> String {
    let digest = sha1::Sha1::digest(format!("{entry_id}:{index}"));
    let hash = format!("{digest:x}");
    format!("jt{}", &hash[..30])
}

/// The call id Realtime gets: one over its limit, such as another provider's, becomes the start
/// of its SHA-256, the same way every time, so a call and its result still match.
pub(super) fn wire_call_id(call_id: &str) -> String {
    if call_id.chars().count() <= MAX_CALL_ID_CHARS {
        return call_id.to_string();
    }
    let digest = sha2::Sha256::digest(call_id.as_bytes());
    format!("{digest:x}")[..MAX_CALL_ID_CHARS].to_string()
}

fn message(role: &str, content: &[EntryContent]) -> Option<Value> {
    let text_type = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    let mut parts = content
        .iter()
        .filter_map(|block| match block {
            EntryContent::Text { text } => Some(json!({"type": text_type, "text": text})),
            EntryContent::Image { url, detail } if role == "user" => {
                Some(image_content(url, *detail))
            }
            EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
        })
        .collect::<Vec<_>>();
    // Text is one Realtime content part, even when the record holds several fragments.
    if parts.len() > 1 && parts.iter().all(|part| part["type"] == text_type) {
        let text = parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        parts = vec![json!({"type": text_type, "text": text})];
    }
    (!parts.is_empty()).then(|| json!({"type": "message", "role": role, "content": parts}))
}

pub(super) fn image_content(url: &str, detail: Option<ImageDetail>) -> Value {
    let mut image = json!({"type": "input_image", "image_url": url});
    if let Some(detail) = detail {
        // Realtime has no original resolution.
        let detail = match detail {
            ImageDetail::Auto => "auto",
            ImageDetail::Low => "low",
            ImageDetail::High | ImageDetail::Original => "high",
        };
        image["detail"] = json!(detail);
    }
    image
}

/// Realtime has only function tools, so a freeform tool's input travels in an `input` string.
fn function_call(call: &ToolCallEntry) -> Value {
    let arguments = match call.kind {
        ToolKind::Freeform => json!({"input": call.arguments}).to_string(),
        ToolKind::Function | ToolKind::Search => call.arguments.clone(),
    };
    json!({
        "type": "function_call",
        "name": call.name,
        "call_id": call.call_id.as_deref().map(wire_call_id),
        "arguments": arguments,
    })
}

/// A result keeps its call's correlation; its images follow as user messages, since a
/// Realtime function output is text, each with a text part naming it as that result's image.
fn tool_result_items(result: &ToolResultEntry) -> Vec<Value> {
    let call_id = result.call_id.as_deref().filter(|id| !id.is_empty());
    let label = match call_id {
        Some(call_id) => format!("Tool result image call_id={}", wire_call_id(call_id)),
        None => "Tool result image".to_string(),
    };
    let mut images = Vec::new();
    let text = match &result.output {
        ToolOutput::Text(text) => text.clone(),
        ToolOutput::Blocks(blocks) => {
            let mut texts = Vec::new();
            for block in blocks {
                match block {
                    ToolOutputBlock::Text { text } => texts.push(text.clone()),
                    ToolOutputBlock::Image { url, detail } => images.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": [
                            {"type": "input_text", "text": label},
                            image_content(url, *detail),
                        ],
                    })),
                    // Kept in the result rather than dropped.
                    ToolOutputBlock::Audio { .. } => {
                        texts.push(serde_json::to_string(block).unwrap_or_default());
                    }
                    // Another model's provider state, which voice cannot read.
                    ToolOutputBlock::ProviderState(_) => {}
                }
            }
            texts.join("\n")
        }
    };
    let item = match call_id {
        Some(call_id) => {
            json!({"type": "function_call_output", "call_id": wire_call_id(call_id), "output": text})
        }
        None => json!({
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": text}],
        }),
    };
    std::iter::once(item).chain(images).collect()
}

pub(super) struct Diff {
    pub(super) to_remove: Vec<String>,
    /// Each with the item it follows; `None` is the start.
    pub(super) to_create: Vec<(Option<String>, String)>,
    /// Items in both, with the item they follow.
    pub(super) kept: Vec<(Option<String>, String)>,
}

/// What changes one item list into another: the longest common subsequence stays, the rest of the
/// old list is removed and the rest of the new one created after its predecessor.
pub(super) fn compute_diff(old: &[String], new: &[String]) -> Diff {
    let (n, m) = (old.len(), new.len());
    let mut lengths = vec![vec![0usize; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            lengths[i][j] = if old[i - 1] == new[j - 1] {
                lengths[i - 1][j - 1] + 1
            } else {
                lengths[i - 1][j].max(lengths[i][j - 1])
            };
        }
    }
    let mut common = HashSet::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if old[i - 1] == new[j - 1] {
            common.insert(old[i - 1].clone());
            i -= 1;
            j -= 1;
        } else if lengths[i - 1][j] > lengths[i][j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    let to_remove = old
        .iter()
        .filter(|id| !common.contains(*id))
        .cloned()
        .collect();
    let mut to_create = Vec::new();
    let mut kept = Vec::new();
    let mut previous = None;
    for id in new {
        if common.contains(id) {
            kept.push((previous.clone(), id.clone()));
        } else {
            to_create.push((previous.clone(), id.clone()));
        }
        previous = Some(id.clone());
    }
    Diff {
        to_remove,
        to_create,
        kept,
    }
}

#[cfg(test)]
#[path = "voice_items_tests.rs"]
mod tests;
