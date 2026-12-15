//! The contract's conversation as Chat Completions messages.

use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::ModelRef;
use codex_protocol::conversation::TransformHooks;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::transform_messages;
use codex_protocol::openai_models::InputModality;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::compat::Compat;
use crate::model::CompletionsModel;

const EMPTY_TOOL_RESULT_TEXT: &str = "(no output)";
const ATTACHED_IMAGE_TEXT: &str = "(see attached image)";
const TOOL_RESULTS_PROCESSED_TEXT: &str = "I have processed the tool results.";
/// Chat Completions caps tool call ids at 40 characters.
const MAX_TOOL_CALL_ID_LENGTH: usize = 40;
const MAX_TOOL_NAME_LABEL_LENGTH: usize = 64;

/// The longest prefix of `text` within `max_units` UTF-16 units that does not split a character.
fn truncate_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > max_units {
            return &text[..index];
        }
    }
    text
}

/// A tool call id Chat Completions accepts. A Responses id carries a pipe and a long item id;
/// only the call id before it is kept.
fn normalize_tool_call_id(id: &str, provider: &str) -> String {
    if let Some((call_id, _)) = id.split_once('|') {
        // Each UTF-16 unit is replaced, so a character outside the BMP becomes two.
        let sanitized: String = call_id
            .chars()
            .flat_map(|character| {
                let keep = character.is_ascii_alphanumeric() || matches!(character, '_' | '-');
                let replacement = if keep { character } else { '_' };
                std::iter::repeat_n(replacement, if keep { 1 } else { character.len_utf16() })
            })
            .collect();
        return sanitized.chars().take(MAX_TOOL_CALL_ID_LENGTH).collect();
    }
    if provider == "openai" {
        return truncate_utf16(id, MAX_TOOL_CALL_ID_LENGTH).to_string();
    }
    id.to_string()
}

/// Whether the conversation has tool calls or results, which some proxies only accept with a
/// tools field.
pub(crate) fn has_tool_call_history(messages: &[Message]) -> bool {
    messages.iter().any(|message| match message {
        Message::ToolResult(_) => true,
        Message::Assistant(assistant) => assistant
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_))),
        Message::User(_) => false,
    })
}

fn image_url(image: &ImageContent) -> Value {
    json!({
        "type": "image_url",
        "image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
    })
}

fn user_param(content: &UserContent) -> Option<Value> {
    let content = match content {
        UserContent::Text(text) => Value::String(text.clone()),
        UserContent::Blocks(blocks) => {
            if blocks.is_empty() {
                return None;
            }
            Value::Array(
                blocks
                    .iter()
                    .map(|block| match block {
                        InputBlock::Text(text) => json!({ "type": "text", "text": text.text }),
                        InputBlock::Image(image) => image_url(image),
                    })
                    .collect(),
            )
        }
    };
    Some(json!({ "role": "user", "content": content }))
}

fn assistant_param(
    message: &AssistantMessage,
    model: &CompletionsModel,
    compat: &Compat,
) -> Option<Value> {
    let mut param = Map::new();
    param.insert("role".to_string(), json!("assistant"));
    param.insert(
        "content".to_string(),
        if compat.requires_assistant_after_tool_result {
            json!("")
        } else {
            Value::Null
        },
    );
    let mut texts = Vec::new();
    let mut thinking_blocks = Vec::new();
    let mut tool_calls = Vec::new();
    for block in &message.content {
        match block {
            AssistantBlock::Text(text) if !text.text.trim().is_empty() => texts.push(&text.text),
            AssistantBlock::Thinking(thinking) if !thinking.thinking.trim().is_empty() => {
                thinking_blocks.push(thinking);
            }
            AssistantBlock::ToolCall(call) => tool_calls.push(call),
            AssistantBlock::Text(_) | AssistantBlock::Thinking(_) => {}
        }
    }
    if !thinking_blocks.is_empty() && compat.requires_thinking_as_text {
        let thinking_text = thinking_blocks
            .iter()
            .map(|block| block.thinking.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut parts = vec![json!({ "type": "text", "text": thinking_text })];
        parts.extend(
            texts
                .iter()
                .map(|text| json!({ "type": "text", "text": text })),
        );
        param.insert("content".to_string(), Value::Array(parts));
    } else {
        // Separate utterances stay apart in the interoperable string replay shape.
        let text = texts
            .iter()
            .map(|text| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            param.insert("content".to_string(), Value::String(text));
        }
        let signature = thinking_blocks
            .first()
            .and_then(|block| block.thinking_signature.as_deref())
            .map(|signature| {
                if model.provider == "opencode-go" && signature == "reasoning" {
                    "reasoning_content"
                } else {
                    signature
                }
            });
        if let Some(signature) = signature.filter(|signature| !signature.is_empty()) {
            let thinking = thinking_blocks
                .iter()
                .map(|block| block.thinking.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            param.insert(signature.to_string(), Value::String(thinking));
        }
    }
    if !tool_calls.is_empty() {
        param.insert(
            "tool_calls".to_string(),
            Value::Array(
                tool_calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": {
                                "name": call.name,
                                "arguments": Value::Object(call.arguments.clone()).to_string(),
                            },
                        })
                    })
                    .collect(),
            ),
        );
        let reasoning_details: Vec<Value> = tool_calls
            .iter()
            .filter_map(|call| call.thought_signature.as_deref())
            .filter_map(|signature| serde_json::from_str::<Value>(signature).ok())
            .filter(is_truthy)
            .collect();
        if !reasoning_details.is_empty() {
            param.insert(
                "reasoning_details".to_string(),
                Value::Array(reasoning_details),
            );
        }
    }
    if compat.requires_reasoning_content_on_assistant_messages
        && model.reasoning
        && !param.contains_key("reasoning_content")
    {
        param.insert("reasoning_content".to_string(), json!(""));
    }
    let has_content = match param.get("content") {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(parts)) => !parts.is_empty(),
        _ => false,
    };
    (has_content || param.contains_key("tool_calls")).then_some(Value::Object(param))
}

/// JavaScript truthiness of a parsed signature.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A tool result's text: its text blocks, else a placeholder.
fn tool_result_text(content: &[InputBlock]) -> String {
    let text = content
        .iter()
        .filter_map(|block| match block {
            InputBlock::Text(text) if !text.text.is_empty() => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !text.trim().is_empty() {
        return text;
    }
    let has_image = content
        .iter()
        .any(|block| matches!(block, InputBlock::Image(image) if !image.data.is_empty()));
    if has_image {
        ATTACHED_IMAGE_TEXT.to_string()
    } else {
        EMPTY_TOOL_RESULT_TEXT.to_string()
    }
}

/// Converts the conversation, with the indexes of runtime context carriers, which cannot anchor
/// a cache breakpoint.
pub(crate) fn convert_messages(
    model: &CompletionsModel,
    context: &Context,
    compat: &Compat,
) -> (Vec<Value>, HashSet<usize>) {
    let provider = model.provider.clone();
    let normalize_id =
        move |id: &str, _: &ModelRef, _: &AssistantMessage| normalize_tool_call_id(id, &provider);
    let messages = transform_messages(
        &context.messages,
        &model.model_ref(),
        &TransformHooks {
            thinking_replay_mode: None,
            normalize_tool_call_id: Some(&normalize_id),
        },
    );
    let mut params = Vec::with_capacity(messages.len() + 1);
    let mut cache_opt_outs = HashSet::new();
    if let Some(system_prompt) = &context.system_prompt {
        let role = if model.reasoning && compat.supports_developer_role {
            "developer"
        } else {
            "system"
        };
        params.push(json!({ "role": role, "content": system_prompt }));
    }
    let supports_images = model.input.contains(&InputModality::Image);
    let mut last_was_tool_result = false;
    let mut index = 0;
    while index < messages.len() {
        match &messages[index] {
            Message::User(message) => {
                if compat.requires_assistant_after_tool_result && last_was_tool_result {
                    params.push(
                        json!({ "role": "assistant", "content": TOOL_RESULTS_PROCESSED_TEXT }),
                    );
                }
                if let Some(param) = user_param(&message.content) {
                    if message.runtime_context_carrier == Some(true) {
                        cache_opt_outs.insert(params.len());
                    }
                    params.push(param);
                    last_was_tool_result = false;
                }
            }
            Message::Assistant(message) => {
                if let Some(param) = assistant_param(message, model, compat) {
                    params.push(param);
                    last_was_tool_result = false;
                }
            }
            Message::ToolResult(_) => {
                let mut image_parts = Vec::new();
                let first = index;
                while let Some(Message::ToolResult(result)) = messages.get(index) {
                    let mut param = Map::new();
                    param.insert("role".to_string(), json!("tool"));
                    param.insert(
                        "content".to_string(),
                        Value::String(tool_result_text(&result.content)),
                    );
                    param.insert("tool_call_id".to_string(), json!(result.tool_call_id));
                    if compat.requires_tool_result_name && !result.tool_name.is_empty() {
                        param.insert("name".to_string(), json!(result.tool_name));
                    }
                    params.push(Value::Object(param));
                    let images: Vec<&ImageContent> = result
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            InputBlock::Image(image) if !image.data.is_empty() => Some(image),
                            _ => None,
                        })
                        .collect();
                    if !images.is_empty() && supports_images {
                        let name = truncate_utf16(&result.tool_name, MAX_TOOL_NAME_LABEL_LENGTH);
                        let label = if name.is_empty() {
                            String::new()
                        } else {
                            format!(" ({name})")
                        };
                        // Number every result: names and bounded call ids can collide.
                        image_parts.push(json!({
                            "type": "text",
                            "text": format!("Image(s) from tool result #{}{label}:", index - first + 1),
                        }));
                        image_parts.extend(images.into_iter().map(image_url));
                    }
                    index += 1;
                }
                if image_parts.is_empty() {
                    last_was_tool_result = true;
                } else {
                    if compat.requires_assistant_after_tool_result {
                        params.push(
                            json!({ "role": "assistant", "content": TOOL_RESULTS_PROCESSED_TEXT }),
                        );
                    }
                    params.push(json!({ "role": "user", "content": image_parts }));
                    last_was_tool_result = false;
                }
                continue;
            }
        }
        index += 1;
    }
    (params, cache_opt_outs)
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
