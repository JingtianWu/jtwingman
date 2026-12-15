//! Kimi's thinking and replay controls on the Messages transport.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model_contract::AnthropicEffort;
use crate::model_contract::ThinkingLevel;
use crate::request::AnthropicModel;
use crate::request::AnthropicOptions;
use crate::request::SimpleOptions;

pub(crate) fn is_kimi(model: &AnthropicModel) -> bool {
    matches!(
        model.provider.as_str(),
        "kimi" | "kimi-code" | "kimi-coding"
    )
}

pub(crate) fn is_k3(model: &AnthropicModel) -> bool {
    is_kimi(model) && matches!(model.id.as_str(), "k3" | "k3-256k" | "k3[1m]")
}

pub(crate) fn simple_options(model: &AnthropicModel, options: SimpleOptions) -> AnthropicOptions {
    let k3 = is_k3(model);
    let level = options.reasoning.unwrap_or(if k3 {
        ThinkingLevel::High
    } else {
        ThinkingLevel::Off
    });
    let enabled = level != ThinkingLevel::Off;
    let budget = match level {
        ThinkingLevel::Off | ThinkingLevel::Minimal | ThinkingLevel::Low => 1024,
        ThinkingLevel::Medium => 4096,
        ThinkingLevel::High | ThinkingLevel::Xhigh | ThinkingLevel::Max => 8192,
    };
    let max_tokens = options
        .max_tokens
        .unwrap_or(model.max_tokens)
        .min(model.max_tokens)
        .max(1);
    AnthropicOptions {
        max_tokens: Some(if enabled && !k3 {
            max_tokens.max(16_000).max(budget + 1024)
        } else {
            max_tokens
        }),
        thinking_enabled: Some(enabled),
        thinking_budget_tokens: (enabled && !k3).then_some(budget),
        effort: (enabled && k3).then_some(match level {
            ThinkingLevel::Off | ThinkingLevel::Minimal | ThinkingLevel::Low => {
                AnthropicEffort::Low
            }
            ThinkingLevel::Medium | ThinkingLevel::High => AnthropicEffort::High,
            ThinkingLevel::Xhigh | ThinkingLevel::Max => AnthropicEffort::Max,
        }),
        thinking_display: options.thinking_display,
        tool_choice: options.tool_choice,
        disable_parallel_tool_use: options.disable_parallel_tool_use,
        // Anthropic's own search runs on Anthropic, not on Kimi's endpoint.
        web_search: false,
    }
}

pub(crate) fn apply_request(
    model: &AnthropicModel,
    options: &AnthropicOptions,
    payload: &mut Map<String, Value>,
) {
    if !is_kimi(model) {
        return;
    }
    if is_k3(model) && options.thinking_enabled == Some(true) {
        payload.insert(
            "thinking".to_string(),
            json!({ "type": "adaptive", "display": "summarized" }),
        );
        payload.insert(
            "output_config".to_string(),
            json!({ "effort": options.effort.unwrap_or(AnthropicEffort::High).as_str() }),
        );
    } else if let Some(Value::Object(thinking)) = payload.get_mut("thinking") {
        thinking.remove("display");
    }
    strip_cache_control(payload.get_mut("system"));
    if let Some(Value::Array(messages)) = payload.get_mut("messages") {
        for message in messages {
            strip_cache_control(message.get_mut("content"));
        }
    }
}

fn strip_cache_control(blocks: Option<&mut Value>) {
    let Some(Value::Array(blocks)) = blocks else {
        return;
    };
    for block in blocks {
        if let Some(block) = block.as_object_mut() {
            block.remove("cache_control");
            if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                strip_cache_control(block.get_mut("content"));
            }
        }
    }
}

#[cfg(test)]
#[path = "kimi_tests.rs"]
mod tests;
