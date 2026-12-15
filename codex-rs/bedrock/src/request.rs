//! The Converse request body in Converse's REST JSON: blobs as base64.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use codex_anthropic::model_contract::binds_claude_thinking_prefix;
use codex_anthropic::tool_projection::ToolChoice;
use codex_anthropic::tool_projection::normalize_tool_choice;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::ModelRef;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::TransformHooks;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::transform_messages;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::BedrockModel;
use crate::model::CachePolicy;
use crate::model::cache_policy;
use crate::model::is_anthropic_claude;
use crate::model::uses_fable5_contract;
use crate::model::uses_streaming_refusal_contract;
use crate::thinking::ConverseOptions;
use crate::thinking::additional_model_request_fields;

/// How long prompt-cache checkpoints last (`CacheRetention`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheRetention {
    None,
    #[default]
    Short,
    Long,
}

/// Nova caches only when asked.
pub fn cache_retention(model: &BedrockModel, requested: Option<CacheRetention>) -> CacheRetention {
    match requested {
        Some(retention) => retention,
        None if cache_policy(model) == Some(CachePolicy::Nova) => CacheRetention::None,
        None => CacheRetention::Short,
    }
}

/// The checkpoint a cached prefix ends with.
fn cache_point(model: &BedrockModel, retention: CacheRetention) -> Option<Value> {
    let policy = cache_policy(model)?;
    match retention {
        CacheRetention::None => None,
        CacheRetention::Long if policy == CachePolicy::Claude => {
            Some(json!({ "type": "default", "ttl": "1h" }))
        }
        _ => Some(json!({ "type": "default" })),
    }
}

/// A foreign tool-call id in the characters and length Bedrock takes.
fn normalize_tool_call_id(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

fn model_ref(model: &BedrockModel) -> ModelRef {
    ModelRef {
        provider: model.provider.clone(),
        api: model.api.clone(),
        id: model.id.clone(),
        input: model.input.clone(),
    }
}

/// Base64 as Bedrock takes it: decodable, in its standard form.
fn canonical_base64(data: &str, error: &str) -> Result<String, String> {
    let mut compact: String = data.chars().filter(|ch| *ch > '\u{20}').collect();
    if compact.is_empty() {
        return Err(error.to_string());
    }
    if !compact.contains('=') {
        match compact.len() % 4 {
            2 => compact.push_str("=="),
            3 => compact.push('='),
            _ => {}
        }
    }
    STANDARD
        .decode(compact.as_bytes())
        .map(|bytes| STANDARD.encode(bytes))
        .map_err(|_| error.to_string())
}

fn image_block(mime_type: &str, data: &str) -> Result<Value, String> {
    let format = match mime_type {
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        other => return Err(format!("Unknown image type: {other}")),
    };
    Ok(json!({
        "format": format,
        "source": {
            "bytes": canonical_base64(data, "Amazon Bedrock image content has malformed base64")?,
        },
    }))
}

fn tool_result(message: &ToolResultMessage) -> Result<Value, String> {
    let mut content = Vec::new();
    for block in &message.content {
        match block {
            InputBlock::Text(text) => content.push(json!({ "text": text.text })),
            InputBlock::Image(image) => {
                content.push(json!({ "image": image_block(&image.mime_type, &image.data)? }));
            }
        }
    }
    if content.is_empty() {
        content.push(json!({ "text": "(no output)" }));
    }
    Ok(json!({
        "toolResult": {
            "toolUseId": message.tool_call_id,
            "content": content,
            "status": if message.is_error { "error" } else { "success" },
        },
    }))
}

fn assistant_content(
    model: &BedrockModel,
    message: &AssistantMessage,
) -> Result<Vec<Value>, String> {
    let claude = is_anthropic_claude(model);
    let mut blocks = Vec::new();
    for block in &message.content {
        match block {
            // Bedrock rejects empty text blocks.
            AssistantBlock::Text(text) if text.text.trim().is_empty() => {}
            AssistantBlock::Text(text) => blocks.push(json!({ "text": text.text })),
            AssistantBlock::ToolCall(call) => blocks.push(json!({
                "toolUse": {
                    "toolUseId": call.id,
                    "name": call.name,
                    "input": Value::Object(call.arguments.clone()),
                },
            })),
            AssistantBlock::Thinking(thinking) if thinking.redacted == Some(true) => {
                // Only Claude routes take opaque reasoning.
                if !claude {
                    continue;
                }
                let signature = thinking.thinking_signature.as_deref().ok_or_else(|| {
                    "Bedrock redacted reasoning block is missing its opaque signature".to_string()
                })?;
                blocks.push(json!({
                    "reasoningContent": {
                        "redactedContent": canonical_base64(
                            signature,
                            "Bedrock redacted reasoning block has a malformed opaque signature",
                        )?,
                    },
                }));
            }
            AssistantBlock::Thinking(thinking) => {
                let signature = thinking.thinking_signature.as_deref();
                let trimmed = signature
                    .map(str::trim)
                    .filter(|signature| !signature.is_empty());
                let native_signature =
                    claude && trimmed.is_some_and(|signature| signature != "reasoning_content");
                if thinking.thinking.trim().is_empty() && !native_signature {
                    continue;
                }
                if !claude {
                    // Other models reject the signature field; their reasoning goes as text.
                    blocks.push(json!({ "text": thinking.thinking }));
                    continue;
                }
                match (signature, trimmed) {
                    (_, Some("reasoning_content")) => {}
                    // A replayed block without its signature is rejected; it goes as text.
                    (Some(signature), Some(_)) => blocks.push(json!({
                        "reasoningContent": {
                            "reasoningText": { "text": thinking.thinking, "signature": signature },
                        },
                    })),
                    _ => blocks.push(json!({ "text": thinking.thinking })),
                }
            }
        }
    }
    Ok(blocks)
}

/// GPT-5.6 Sol takes images from the user but not inside tool results: they follow the results,
/// labelled.
fn move_tool_result_images(results: Vec<Value>) -> Vec<Value> {
    let mut attached = Vec::new();
    let mut content: Vec<Value> = results
        .into_iter()
        .map(|mut block| {
            let Some(result) = block.get_mut("toolResult") else {
                return block;
            };
            let id = result["toolUseId"].as_str().unwrap_or_default().to_string();
            let Some(parts) = result.get_mut("content").and_then(Value::as_array_mut) else {
                return block;
            };
            let images: Vec<Value> = parts
                .iter()
                .filter(|part| part.get("image").is_some())
                .cloned()
                .collect();
            if images.is_empty() {
                return block;
            }
            parts.retain(|part| part.get("image").is_none());
            let label = format!("Images from tool result {id}");
            parts.push(json!({ "text": format!("(see attached images labeled \"{label}\")") }));
            attached.push(json!({ "text": format!("{label}:") }));
            attached.extend(images);
            block
        })
        .collect();
    content.extend(attached);
    content
}

/// The conversation as Converse messages, with a cache checkpoint on the last user message before
/// any runtime context.
fn messages(
    model: &BedrockModel,
    context: &Context,
    cache_point: Option<&Value>,
) -> Result<Vec<Value>, String> {
    let normalize = |id: &str, _: &ModelRef, _: &AssistantMessage| normalize_tool_call_id(id);
    let transformed = transform_messages(
        &context.messages,
        &model_ref(model),
        &TransformHooks {
            thinking_replay_mode: None,
            normalize_tool_call_id: Some(&normalize),
        },
    );
    let mut result: Vec<Value> = Vec::new();
    let mut first_volatile: Option<usize> = None;
    let mut index = 0;
    while index < transformed.len() {
        match &transformed[index] {
            Message::User(user) => {
                let content: Vec<Value> = match &user.content {
                    UserContent::Text(text) => vec![json!({ "text": text })],
                    UserContent::Blocks(blocks) => blocks
                        .iter()
                        .map(|block| match block {
                            InputBlock::Text(text) => Ok(json!({ "text": text.text })),
                            InputBlock::Image(image) => Ok(json!({
                                "image": image_block(&image.mime_type, &image.data)?,
                            })),
                        })
                        .collect::<Result<_, String>>()?,
                };
                if !content.is_empty() {
                    if user.runtime_context_carrier == Some(true)
                        && !binds_claude_thinking_prefix(model.claude())
                        && first_volatile.is_none()
                    {
                        first_volatile = Some(result.len());
                    }
                    result.push(json!({ "role": "user", "content": content }));
                }
            }
            Message::Assistant(assistant) => {
                let content = assistant_content(model, assistant)?;
                // Bedrock rejects an empty message, such as one from an aborted request.
                if !content.is_empty() {
                    result.push(json!({ "role": "assistant", "content": content }));
                }
            }
            Message::ToolResult(_) => {
                // Bedrock takes a turn's tool results in one user message.
                let mut results = Vec::new();
                while let Some(Message::ToolResult(message)) = transformed.get(index) {
                    results.push(tool_result(message)?);
                    index += 1;
                }
                index -= 1;
                let content = if model.id.contains("openai.gpt-5.6-sol") {
                    move_tool_result_images(results)
                } else {
                    results
                };
                result.push(json!({ "role": "user", "content": content }));
            }
        }
        index += 1;
    }
    // A checkpoint caches its whole prefix, so it stays before transient runtime context.
    if let Some(cache_point) = cache_point
        && result
            .last()
            .is_some_and(|message| message["role"] == "user")
        && let Some(anchor) = result
            .iter_mut()
            .enumerate()
            .filter(|(index, message)| {
                message["role"] == "user" && first_volatile.is_none_or(|first| *index < first)
            })
            .map(|(_, message)| message)
            .last()
        && let Some(content) = anchor.get_mut("content").and_then(Value::as_array_mut)
    {
        content.push(json!({ "cachePoint": cache_point }));
    }
    Ok(result)
}

/// The system prompt, with a checkpoint after it.
fn system(prompt: Option<&str>, cache_point: Option<&Value>) -> Option<Value> {
    let prompt = prompt.filter(|prompt| !prompt.is_empty())?;
    let mut blocks = vec![json!({ "text": prompt })];
    if let Some(cache_point) = cache_point {
        blocks.push(json!({ "cachePoint": cache_point }));
    }
    Some(Value::Array(blocks))
}

/// The request body for `model`.
pub fn build_request(
    model: &BedrockModel,
    context: &Context,
    options: &ConverseOptions,
    retention: CacheRetention,
) -> Result<Map<String, Value>, String> {
    let cache_point = cache_point(model, retention);
    let fields = additional_model_request_fields(model, options);
    let adaptive = fields
        .as_ref()
        .is_some_and(|fields| fields["thinking"]["type"] == "adaptive");
    let mut body = Map::new();
    body.insert(
        "messages".to_string(),
        Value::Array(messages(model, context, cache_point.as_ref())?),
    );
    if let Some(system) = system(context.system_prompt.as_deref(), cache_point.as_ref()) {
        body.insert("system".to_string(), system);
    }
    let mut inference = Map::new();
    if let Some(max_tokens) = options.max_tokens {
        inference.insert("maxTokens".to_string(), json!(max_tokens));
    }
    // Adaptive thinking takes no sampling temperature.
    if let Some(temperature) = options.temperature.filter(|_| !adaptive) {
        inference.insert("temperature".to_string(), json!(temperature));
    }
    body.insert("inferenceConfig".to_string(), Value::Object(inference));
    let tool_choice = options
        .tool_choice
        .clone()
        .map(|choice| normalize_tool_choice(uses_fable5_contract(model) || adaptive, choice));
    if tool_choice != Some(ToolChoice::None)
        && let Some(tools) = context.tools.as_deref().filter(|tools| !tools.is_empty())
    {
        let tools: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "toolSpec": {
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": { "json": tool.parameters },
                    },
                })
            })
            .collect();
        let mut config = json!({ "tools": tools });
        if let Some(choice) = tool_choice {
            config["toolChoice"] = match choice {
                ToolChoice::Auto => json!({ "auto": {} }),
                ToolChoice::Any => json!({ "any": {} }),
                ToolChoice::Tool { name } => json!({ "tool": { "name": name } }),
                ToolChoice::None => unreachable!("disabled tools are omitted"),
            };
        }
        body.insert("toolConfig".to_string(), config);
    }
    if let Some(fields) = fields {
        body.insert("additionalModelRequestFields".to_string(), fields);
    }
    if uses_streaming_refusal_contract(model) {
        body.insert(
            "additionalModelResponseFieldPaths".to_string(),
            json!(["/stop_details"]),
        );
    }
    Ok(body)
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
