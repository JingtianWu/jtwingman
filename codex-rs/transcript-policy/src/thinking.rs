//! Reasoning left out of replayed history.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::TextContent;

/// What an assistant turn that held only reasoning reads once its reasoning is gone.
const OMITTED_REASONING: &str = "[assistant reasoning omitted]";

/// Strips a turn's thinking; a turn left empty keeps a non-empty text block, since provider
/// converters drop blank ones.
fn strip_thinking(message: &mut AssistantMessage) {
    let before = message.content.len();
    message
        .content
        .retain(|block| !matches!(block, AssistantBlock::Thinking(_)));
    if message.content.len() != before && message.content.is_empty() {
        message.content.push(AssistantBlock::Text(TextContent {
            text: OMITTED_REASONING.to_string(),
            text_signature: None,
        }));
    }
}

fn latest_index(messages: &[Message], wanted: fn(&Message) -> bool) -> Option<usize> {
    messages.iter().rposition(wanted)
}

fn is_assistant(message: &Message) -> bool {
    matches!(message, Message::Assistant(_))
}

fn is_user(message: &Message) -> bool {
    matches!(message, Message::User(_))
}

/// Drops thinking from every assistant turn but the latest, whose signed reasoning providers
/// may need to continue.
pub(crate) fn drop_thinking_blocks(messages: &mut [Message]) {
    let latest = latest_index(messages, is_assistant);
    for (index, message) in messages.iter_mut().enumerate() {
        if let Message::Assistant(assistant) = message
            && Some(index) != latest
        {
            strip_thinking(assistant);
        }
    }
}

/// The reasoning of the tool-calling turn now in progress stays: the first assistant turn after
/// the latest user turn, while its results follow.
fn is_current_tool_turn(messages: &[Message], index: usize, latest_user: Option<usize>) -> bool {
    let Some(Message::Assistant(message)) = messages.get(index) else {
        return false;
    };
    if latest_user.is_some_and(|latest_user| index < latest_user)
        || !message
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
    {
        return false;
    }
    for earlier in messages[..index].iter().rev() {
        match earlier {
            Message::User(_) => break,
            Message::Assistant(_) => return false,
            Message::ToolResult(_) => {}
        }
    }
    for later in &messages[index + 1..] {
        match later {
            Message::ToolResult(_) => return true,
            Message::User(_) => return false,
            Message::Assistant(_) => {}
        }
    }
    false
}

/// Whether the latest assistant turn's reasoning is still live: it ends the conversation or is the
/// tool-calling turn in progress.
pub(crate) fn preserve_latest_assistant_thinking(messages: &[Message]) -> bool {
    let Some(latest) = latest_index(messages, is_assistant) else {
        return false;
    };
    latest + 1 == messages.len()
        || is_current_tool_turn(messages, latest, latest_index(messages, is_user))
}

/// Thinking that cannot be replayed (no signature) goes, except in the latest assistant turn when
/// `preserve_latest`.
pub(crate) fn strip_invalid_thinking_signatures(messages: &mut [Message], preserve_latest: bool) {
    let latest = preserve_latest
        .then(|| latest_index(messages, is_assistant))
        .flatten();
    for (index, message) in messages.iter_mut().enumerate() {
        let Message::Assistant(assistant) = message else {
            continue;
        };
        if Some(index) == latest {
            continue;
        }
        let before = assistant.content.len();
        assistant.content.retain(|block| match block {
            AssistantBlock::Thinking(thinking) => thinking
                .thinking_signature
                .as_deref()
                .is_some_and(|signature| !signature.trim().is_empty()),
            _ => true,
        });
        if assistant.content.len() != before && assistant.content.is_empty() {
            assistant.content.push(AssistantBlock::Text(TextContent {
                text: OMITTED_REASONING.to_string(),
                text_signature: None,
            }));
        }
    }
}

/// Drops reasoning from history but the current tool-calling turn's.
pub(crate) fn drop_reasoning_from_history(messages: &mut [Message]) {
    let latest_user = latest_index(messages, is_user);
    let keep: Vec<bool> = (0..messages.len())
        .map(|index| is_current_tool_turn(messages, index, latest_user))
        .collect();
    for (index, message) in messages.iter_mut().enumerate() {
        if let Message::Assistant(assistant) = message
            && !keep[index]
        {
            strip_thinking(assistant);
        }
    }
}

#[cfg(test)]
#[path = "thinking_tests.rs"]
mod tests;
