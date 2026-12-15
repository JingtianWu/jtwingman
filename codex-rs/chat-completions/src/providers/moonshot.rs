//! Moonshot's thinking control.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::budget::BuildError;
use crate::model::CompletionsModel;
use crate::request::RequestOptions;

/// Moonshot refuses request bodies of this many bytes or more.
const REQUEST_BYTES_EXCLUSIVE: usize = 100_000_000;
/// Sampling fields a model that always reasons fixes for itself.
const FIXED_SAMPLING_FIELDS: [&str; 5] = [
    "temperature",
    "top_p",
    "n",
    "presence_penalty",
    "frequency_penalty",
];

/// The effort of a Moonshot model that always reasons; Kimi K3 only on Moonshot's own provider.
fn always_thinking_effort(model_id: &str) -> Option<&'static str> {
    match model_id {
        "kimi-k3" | "kimi-k3.1-pro" | "kimi-k3.1-pro-highspeed" => Some("max"),
        "kimi-k2.7-code" | "kimi-k2.7-code-highspeed" => Some("low"),
        _ => None,
    }
}

fn thinking_type(value: Option<&Value>) -> Option<&'static str> {
    let value = value?;
    let kind = value.get("type").unwrap_or(value);
    if let Some(enabled) = kind.as_bool() {
        return Some(if enabled { "enabled" } else { "disabled" });
    }
    match kind.as_str()?.trim().to_lowercase().as_str() {
        "enabled" | "enable" | "on" | "true" => Some("enabled"),
        "disabled" | "disable" | "off" | "false" => Some("disabled"),
        _ => None,
    }
}

fn tool_choice_compatible(tool_choice: Option<&Value>) -> bool {
    let kind = tool_choice.map(|choice| choice.get("type").unwrap_or(choice));
    match kind {
        None | Some(Value::Null) => true,
        Some(kind) => matches!(kind.as_str(), Some("auto" | "none")),
    }
}

fn ensure_tool_call_reasoning_content(params: &mut Map<String, Value>) {
    let Some(Value::Array(messages)) = params.get_mut("messages") else {
        return;
    };
    for message in messages.iter_mut().filter_map(Value::as_object_mut) {
        let calls_tools =
            matches!(message.get("tool_calls"), Some(Value::Array(calls)) if !calls.is_empty());
        if message.get("role").and_then(Value::as_str) == Some("assistant")
            && calls_tools
            && !message.contains_key("reasoning_content")
        {
            message.insert("reasoning_content".to_string(), json!(""));
        }
    }
}

fn sanitize_always_thinking(params: &mut Map<String, Value>, effort: &str) {
    params.remove("thinking");
    params.remove("reasoningEffort");
    for field in FIXED_SAMPLING_FIELDS {
        params.remove(field);
    }
    if effort == "max" {
        params.insert("reasoning_effort".to_string(), json!(effort));
    } else {
        params.remove("reasoning_effort");
        if !tool_choice_compatible(params.get("tool_choice")) {
            params.insert("tool_choice".to_string(), json!("auto"));
        }
    }
}

fn payload_model_id(params: &Map<String, Value>, model: &CompletionsModel) -> String {
    params
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&model.id)
        .trim()
        .to_lowercase()
}

/// A model that always reasons is sent as reasoning, at its own effort.
pub(super) fn prepare(model: &mut CompletionsModel, options: &mut RequestOptions) {
    if let Some(effort) = always_thinking_effort(&model.id.trim().to_lowercase()) {
        model.reasoning = true;
        options.reasoning = Some(effort.to_string());
    }
}

/// Sets Moonshot's thinking switch from the conversation's level.
pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
) {
    let model_id = payload_model_id(params, model);
    let mut effective = thinking_type(params.get("thinking"));
    if let Some(level) = level {
        let kind = if level == "off" {
            "disabled"
        } else {
            "enabled"
        };
        params.insert("thinking".to_string(), json!({ "type": kind }));
        effective = Some(kind);
    }
    if let Some(effort) = always_thinking_effort(&model_id) {
        sanitize_always_thinking(params, effort);
        return;
    }
    if effective == Some("enabled") && !tool_choice_compatible(params.get("tool_choice")) {
        let pinned = params
            .get("tool_choice")
            .and_then(|choice| choice.get("type"))
            .and_then(Value::as_str);
        if params.get("tool_choice").and_then(Value::as_str) == Some("required") {
            params.insert("tool_choice".to_string(), json!("auto"));
        } else if matches!(pinned, Some("tool" | "function")) {
            params.insert("thinking".to_string(), json!({ "type": "disabled" }));
        }
    }
    // JT configures no `keep`; only Kimi K2.6 takes one.
    if let Some(Value::Object(thinking)) = params.get_mut("thinking") {
        thinking.remove("keep");
    }
}

/// After every other adjustment: a model that always reasons is sanitized again, tool-calling
/// turns of a thinking request carry reasoning, and the body stays under Moonshot's limit.
pub(super) fn finalize(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
) -> Result<(), BuildError> {
    if let Some(effort) = always_thinking_effort(&payload_model_id(params, model)) {
        sanitize_always_thinking(params, effort);
        ensure_tool_call_reasoning_content(params);
    } else if thinking_type(params.get("thinking")) == Some("enabled") {
        ensure_tool_call_reasoning_content(params);
    }
    let size = serde_json::to_vec(params).map_or(0, |body| body.len());
    if size >= REQUEST_BYTES_EXCLUSIVE {
        return Err(BuildError::RequestTooLarge(format!(
            "Moonshot request body must be smaller than {REQUEST_BYTES_EXCLUSIVE} bytes"
        )));
    }
    Ok(())
}
