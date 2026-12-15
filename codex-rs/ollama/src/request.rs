//! A native `/api/chat` request from the contract's context, with llama.cpp's tool-schema subset
//! and Moonshot thinking for Kimi on Ollama's service.

use std::collections::HashSet;
use std::sync::LazyLock;

use codex_chat_completions::tool_schema::clean_for_llamacpp_gbnf;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::UserContent;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::OLLAMA_PROVIDER_ID;
use crate::model::OllamaModel;
use crate::model::is_cloud_kimi_model_ref;
use crate::model::is_hosted_route;
use crate::model::supports_native_max;
use crate::model::wire_model_id;
use crate::tool_schema::normalize_tool_schema;

/// Request options every caller may set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestOptions {
    /// The conversation's thinking level.
    pub thinking_level: Option<String>,
    pub max_tokens: Option<u64>,
}

/// A request ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct OllamaRequest {
    pub payload: Map<String, Value>,
    /// The tool names the request offers, which calls are matched to.
    pub tool_names: HashSet<String>,
}

/// Ollama's `think`: on or off, or a native effort.
fn think_value(level: &str, native_max: bool) -> Option<Value> {
    Some(match level {
        "off" => json!(false),
        "low" | "medium" | "high" => json!(level),
        "max" => json!(if native_max { "max" } else { "high" }),
        "minimal" => json!("low"),
        "xhigh" | "adaptive" => json!("high"),
        _ => return None,
    })
}

/// A call's name as the request offered it.
pub(crate) fn tool_call_name(raw: &str, tool_names: &HashSet<String>) -> String {
    static ANY_SEPARATOR: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:functions?|tools?)[./_-]+").ok());
    static NAMESPACE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:functions?|tools?)[./]+").ok());
    let trimmed = raw.trim();
    if trimmed.is_empty() || tool_names.contains(trimmed) {
        return trimmed.to_string();
    }
    if !tool_names.is_empty() {
        let stripped = ANY_SEPARATOR
            .as_ref()
            .map_or(trimmed.to_string(), |pattern| {
                pattern.replace(trimmed, "").trim().to_string()
            });
        return if stripped != trimmed && tool_names.contains(&stripped) {
            stripped
        } else {
            trimmed.to_string()
        };
    }
    NAMESPACE.as_ref().map_or(trimmed.to_string(), |pattern| {
        pattern.replace(trimmed, "").trim().to_string()
    })
}

fn text_of(blocks: &[InputBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            InputBlock::Text(text) => Some(text.text.as_str()),
            InputBlock::Image(_) => None,
        })
        .collect()
}

fn images_of(blocks: &[InputBlock]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|block| match block {
            InputBlock::Image(image) if !image.data.trim().is_empty() => Some(json!(image.data)),
            _ => None,
        })
        .collect()
}

/// A tool result's text: the result's text, else what stands in for its images, else that it gave
/// nothing.
fn tool_result_text(blocks: &[InputBlock], has_images: bool, is_error: bool) -> String {
    let text: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block {
            InputBlock::Text(text) if !text.text.is_empty() => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.join("\n");
    let body = if text.trim().is_empty() {
        if has_images {
            "(see attached image)".to_string()
        } else {
            "(no tool output)".to_string()
        }
    } else {
        text
    };
    format!("{}{body}", if is_error { "[tool error] " } else { "" })
}

/// The conversation as Ollama's messages.
fn convert_messages(context: &Context, tool_names: &HashSet<String>) -> Vec<Value> {
    let mut messages = Vec::new();
    if let Some(system) = context
        .system_prompt
        .as_deref()
        .filter(|system| !system.is_empty())
    {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for message in &context.messages {
        match message {
            Message::User(user) => {
                let (text, images) = match &user.content {
                    UserContent::Text(text) => (text.clone(), Vec::new()),
                    UserContent::Blocks(blocks) => (text_of(blocks), images_of(blocks)),
                };
                let mut entry = json!({ "role": "user", "content": text });
                if !images.is_empty() {
                    entry["images"] = Value::Array(images);
                }
                messages.push(entry);
            }
            Message::Assistant(assistant) => {
                let mut text = String::new();
                let mut thinking = String::new();
                let mut tool_calls = Vec::new();
                for block in &assistant.content {
                    match block {
                        AssistantBlock::Text(block) => text.push_str(&block.text),
                        AssistantBlock::Thinking(block) if block.redacted != Some(true) => {
                            thinking.push_str(&block.thinking);
                        }
                        AssistantBlock::Thinking(_) => {}
                        AssistantBlock::ToolCall(call) => {
                            let mut entry = json!({ "function": {
                                "name": tool_call_name(&call.name, tool_names),
                                "arguments": Value::Object(call.arguments.clone()),
                            }});
                            if !call.id.trim().is_empty() {
                                entry["id"] = json!(call.id.trim());
                            }
                            tool_calls.push(entry);
                        }
                    }
                }
                let mut entry = json!({ "role": "assistant", "content": text });
                if !thinking.is_empty() {
                    entry["thinking"] = json!(thinking);
                }
                if !tool_calls.is_empty() {
                    entry["tool_calls"] = Value::Array(tool_calls);
                }
                messages.push(entry);
            }
            Message::ToolResult(result) => {
                let images = images_of(&result.content);
                let mut entry = json!({
                    "role": "tool",
                    "content": tool_result_text(&result.content, !images.is_empty(), result.is_error),
                });
                if !images.is_empty() {
                    entry["images"] = Value::Array(images);
                }
                if !result.tool_call_id.is_empty() {
                    entry["tool_call_id"] = json!(result.tool_call_id);
                }
                if !result.tool_name.is_empty() {
                    entry["tool_name"] = json!(result.tool_name);
                }
                messages.push(entry);
            }
        }
    }
    messages
}

/// The request's tools: sorted by name, then description, as the prompt cache wants.
fn convert_tools(tools: &[Tool]) -> Vec<Value> {
    let mut tools: Vec<&Tool> = tools.iter().filter(|tool| !tool.name.is_empty()).collect();
    tools.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.description.cmp(&right.description))
    });
    tools
        .into_iter()
        .map(|tool| {
            // The provider's `llamacpp-gbnf` family cleans the schema before the transport does.
            let parameters = match &tool.parameters {
                Value::Object(_) => clean_for_llamacpp_gbnf(&tool.parameters),
                other => other.clone(),
            };
            json!({ "type": "function", "function": {
                "name": tool.name,
                "description": tool.description,
                "parameters": normalize_tool_schema(&parameters, true),
            }})
        })
        .collect()
}

/// Moonshot's thinking switch for Kimi on Ollama's service.
fn kimi_thinking(params: &mut Map<String, Value>, level: Option<&str>) {
    let Some(level) = level else {
        return;
    };
    let enabled = level != "off";
    params.insert(
        "thinking".to_string(),
        json!({ "type": if enabled { "enabled" } else { "disabled" } }),
    );
    if !enabled {
        return;
    }
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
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
}

/// Builds the request for `context`.
pub fn build_request(
    model: &OllamaModel,
    context: &Context,
    options: &RequestOptions,
) -> OllamaRequest {
    let tool_names: HashSet<String> = context
        .tools
        .iter()
        .flatten()
        .map(|tool| tool.name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    let tools = convert_tools(context.tools.as_deref().unwrap_or_default());
    let mut model_options = Map::new();
    if let Some(context_tokens) = model.context_tokens.filter(|tokens| *tokens > 0) {
        model_options.insert("num_ctx".to_string(), json!(context_tokens));
    }
    if let Some(max_tokens) = options.max_tokens {
        model_options.insert("num_predict".to_string(), json!(max_tokens));
    }
    let mut params = Map::new();
    params.insert(
        "model".to_string(),
        json!(wire_model_id(&model.id, &model.provider)),
    );
    params.insert(
        "messages".to_string(),
        Value::Array(convert_messages(context, &tool_names)),
    );
    params.insert("stream".to_string(), json!(true));
    if !tools.is_empty() {
        params.insert("tools".to_string(), Value::Array(tools));
    }
    params.insert("options".to_string(), Value::Object(model_options));
    // JT owns history compaction; a local server rejects overflow instead of dropping messages.
    if !is_hosted_route(model) {
        params.insert("truncate".to_string(), json!(false));
        params.insert("shift".to_string(), json!(false));
    }
    let level = options.thinking_level.as_deref();
    if let Some(think) = level.and_then(|level| think_value(level, supports_native_max(model)))
        && (think == json!(false) || model.reasoning != Some(false))
    {
        params.insert("think".to_string(), think);
    }
    if model.provider == OLLAMA_PROVIDER_ID && is_cloud_kimi_model_ref(&model.id) {
        kimi_thinking(&mut params, level);
    }
    OllamaRequest {
        payload: params,
        tool_names,
    }
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
