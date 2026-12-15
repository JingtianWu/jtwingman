//! Content cleanup before replay: user content, images, thought signatures and tool results'
//! details.

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::UserContent;

use crate::policy::ThoughtSignatureSanitizing;

/// What a user or tool-result turn left without content reads.
const EMPTY_CONTENT: &str = "[empty content omitted]";

fn is_blank_text(block: &InputBlock) -> bool {
    matches!(block, InputBlock::Text(text) if text.text.trim().is_empty())
}

fn placeholder() -> InputBlock {
    InputBlock::Text(TextContent {
        text: EMPTY_CONTENT.to_string(),
        text_signature: None,
    })
}

/// A signature Gemini can read: base64 that encodes back to itself.
fn is_base64_signature(value: &str) -> bool {
    let compact: String = value.split_whitespace().collect();
    if compact.is_empty()
        || !compact
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=' | '_' | '-'))
    {
        return false;
    }
    let url_safe = compact.contains('-') || compact.contains('_');
    let unpadded = compact.trim_end_matches('=');
    let decoded = if url_safe {
        URL_SAFE_NO_PAD.decode(unpadded)
    } else {
        STANDARD_NO_PAD.decode(unpadded)
    };
    let Ok(bytes) = decoded else {
        return false;
    };
    if bytes.is_empty() {
        return false;
    }
    let encoded = if url_safe {
        URL_SAFE_NO_PAD.encode(&bytes)
    } else {
        STANDARD_NO_PAD.encode(&bytes)
    };
    encoded == unpadded
}

/// User turns lose blank text; empty user turns and token-limited reasoning-only turns go.
pub(crate) fn normalize_replay_content(messages: &mut Vec<Message>) {
    messages.retain_mut(|message| {
        if let Message::Assistant(assistant) = message {
            return !(assistant.stop_reason == StopReason::Length
                && assistant
                    .content
                    .iter()
                    .any(|block| matches!(block, AssistantBlock::Thinking(_)))
                && assistant.content.iter().all(|block| match block {
                    AssistantBlock::Thinking(_) => true,
                    AssistantBlock::Text(text) => text.text.trim().is_empty(),
                    AssistantBlock::ToolCall(_) => false,
                }));
        }
        let Message::User(user) = message else {
            return true;
        };
        match &mut user.content {
            UserContent::Text(text) => !text.trim().is_empty(),
            UserContent::Blocks(blocks) => {
                blocks.retain(|block| !is_blank_text(block));
                !blocks.is_empty()
            }
        }
    });
}

/// Blank text goes from every turn; user and tool-result turns keep a placeholder, assistant
/// turns left empty go unless they carry provider state. Tool calls lose thought signatures the
/// policy says the model cannot read.
pub(crate) fn sanitize_content(
    messages: &mut Vec<Message>,
    preserve_signatures: bool,
    thought_signatures: Option<ThoughtSignatureSanitizing>,
) {
    messages.retain_mut(|message| match message {
        Message::ToolResult(result) => {
            result.content.retain(|block| !is_blank_text(block));
            if result.content.is_empty() {
                result.content.push(placeholder());
            }
            true
        }
        Message::User(user) => {
            if let UserContent::Blocks(blocks) = &mut user.content {
                blocks.retain(|block| !is_blank_text(block));
                if blocks.is_empty() {
                    blocks.push(placeholder());
                }
            }
            true
        }
        Message::Assistant(assistant) => {
            // Only camel-case signatures exist in JT's contract, and only Gemini's policy reads
            // them; Anthropic keeps every signature, as does a failed turn.
            if !preserve_signatures
                && assistant.stop_reason != StopReason::Error
                && let Some(sanitizing) = thought_signatures
                && sanitizing.include_camel_case
            {
                for block in &mut assistant.content {
                    if let AssistantBlock::ToolCall(call) = block
                        && call.thought_signature.as_deref().is_some_and(|signature| {
                            if sanitizing.allow_base64_only {
                                !is_base64_signature(signature)
                            } else {
                                signature.starts_with("msg_")
                            }
                        })
                    {
                        call.thought_signature = None;
                    }
                }
            }
            assistant.content.retain(
                |block| !matches!(block, AssistantBlock::Text(text) if text.text.trim().is_empty()),
            );
            !assistant.content.is_empty() || assistant.provider_replay.is_some()
        }
    });
}

/// Tool results reach the model without their runtime details.
pub(crate) fn strip_tool_result_details(messages: &mut [Message]) {
    for message in messages {
        if let Message::ToolResult(result) = message {
            result.details = None;
        }
    }
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
