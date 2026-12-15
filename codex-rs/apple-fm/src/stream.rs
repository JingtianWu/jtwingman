//! The helper's reply as contract events: the helper answers whole, so its text and then its
//! proposed tool calls go out at once, and the agent loop validates and runs the calls.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::CacheTelemetry;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::ContextUsage;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::quote_unsafe_integer_literals;
use serde_json::Value;
use serde_json::json;

use crate::APPLE_FM_API;
use crate::native::NativeResult;

/// The request the helper's `run` reads: the system prompt, messages and tools as the contract
/// gives them, and the reply's output limit.
pub fn build_request(
    context: &Context,
    max_tokens: u64,
    response_format: Option<&Value>,
) -> Result<Value, String> {
    let mut request = json!({
        "messages": serde_json::to_value(&context.messages).map_err(|error| error.to_string())?,
        "tools": serde_json::to_value(context.tools.as_deref().unwrap_or_default())
            .map_err(|error| error.to_string())?,
        "maxTokens": max_tokens,
    });
    if let Some(system_prompt) = &context.system_prompt {
        request["systemPrompt"] = json!(system_prompt);
    }
    if let Some(schema) = response_format {
        request["responseFormat"] = schema.clone();
    }
    Ok(request)
}

/// Validates a structured reply on the host, including constraints the native schema cannot
/// enforce. Tool proposals are validated by the agent loop instead.
pub fn validate_response(result: &NativeResult, schema: &Value) -> Result<(), String> {
    if !result.tool_calls.is_empty() {
        return Ok(());
    }
    const UNSAFE_NUMBER: &str = "Apple Foundation Models returned an invalid structured response: an unsafe numeric value cannot be validated without losing precision.";
    if quote_unsafe_integer_literals(&result.text) != result.text {
        return Err(UNSAFE_NUMBER.to_string());
    }
    let value: Value = serde_json::from_str(&result.text).map_err(|_| {
        "Apple Foundation Models returned an invalid structured response: malformed JSON."
            .to_string()
    })?;
    if contains_unsafe_number(&value) {
        return Err(UNSAFE_NUMBER.to_string());
    }
    let validator = jsonschema::validator_for(schema)
        .map_err(|_| "Apple Foundation Models received an invalid response schema.".to_string())?;
    let paths: Vec<String> = validator
        .iter_errors(&value)
        .map(|error| error.instance_path().to_string())
        .collect();
    if !paths.is_empty() {
        return Err(format!(
            "Apple Foundation Models returned an invalid structured response at {}.",
            paths.join(", ")
        ));
    }
    Ok(())
}

fn contains_unsafe_number(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_none_or(|value| {
            !value.is_finite() || (value.fract() == 0.0 && value.abs() > 9_007_199_254_740_991.0)
        }),
        Value::Array(values) => values.iter().any(contains_unsafe_number),
        Value::Object(values) => values.values().any(contains_unsafe_number),
        Value::Null | Value::Bool(_) | Value::String(_) => false,
    }
}

/// The reply's message before any content.
pub fn empty_message(provider: &str, model: &str, timestamp: i64) -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: APPLE_FM_API.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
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
        timestamp,
    }
}

/// The events of one reply.
pub fn reply_events(
    mut message: AssistantMessage,
    result: NativeResult,
) -> Vec<AssistantMessageEvent> {
    let mut events = vec![AssistantMessageEvent::Start {
        partial: message.clone(),
    }];
    let total_tokens = result.input_tokens + result.output_tokens;
    message.usage.input = result.input_tokens;
    message.usage.output = result.output_tokens;
    message.usage.total_tokens = total_tokens;
    message.usage.cache_telemetry = Some(CacheTelemetry::Unavailable);
    message.usage.context_usage = Some(ContextUsage::Available {
        prompt_tokens: result.input_tokens,
        total_tokens,
    });
    if !result.text.is_empty() {
        message.content.push(AssistantBlock::Text(TextContent {
            text: result.text.clone(),
            text_signature: None,
        }));
        events.push(AssistantMessageEvent::TextStart {
            content_index: 0,
            partial: message.clone(),
        });
        events.push(AssistantMessageEvent::TextDelta {
            content_index: 0,
            delta: result.text.clone(),
            partial: Some(message.clone()),
        });
        events.push(AssistantMessageEvent::TextEnd {
            content_index: 0,
            content: result.text,
            partial: message.clone(),
        });
    }
    let calls = !result.tool_calls.is_empty();
    for call in result.tool_calls {
        let content_index = message.content.len();
        let tool_call = ToolCall {
            is_async: false,
            id: call.id,
            name: call.name,
            arguments: call.arguments,
            thought_signature: None,
            execution_mode: None,
        };
        message
            .content
            .push(AssistantBlock::ToolCall(tool_call.clone()));
        events.push(AssistantMessageEvent::ToolCallStart {
            content_index,
            partial: message.clone(),
        });
        events.push(AssistantMessageEvent::ToolCallDelta {
            content_index,
            delta: Value::Object(tool_call.arguments.clone()).to_string(),
            partial: Some(message.clone()),
        });
        events.push(AssistantMessageEvent::ToolCallEnd {
            content_index,
            tool_call,
            partial: message.clone(),
        });
    }
    let (reason, stop_reason) = if calls {
        (DoneReason::ToolUse, StopReason::ToolUse)
    } else {
        (DoneReason::Stop, StopReason::Stop)
    };
    message.stop_reason = stop_reason;
    events.push(AssistantMessageEvent::Done { reason, message });
    events
}

/// The reply ended by an error.
pub fn error_event(mut message: AssistantMessage, error: String) -> AssistantMessageEvent {
    message.stop_reason = StopReason::Error;
    message.error_message = Some(error);
    AssistantMessageEvent::Error {
        reason: ErrorReason::Error,
        error: message,
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
