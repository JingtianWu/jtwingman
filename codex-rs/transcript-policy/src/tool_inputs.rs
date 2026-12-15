//! Tool calls a replay can carry: calls without an id or with a name the request no longer offers
//! go (a call that already has its result stays), names lose surrounding spaces, and a
//! signed-thinking turn is kept whole or not at all.

use std::collections::HashSet;
use std::sync::LazyLock;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Message;
use regex_lite::Regex;

use crate::pairing::calls;
use crate::pairing::completed_calls;
use crate::pairing::normalize_legacy_id;

const TOOL_NAME_MAX_CHARS: usize = 64;

/// The tool names the request offers, lowercase; none means any.
pub(crate) fn allowed_names(names: &[String]) -> Option<HashSet<String>> {
    let names: HashSet<String> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_lowercase)
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Whether `name` is well formed and among the request's tools.
pub(crate) fn is_allowed_name(name: &str, allowed: Option<&HashSet<String>>) -> bool {
    static NAME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_:.-]+$").ok());
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= TOOL_NAME_MAX_CHARS
        && NAME
            .as_ref()
            .is_some_and(|pattern| pattern.is_match(trimmed))
        && allowed.is_none_or(|allowed| allowed.contains(&trimmed.to_lowercase()))
}

fn has_thinking(message: &AssistantMessage) -> bool {
    message
        .content
        .iter()
        .any(|block| matches!(block, AssistantBlock::Thinking(_)))
}

fn call_ids(message: &AssistantMessage) -> Vec<String> {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantBlock::ToolCall(call) if !call.id.is_empty() => Some(call.id.clone()),
            _ => None,
        })
        .collect()
}

/// Every call of a signed-thinking turn can be replayed as it is.
pub(crate) fn is_replay_safe_thinking_turn(
    message: &AssistantMessage,
    message_index: usize,
    allowed: Option<&HashSet<String>>,
    completed: &HashSet<(usize, usize)>,
) -> bool {
    let mut saw_call = false;
    let mut seen = HashSet::new();
    for (content_index, block) in message.content.iter().enumerate() {
        let AssistantBlock::ToolCall(call) = block else {
            continue;
        };
        saw_call = true;
        let id = call.id.trim();
        let allowed = if completed.contains(&(message_index, content_index)) {
            None
        } else {
            allowed
        };
        if id.is_empty()
            || !seen.insert(id.to_string())
            || !is_allowed_name(&call.name, allowed)
            || call.name.trim() != call.name
        {
            return false;
        }
    }
    saw_call
}

/// The ids of results after `index` up to the next calling turn, and whether any follows a message
/// that is not a result.
fn following_results(messages: &[Message], index: usize) -> (HashSet<String>, bool) {
    let current_calls = calls(&messages[index]);
    let mut ids = HashSet::new();
    let mut saw_other = false;
    let mut displaced = false;
    for message in &messages[index + 1..] {
        match message {
            Message::Assistant(assistant) if !call_ids(assistant).is_empty() => break,
            Message::ToolResult(result) => {
                let result = normalize_legacy_id(result, &current_calls);
                let id = result.tool_call_id.trim();
                if !id.is_empty() {
                    ids.insert(id.to_string());
                    displaced |= saw_other;
                }
            }
            _ => saw_other = true,
        }
    }
    (ids, displaced)
}

pub(crate) fn sanitize_tool_call_inputs(
    messages: &mut Vec<Message>,
    allowed: Option<&HashSet<String>>,
    provider_owned_thinking_replay: bool,
) {
    let completed = completed_calls(messages);
    let original = std::mem::take(messages);
    let mut preserved_ids: HashSet<String> = HashSet::new();
    let mut prior_ids: HashSet<String> = HashSet::new();
    for (index, message) in original.iter().enumerate() {
        let Message::Assistant(assistant) = message else {
            messages.push(message.clone());
            continue;
        };
        let has_calls = assistant
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_)));
        if provider_owned_thinking_replay && has_thinking(assistant) && has_calls {
            // Signed thinking must stay byte-for-byte; keep the turn only when every call can.
            let ids = call_ids(assistant);
            let (_, displaced) = following_results(&original, index);
            if is_replay_safe_thinking_turn(assistant, index, allowed, &completed)
                && ids.iter().all(|id| {
                    !preserved_ids.contains(id) && (!displaced || !prior_ids.contains(id))
                })
            {
                preserved_ids.extend(ids.iter().cloned());
                prior_ids.extend(ids);
                messages.push(message.clone());
            }
            continue;
        }
        let mut assistant = assistant.clone();
        let before = assistant.content.len();
        let mut changed = false;
        let mut kept = Vec::with_capacity(before);
        for (content_index, block) in assistant.content.into_iter().enumerate() {
            let AssistantBlock::ToolCall(mut call) = block else {
                kept.push(block);
                continue;
            };
            let allowed = if completed.contains(&(index, content_index)) {
                None
            } else {
                allowed
            };
            if call.id.trim().is_empty() || !is_allowed_name(&call.name, allowed) {
                changed = true;
                continue;
            }
            let trimmed = call.name.trim();
            if trimmed != call.name {
                call.name = trimmed.to_string();
                changed = true;
            }
            kept.push(AssistantBlock::ToolCall(call));
        }
        if changed && kept.is_empty() {
            continue;
        }
        assistant.content = kept;
        prior_ids.extend(call_ids(&assistant));
        messages.push(Message::Assistant(assistant));
    }
}
