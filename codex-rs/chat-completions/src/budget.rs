//! The output limit a request sends: the caller's, else the model's, clamped to the context a proxy
//! endpoint has left after the estimated input.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::compat::Compat;
use crate::model::CompletionsModel;
use crate::replay::REASONING_REPLAY_FIELDS;

const CHARS_PER_TOKEN_ESTIMATE: f64 = 4.0;
const INPUT_TOKEN_SAFETY_MARGIN: f64 = 1.25;
const IMAGE_CHAR_ESTIMATE: usize = 8_000;
const MIN_USEFUL_OUTPUT_TOKENS: u64 = 16;

/// Why a request could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// The estimated input leaves the model no useful output within its context.
    ContextWindowExceeded(String),
    /// The conversation has no user or assistant turn the endpoint accepts.
    NoConversationTurn(String),
    /// The provider refuses a request body this large.
    RequestTooLarge(String),
}

fn is_non_latin(character: char) -> bool {
    matches!(
        u32::from(character),
        0x2E80..=0x9FFF
            | 0xA000..=0xA4FF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

/// Characters counted for budgeting: non-Latin script counts as a token each.
pub fn estimate_string_chars(text: &str) -> usize {
    let non_latin = text
        .chars()
        .filter(|character| is_non_latin(*character))
        .count();
    let utf16_length = text.encode_utf16().count();
    let length = if non_latin == 0 {
        utf16_length
    } else {
        // A supplementary CJK character is one character, not its two UTF-16 units.
        utf16_length
            - text
                .chars()
                .filter(|character| (0x20000..=0x2FBFF).contains(&u32::from(*character)))
                .count()
    };
    length + non_latin * (CHARS_PER_TOKEN_ESTIMATE as usize - 1)
}

fn estimate_json_chars(value: &Value) -> usize {
    estimate_string_chars(&value.to_string())
}

fn estimate_content_chars(value: Option<&Value>) -> usize {
    match value {
        Some(Value::String(text)) => estimate_string_chars(text),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| block.is_object())
            .map(|block| {
                if matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("image_url" | "input_image")
                ) {
                    IMAGE_CHAR_ESTIMATE
                } else if let Some(text) = block.get("text").and_then(Value::as_str) {
                    estimate_string_chars(text)
                } else {
                    estimate_json_chars(block)
                }
            })
            .sum(),
        _ => 0,
    }
}

/// The request's estimated input tokens, from the shaped payload.
fn estimate_input_tokens(params: &Map<String, Value>) -> u64 {
    let mut chars = 0;
    if let Some(Value::Array(messages)) = params.get("messages") {
        for message in messages.iter().filter(|message| message.is_object()) {
            chars += estimate_content_chars(message.get("content"));
            for field in REASONING_REPLAY_FIELDS {
                chars += estimate_content_chars(message.get(field));
            }
            if let Some(tool_calls) = message.get("tool_calls") {
                chars += estimate_json_chars(tool_calls);
            }
        }
    }
    if let Some(Value::Array(tools)) = params.get("tools")
        && !tools.is_empty()
    {
        chars += estimate_json_chars(&Value::Array(tools.clone()));
    }
    if let Some(response_format) = params.get("response_format") {
        chars += estimate_json_chars(response_format);
    }
    ((chars as f64 / CHARS_PER_TOKEN_ESTIMATE) * INPUT_TOKEN_SAFETY_MARGIN).ceil() as u64
}

/// Sets the output limit: the caller's (capped at the model's), else the model's. A proxy
/// endpoint gets no more than the context left after the input; too little left for a
/// reasoning model fails the request before it is sent.
pub(crate) fn apply_max_tokens(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    requested: Option<u64>,
    compat: &Compat,
    proxy_like: bool,
    thinking_enabled: Option<bool>,
) -> Result<(), BuildError> {
    let model_max = model.max_tokens.filter(|tokens| *tokens > 0);
    let mut max_tokens = match requested.filter(|tokens| *tokens > 0) {
        Some(requested) => Some(model_max.map_or(requested, |limit| requested.min(limit))),
        None => model_max,
    };
    if proxy_like
        && let Some(requested) = max_tokens
        && let Some(context) = model.context_window.filter(|tokens| *tokens > 0)
    {
        let estimated_input = estimate_input_tokens(params);
        let remaining = context
            .saturating_sub(estimated_input)
            .saturating_sub(1)
            .max(1);
        if requested > remaining {
            max_tokens = Some(remaining);
            if remaining < MIN_USEFUL_OUTPUT_TOKENS
                && model.reasoning
                && thinking_enabled != Some(false)
            {
                return Err(BuildError::ContextWindowExceeded(format!(
                    "Context window exceeded: estimated input {estimated_input} leaves only {remaining} output tokens within the {context}-token context."
                )));
            }
        }
    }
    if let Some(max_tokens) = max_tokens.filter(|tokens| *tokens > 0) {
        params.insert(
            compat.max_tokens_field.as_str().to_string(),
            json!(max_tokens),
        );
    }
    Ok(())
}

/// Whether the messages carry a user or assistant turn with content.
pub(crate) fn has_conversation_turn(messages: &[Value]) -> bool {
    let has_content = |content: Option<&Value>| match content {
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(parts)) => parts.iter().any(|part| match part {
            Value::Object(part) if part.get("type").and_then(Value::as_str) == Some("text") => part
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty()),
            Value::Object(_) => true,
            _ => false,
        }),
        _ => false,
    };
    messages.iter().any(
        |message| match message.get("role").and_then(Value::as_str) {
            Some("user") => has_content(message.get("content")),
            Some("assistant") => {
                has_content(message.get("content"))
                    || message
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|calls| calls.iter().any(Value::is_object))
            }
            _ => false,
        },
    )
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
