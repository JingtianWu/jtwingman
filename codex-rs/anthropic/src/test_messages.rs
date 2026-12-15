//! Contract messages for the crate's tests.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;

use crate::model_contract::ANTHROPIC_MESSAGES_API;

pub(crate) fn user(text: &str) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

pub(crate) fn user_blocks(blocks: Vec<InputBlock>) -> Message {
    Message::User(UserMessage {
        content: UserContent::Blocks(blocks),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

/// An assistant turn from Sonnet 4.6 on Anthropic's API.
pub(crate) fn assistant(content: Vec<AssistantBlock>) -> AssistantMessage {
    AssistantMessage {
        content,
        api: ANTHROPIC_MESSAGES_API.to_string(),
        provider: "anthropic".to_string(),
        model: "claude-sonnet-4-6".to_string(),
        response_model: None,
        response_id: None,
        provider_replay: None,
        turn_id: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        end_turn: None,
        error_message: None,
        error_code: None,
        error_type: None,
        error_body: None,
        timestamp: 0,
    }
}

pub(crate) fn text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

pub(crate) fn input_text(text: &str) -> InputBlock {
    InputBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

pub(crate) fn image(data: &str, mime_type: &str) -> InputBlock {
    InputBlock::Image(ImageContent {
        data: data.to_string(),
        mime_type: mime_type.to_string(),
    })
}

pub(crate) fn thinking(thinking: &str, signature: Option<&str>) -> AssistantBlock {
    AssistantBlock::Thinking(ThinkingContent {
        thinking: thinking.to_string(),
        thinking_signature: signature.map(str::to_string),
        redacted: None,
    })
}

pub(crate) fn redacted_thinking(signature: &str) -> AssistantBlock {
    AssistantBlock::Thinking(ThinkingContent {
        thinking: "[Reasoning redacted]".to_string(),
        thinking_signature: Some(signature.to_string()),
        redacted: Some(true),
    })
}

pub(crate) fn tool_call(id: &str, name: &str) -> AssistantBlock {
    AssistantBlock::ToolCall(ToolCall {
        is_async: false,
        id: id.to_string(),
        name: name.to_string(),
        arguments: serde_json::Map::new(),
        thought_signature: None,
        execution_mode: None,
    })
}

pub(crate) fn tool_result(
    id: &str,
    name: &str,
    content: Vec<InputBlock>,
    is_error: bool,
) -> Message {
    Message::ToolResult(ToolResultMessage {
        tool_call_id: id.to_string(),
        tool_name: name.to_string(),
        content,
        details: None,
        is_error,
        timestamp: 0,
    })
}
