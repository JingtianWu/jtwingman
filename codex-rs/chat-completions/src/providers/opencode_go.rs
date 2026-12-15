//! OpenCode Go's request adjustments, with its session header.

use std::time::Duration;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::shared::completions_thinking_off;
use super::shared::deepseek_v4_effort;
use super::shared::deepseek_v4_thinking;
use crate::model::CompletionsModel;

const OPENAI_BASE_URL: &str = "https://opencode.ai/zen/go/v1";
const REASONING_REPLAY_FIELDS: [&str; 4] = [
    "reasoning_details",
    "reasoning_content",
    "reasoning",
    "reasoning_text",
];
const OMITTED_REASONING: &str = "[assistant reasoning omitted]";

pub(crate) const STALLED_STREAM_ERROR_MESSAGE: &str =
    "opencode-go stream timed out after provider-owned SSE boundary stalled";

/// Time allowed for stream creation and then between output progress events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamTimeouts {
    pub first_event: Duration,
    pub idle: Duration,
}

pub(super) fn stream_timeouts(request_timeout: Option<Duration>) -> StreamTimeouts {
    let request_timeout = request_timeout.filter(|timeout| !timeout.is_zero());
    StreamTimeouts {
        first_event: request_timeout.unwrap_or(Duration::from_secs(300)),
        idle: request_timeout.unwrap_or(Duration::from_secs(120)),
    }
}

fn is_reasoning_part(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking" | "reasoning")
    )
}

fn strip_reasoning_fields(value: &mut Value) {
    let Value::Object(record) = value else {
        return;
    };
    for field in REASONING_REPLAY_FIELDS {
        record.remove(field);
    }
    if let Some(Value::Array(content)) = record.get_mut("content") {
        content.retain(|part| !is_reasoning_part(part));
        content.iter_mut().for_each(strip_reasoning_fields);
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": OMITTED_REASONING }));
        }
    }
}

/// Go's Kimi K2 models take no reasoning at all.
fn strip_reasoning_payload(params: &mut Map<String, Value>) {
    for field in REASONING_REPLAY_FIELDS {
        params.remove(field);
    }
    params.remove("reasoning_effort");
    params.remove("reasoningEffort");
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
        messages.retain(|message| !is_reasoning_part(message));
        messages.iter_mut().for_each(strip_reasoning_fields);
    }
}

fn flash_effort(level: Option<&str>) -> &'static str {
    match level {
        Some("low") => "low",
        Some("max") => "max",
        _ => "high",
    }
}

pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
) {
    let id = model.id.trim().to_lowercase();
    if matches!(id.as_str(), "kimi-k2.5" | "kimi-k2.6" | "kimi-k2.7-code") {
        strip_reasoning_payload(params);
    } else if matches!(id.as_str(), "minimax-m2.5" | "minimax-m2.7") {
        params.remove("thinking");
        params.remove("output_config");
    }
    match model.id.as_str() {
        "kimi-k3" => completions_thinking_off(params, model, level),
        "deepseek-v4-flash" => deepseek_v4_thinking(params, level, flash_effort),
        "deepseek-v4-pro" => deepseek_v4_thinking(params, level, deepseek_v4_effort),
        _ => {}
    }
}

/// Go's OpenAI-compatible endpoint keys its sessions on `x-opencode-session`.
pub(super) fn session_header(
    model: &CompletionsModel,
    session_id: &str,
) -> Option<(&'static str, String)> {
    let base_url = model.base_url.trim().trim_end_matches('/');
    let go = base_url == OPENAI_BASE_URL || base_url == "https://opencode.ai/go/v1";
    let session_id = session_id.trim();
    (go && !session_id.is_empty()).then(|| ("x-opencode-session", session_id.to_string()))
}
