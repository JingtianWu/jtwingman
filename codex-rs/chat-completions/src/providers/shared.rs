//! Payload adjustments several providers share.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::CompletionsModel;
use crate::reasoning::disabled_effort;

/// How assistant reasoning is replayed.
#[derive(Default)]
pub(super) struct ReplayOptions {
    /// Disabled reasoning strips replay fields instead of backfilling assistant turns.
    pub thinking_enabled: bool,
    /// Restricts disabled-reasoning cleanup to assistant messages.
    pub strip_assistant_messages_only: bool,
    /// Replaces explicit null reasoning for endpoints that require a string.
    pub replace_null_reasoning_content: bool,
    /// Backfills only assistant turns that call tools.
    pub tool_calling_turns_only: bool,
}

/// Strips replayed reasoning when thinking is off, else gives every assistant turn a
/// `reasoning_content` field.
pub(super) fn normalize_reasoning_replay(params: &mut Map<String, Value>, options: &ReplayOptions) {
    let Some(Value::Array(messages)) = params.get_mut("messages") else {
        return;
    };
    for message in messages.iter_mut() {
        let Value::Object(record) = message else {
            continue;
        };
        let is_assistant = record.get("role").and_then(Value::as_str) == Some("assistant");
        if !options.thinking_enabled {
            if !options.strip_assistant_messages_only || is_assistant {
                record.remove("reasoning_content");
            }
            continue;
        }
        let calls_tools =
            matches!(record.get("tool_calls"), Some(Value::Array(calls)) if !calls.is_empty());
        if !is_assistant || (options.tool_calling_turns_only && !calls_tools) {
            continue;
        }
        let missing = match record.get("reasoning_content") {
            None => true,
            Some(Value::Null) => options.replace_null_reasoning_content,
            Some(_) => false,
        };
        if missing {
            record.insert("reasoning_content".to_string(), json!(""));
        }
    }
}

fn is_disabled_level(level: Option<&str>) -> bool {
    level.is_some_and(|level| {
        let level = level.to_lowercase();
        level == "off" || level == "none"
    })
}

/// DeepSeek V4's effort for a level: `max` for the two strongest, else `high`.
pub(super) fn deepseek_v4_effort(level: Option<&str>) -> &'static str {
    if matches!(level, Some("xhigh" | "max")) {
        "max"
    } else {
        "high"
    }
}

/// DeepSeek's thinking switch with its effort, and reasoning replay to match. `level` is the
/// transport's level, else the conversation's.
pub(super) fn deepseek_v4_thinking(
    params: &mut Map<String, Value>,
    level: Option<&str>,
    effort: fn(Option<&str>) -> &'static str,
) {
    if is_disabled_level(level) {
        params.insert("thinking".to_string(), json!({ "type": "disabled" }));
        params.remove("reasoning_effort");
        params.remove("reasoning");
        normalize_reasoning_replay(params, &ReplayOptions::default());
        return;
    }
    params.insert("thinking".to_string(), json!({ "type": "enabled" }));
    params.insert("reasoning_effort".to_string(), json!(effort(level)));
    normalize_reasoning_replay(
        params,
        &ReplayOptions {
            thinking_enabled: true,
            ..ReplayOptions::default()
        },
    );
}

/// With thinking off, an effort already in the payload becomes the model's disabled effort, or
/// goes.
pub(super) fn completions_thinking_off(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
) {
    if level != Some("off") || !params.contains_key("reasoning_effort") {
        return;
    }
    match disabled_effort(model) {
        Some(effort) => {
            params.insert("reasoning_effort".to_string(), json!(effort));
        }
        None => {
            params.remove("reasoning_effort");
        }
    }
}

/// Turns a Qwen chat template's thinking on or off, keeping earlier template arguments.
pub(super) fn set_qwen_chat_template_thinking(params: &mut Map<String, Value>, enabled: bool) {
    let mut kwargs = match params.remove("chat_template_kwargs") {
        Some(Value::Object(existing)) => existing,
        _ => Map::new(),
    };
    kwargs.insert("enable_thinking".to_string(), json!(enabled));
    kwargs
        .entry("preserve_thinking".to_string())
        .or_insert(json!(true));
    params.insert("chat_template_kwargs".to_string(), Value::Object(kwargs));
}
