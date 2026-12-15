//! The conversation as Gemini `contents`: user turns, model turns with their thought signatures,
//! and each run of tool results in one user turn.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::LazyLock;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::UserContent;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::GoogleModel;
use crate::model::gemini_major_version;
use crate::model::requires_tool_call_id;

/// What Gemini 3 accepts in place of a tool call's missing thought signature.
pub const SKIP_THOUGHT_SIGNATURE_VALIDATOR: &str = "skip_thought_signature_validator";

static BASE64: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$").ok()
});

/// A replayable thought signature: trimmed, well-formed base64.
fn signature(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty() && BASE64.as_ref().is_some_and(|regex| regex.is_match(trimmed)))
        .then(|| trimmed.to_string())
}

/// JSON with sorted keys, for matching a call across turns.
fn stable_json(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(stable_json).collect::<Vec<_>>().join(",")
        ),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|key| format!(
                        "{}:{}",
                        Value::String((*key).clone()),
                        stable_json(&map[*key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        other => other.to_string(),
    }
}

fn replay_key(id: &str, name: &str, args: &Map<String, Value>) -> String {
    [id, name, &stable_json(&Value::Object(args.clone()))].join("\u{0}")
}

/// Gemini 3 and non-Gemini models take images inside a function response.
fn supports_multimodal_function_response(model_id: &str) -> bool {
    gemini_major_version(model_id).is_none_or(|major| major >= 3)
}

fn text_or_space(text: &str) -> String {
    if text.is_empty() {
        " ".to_string()
    } else {
        text.to_string()
    }
}

fn inline_image(data: &str, mime_type: &str) -> Value {
    json!({ "inlineData": { "mimeType": mime_type, "data": data } })
}

/// Projects a prepared conversation onto Gemini's `contents`.
pub(crate) fn project_messages(
    model: &GoogleModel,
    messages: &[Message],
    requires_tool_call_signature: bool,
) -> Vec<Value> {
    let mut contents: Vec<Value> = Vec::new();
    let mut replay_signatures: HashMap<String, String> = HashMap::new();
    let mut same_route_call_ids: HashSet<String> = HashSet::new();
    // Consecutive tool results share one user turn; older models' images follow the run.
    let mut active_results: Option<usize> = None;
    let mut pending_image_turns: Vec<Value> = Vec::new();

    for message in messages {
        if !matches!(message, Message::ToolResult(_)) {
            contents.append(&mut pending_image_turns);
            active_results = None;
        }
        match message {
            Message::User(user) => {
                let parts: Vec<Value> = match &user.content {
                    UserContent::Text(text) => vec![json!({ "text": text_or_space(text) })],
                    UserContent::Blocks(blocks) => {
                        let mut parts: Vec<Value> = blocks
                            .iter()
                            .filter_map(|block| match block {
                                InputBlock::Text(text) => {
                                    Some(json!({ "text": text_or_space(&text.text) }))
                                }
                                InputBlock::Image(image) if model.takes_images() => {
                                    Some(inline_image(&image.data, &image.mime_type))
                                }
                                InputBlock::Image(_) => None,
                            })
                            .collect();
                        if parts.is_empty() {
                            parts.push(json!({ "text": " " }));
                        }
                        parts
                    }
                };
                contents.push(json!({ "role": "user", "parts": parts }));
            }
            Message::Assistant(assistant) => {
                let same = assistant.provider == model.provider
                    && assistant.api == model.api
                    && assistant.model == model.id;
                let mut parts: Vec<Value> = Vec::new();
                let mut next_signatures: Vec<(String, String)> = Vec::new();
                for block in &assistant.content {
                    match block {
                        AssistantBlock::Text(text) => {
                            if text.text.trim().is_empty() {
                                continue;
                            }
                            let mut part = Map::from_iter([("text".to_string(), json!(text.text))]);
                            if let Some(signature) = same
                                .then(|| signature(text.text_signature.as_deref()))
                                .flatten()
                            {
                                part.insert("thoughtSignature".to_string(), json!(signature));
                            }
                            parts.push(Value::Object(part));
                        }
                        AssistantBlock::Thinking(thinking) => {
                            if thinking.thinking.trim().is_empty() {
                                continue;
                            }
                            let mut part = Map::new();
                            if same {
                                part.insert("thought".to_string(), json!(true));
                            }
                            part.insert("text".to_string(), json!(thinking.thinking));
                            if let Some(signature) = same
                                .then(|| signature(thinking.thinking_signature.as_deref()))
                                .flatten()
                            {
                                part.insert("thoughtSignature".to_string(), json!(signature));
                            }
                            parts.push(Value::Object(part));
                        }
                        AssistantBlock::ToolCall(call) => {
                            if same {
                                same_route_call_ids.insert(call.id.clone());
                            }
                            let own = same
                                .then(|| signature(call.thought_signature.as_deref()))
                                .flatten();
                            let key = (own.is_some()
                                || (requires_tool_call_signature
                                    && same
                                    && !replay_signatures.is_empty()))
                            .then(|| replay_key(&call.id, &call.name, &call.arguments));
                            if let (Some(own), Some(key)) = (&own, &key) {
                                next_signatures.push((key.clone(), own.clone()));
                            }
                            let thought_signature = own
                                .or_else(|| {
                                    (requires_tool_call_signature && same)
                                        .then(|| {
                                            key.as_ref()
                                                .and_then(|key| replay_signatures.get(key))
                                                .cloned()
                                        })
                                        .flatten()
                                })
                                .or_else(|| {
                                    requires_tool_call_signature
                                        .then(|| SKIP_THOUGHT_SIGNATURE_VALIDATOR.to_string())
                                });
                            let mut function_call = Map::from_iter([
                                ("name".to_string(), json!(call.name)),
                                ("args".to_string(), Value::Object(call.arguments.clone())),
                            ]);
                            if same || requires_tool_call_id(&model.id) {
                                function_call.insert("id".to_string(), json!(call.id));
                            }
                            let mut part = Map::from_iter([(
                                "functionCall".to_string(),
                                Value::Object(function_call),
                            )]);
                            if let Some(signature) = thought_signature {
                                part.insert("thoughtSignature".to_string(), json!(signature));
                            }
                            parts.push(Value::Object(part));
                        }
                    }
                }
                replay_signatures.extend(next_signatures);
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            Message::ToolResult(result) => {
                let text = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        InputBlock::Text(text) if !text.text.is_empty() => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let has_image_blocks = result
                    .content
                    .iter()
                    .any(|block| {
                        matches!(block, InputBlock::Image(image) if !image.data.trim().is_empty())
                    });
                let images: Vec<Value> = if model.takes_images() {
                    result
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            InputBlock::Image(image) if !image.data.trim().is_empty() => {
                                Some(inline_image(&image.data, &image.mime_type))
                            }
                            InputBlock::Text(_) | InputBlock::Image(_) => None,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let value = if !text.is_empty() {
                    text
                } else if has_image_blocks {
                    "(see attached image)".to_string()
                } else {
                    String::new()
                };
                let multimodal = supports_multimodal_function_response(&model.id);
                let mut response = Map::from_iter([
                    ("name".to_string(), json!(result.tool_name)),
                    (
                        "response".to_string(),
                        if result.is_error {
                            json!({ "error": value })
                        } else {
                            json!({ "output": value })
                        },
                    ),
                ]);
                if !images.is_empty() && multimodal {
                    response.insert("parts".to_string(), Value::Array(images.clone()));
                }
                if same_route_call_ids.contains(&result.tool_call_id)
                    || requires_tool_call_id(&model.id)
                {
                    response.insert("id".to_string(), json!(result.tool_call_id));
                }
                let part = json!({ "functionResponse": response });
                match active_results.and_then(|index| contents.get_mut(index)) {
                    Some(turn) => {
                        if let Some(Value::Array(parts)) = turn.get_mut("parts") {
                            parts.push(part);
                        }
                    }
                    None => {
                        active_results = Some(contents.len());
                        contents.push(json!({ "role": "user", "parts": [part] }));
                    }
                }
                if !images.is_empty() && !multimodal {
                    let mut parts = vec![json!({ "text": "Tool result image:" })];
                    parts.extend(images);
                    pending_image_turns.push(json!({ "role": "user", "parts": parts }));
                }
            }
        }
    }
    contents.append(&mut pending_image_turns);
    if contents.is_empty() {
        contents.push(json!({ "role": "user", "parts": [{ "text": " " }] }));
    }
    contents
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
