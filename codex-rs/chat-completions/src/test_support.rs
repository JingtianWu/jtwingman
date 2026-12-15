//! Models and messages for the adapter's tests.

use std::collections::BTreeMap;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use codex_protocol::openai_models::InputModality;
use serde_json::Map;
use serde_json::Value;

use crate::model::CompletionsModel;
use crate::model::Endpoint;
use crate::model::OPENAI_COMPLETIONS_API;

/// A text-only model on `base_url`, whose endpoint class is `class`.
pub(crate) fn model(provider: &str, id: &str, base_url: &str, class: &str) -> CompletionsModel {
    CompletionsModel {
        provider: provider.to_string(),
        id: id.to_string(),
        name: id.to_string(),
        base_url: base_url.to_string(),
        reasoning: false,
        input: vec![InputModality::Text],
        max_tokens: None,
        context_window: None,
        compat: Map::new(),
        thinking_level_map: BTreeMap::new(),
        endpoint: Endpoint {
            class: class.to_string(),
            family: provider.to_string(),
            supports_streaming_usage: false,
        },
    }
}

/// `model` with these compatibility flags.
pub(crate) fn with_compat(mut model: CompletionsModel, compat: Value) -> CompletionsModel {
    if let Value::Object(compat) = compat {
        model.compat = compat;
    }
    model
}

/// An assistant turn from `model`.
pub(crate) fn assistant(
    model: &CompletionsModel,
    content: Vec<AssistantBlock>,
) -> AssistantMessage {
    AssistantMessage {
        content,
        api: OPENAI_COMPLETIONS_API.to_string(),
        provider: model.provider.clone(),
        model: model.id.clone(),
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

pub(crate) fn user(text: &str) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

pub(crate) fn text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

pub(crate) fn tool_call(id: &str, name: &str, arguments: Value) -> AssistantBlock {
    AssistantBlock::ToolCall(ToolCall {
        is_async: false,
        id: id.to_string(),
        name: name.to_string(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        thought_signature: None,
        execution_mode: None,
    })
}

pub(crate) fn tool_result(id: &str, name: &str, content: Vec<InputBlock>) -> Message {
    Message::ToolResult(ToolResultMessage {
        tool_call_id: id.to_string(),
        tool_name: name.to_string(),
        content,
        details: None,
        is_error: false,
        timestamp: 0,
    })
}

pub(crate) fn input_text(text: &str) -> InputBlock {
    InputBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}
