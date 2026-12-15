//! Turn order providers accept.

use std::collections::HashMap;
use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;

const TOOL_CALLS_OMITTED: &str = "[tool calls omitted]";
const SESSION_BOOTSTRAP: &str = "(session bootstrap)";

fn merge_assistants(previous: &mut AssistantMessage, current: AssistantMessage) {
    previous.content.extend(current.content);
    previous.usage = current.usage;
    previous.stop_reason = current.stop_reason;
    if current.error_message.is_some() {
        previous.error_message = current.error_message;
    }
}

fn user_blocks(content: UserContent) -> Vec<InputBlock> {
    match content {
        UserContent::Blocks(blocks) => blocks,
        UserContent::Text(text) => vec![InputBlock::Text(TextContent {
            text,
            text_signature: None,
        })],
    }
}

fn merge_users(previous: UserMessage, current: UserMessage) -> UserMessage {
    let mut blocks = user_blocks(previous.content);
    blocks.extend(user_blocks(current.content.clone()));
    UserMessage {
        content: UserContent::Blocks(blocks),
        ..current
    }
}

/// Consecutive assistant turns become one.
fn merge_consecutive_assistants(messages: Vec<Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    for message in messages {
        match (out.last_mut(), message) {
            (Some(Message::Assistant(previous)), Message::Assistant(current)) => {
                merge_assistants(previous, current);
            }
            (_, message) => out.push(message),
        }
    }
    out
}

/// Consecutive user turns become one.
fn merge_consecutive_users(messages: Vec<Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    for message in messages {
        match (out.pop(), message) {
            (Some(Message::User(previous)), Message::User(current)) => {
                out.push(Message::User(merge_users(previous, current)));
            }
            (previous, message) => {
                out.extend(previous);
                out.push(message);
            }
        }
    }
    out
}

/// Gemini needs alternating turns: consecutive assistant turns merge.
pub(crate) fn validate_gemini_turns(messages: &mut Vec<Message>) {
    *messages = merge_consecutive_assistants(std::mem::take(messages));
}

/// The ids, and the tool names for each, that results answer before the next assistant turn.
fn following_results(messages: &[Message], index: usize) -> HashMap<String, HashSet<String>> {
    let mut matches: HashMap<String, HashSet<String>> = HashMap::new();
    for message in &messages[index + 1..] {
        match message {
            Message::Assistant(_) => break,
            Message::ToolResult(result) => {
                let id = result.tool_call_id.trim();
                if id.is_empty() {
                    continue;
                }
                let names = matches.entry(id.to_string()).or_default();
                let name = result.tool_name.trim();
                if !name.is_empty() {
                    names.insert(name.to_string());
                }
            }
            Message::User(_) => {}
        }
    }
    matches
}

fn omitted(message: &AssistantMessage) -> Vec<AssistantBlock> {
    if matches!(message.stop_reason, StopReason::Aborted | StopReason::Error) {
        Vec::new()
    } else {
        vec![AssistantBlock::Text(TextContent {
            text: TOOL_CALLS_OMITTED.to_string(),
            text_signature: None,
        })]
    }
}

/// Tool calls no following result answers go; a thinking turn keeps all of its calls or none.
fn strip_dangling_tool_uses(messages: &mut [Message]) {
    for index in 0..messages.len() {
        let results = following_results(messages, index);
        let Message::Assistant(message) = &mut messages[index] else {
            continue;
        };
        if message.content.is_empty()
            || !message
                .content
                .iter()
                .any(|block| matches!(block, AssistantBlock::ToolCall(call) if !call.id.is_empty()))
        {
            continue;
        }
        let has_thinking = message
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::Thinking(_)));
        if has_thinking {
            let resolvable = message.content.iter().all(|block| {
                let AssistantBlock::ToolCall(call) = block else {
                    return true;
                };
                let (id, name) = (call.id.trim(), call.name.trim());
                if id.is_empty() || name.is_empty() {
                    return false;
                }
                results
                    .get(id)
                    .is_some_and(|names| names.is_empty() || names.contains(name))
            });
            if !resolvable {
                message.content = omitted(message);
            }
            continue;
        }
        let before = message.content.len();
        message.content.retain(|block| match block {
            AssistantBlock::ToolCall(call) => {
                let id = call.id.trim();
                !id.is_empty() && results.contains_key(id)
            }
            _ => true,
        });
        if before > 0 && message.content.is_empty() {
            message.content = omitted(message);
        }
    }
}

/// Anthropic needs alternating turns and a result for every call.
pub(crate) fn validate_anthropic_turns(messages: &mut Vec<Message>, merge_users: bool) {
    let mut merged = merge_consecutive_assistants(std::mem::take(messages));
    strip_dangling_tool_uses(&mut merged);
    *messages = if merge_users {
        merge_consecutive_users(merged)
    } else {
        merged
    };
}

/// A conversation must not start with the assistant.
pub(crate) fn assistant_first_ordering(messages: &mut Vec<Message>) {
    if matches!(messages.first(), Some(Message::Assistant(_))) {
        messages.insert(
            0,
            Message::User(UserMessage {
                content: UserContent::Text(SESSION_BOOTSTRAP.to_string()),
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| {
                        i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
                    }),
                runtime_context_carrier: None,
                runtime_context_carrier_retained: None,
            }),
        );
    }
}

#[cfg(test)]
#[path = "turns_tests.rs"]
mod tests;
