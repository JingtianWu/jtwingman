//! The contract's messages as Anthropic Messages API messages, tool results and replayed thinking
//! included.

use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::UserContent;
use serde_json::Value;
use serde_json::json;

/// Stands in for a turn whose only content was reasoning the request leaves out.
pub const OMITTED_REASONING_TEXT: &str = "[assistant reasoning omitted]";
const TOOL_ERROR_WITHOUT_OUTPUT_TEXT: &str = "[tool error with no output]";
const ATTACHED_IMAGE_TEXT: &str = "(see attached image)";
/// The signature OpenAI-compatible providers give replayed `reasoning_content`; it is not
/// Anthropic thinking.
const REASONING_CONTENT_SIGNATURE: &str = "reasoning_content";
const IMAGE_MEDIA_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];
// Resource-safety ceiling above Anthropic's direct request envelope.
const INLINE_IMAGES_DECODE_SAFETY_BYTES: usize = 64 * 1024 * 1024;

/// A conservative decoded size, to enforce the image budget before decoding.
fn estimate_base64_decoded_bytes(data: &str) -> usize {
    let is_space = |byte: &u8| *byte <= 0x20;
    let effective_len = data.bytes().filter(|byte| !is_space(byte)).count();
    if effective_len == 0 {
        return 0;
    }
    let mut tail = data.bytes().rev().filter(|byte| !is_space(byte));
    let padding = match (tail.next(), tail.next()) {
        (Some(b'='), Some(b'=')) => 2,
        (Some(b'='), _) => 1,
        _ => 0,
    };
    (effective_len * 3 / 4).saturating_sub(padding)
}

/// The decoded bytes of every inline image in one request.
#[derive(Default)]
struct ImageBudget {
    total_bytes: usize,
}

impl ImageBudget {
    fn image_block(&mut self, image: &ImageContent) -> Result<Value, String> {
        let bytes = estimate_base64_decoded_bytes(&image.data);
        if self.total_bytes + bytes > INLINE_IMAGES_DECODE_SAFETY_BYTES {
            return Err(
                "Anthropic inline images exceed the 64 MB aggregate decoded safety limit."
                    .to_string(),
            );
        }
        // The image preparation step chooses the format.
        if !IMAGE_MEDIA_TYPES.contains(&image.mime_type.as_str()) {
            return Err(format!(
                "Unsupported Anthropic image media type: {}",
                image.mime_type
            ));
        }
        self.total_bytes += bytes;
        Ok(json!({
            "type": "image",
            "source": { "type": "base64", "media_type": image.mime_type, "data": image.data },
        }))
    }
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// Anthropic tool results continue the preceding assistant turn, so that turn's signed thinking
/// is kept even when the next request disables new thinking.
fn find_active_tool_turn_assistant_index(messages: &[Message]) -> Option<usize> {
    let mut tool_result_ids = HashSet::new();
    let mut index = messages.len();
    while let Some(Message::ToolResult(result)) = index.checked_sub(1).map(|i| &messages[i]) {
        tool_result_ids.insert(result.tool_call_id.as_str());
        index -= 1;
    }
    if tool_result_ids.is_empty() {
        return None;
    }
    let assistant_index = index.checked_sub(1)?;
    let Message::Assistant(assistant) = &messages[assistant_index] else {
        return None;
    };
    let tool_call_ids: HashSet<&str> = assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantBlock::ToolCall(call) => Some(call.id.as_str()),
            _ => None,
        })
        .collect();
    tool_result_ids
        .iter()
        .all(|id| tool_call_ids.contains(id))
        .then_some(assistant_index)
}

fn user_content(content: &UserContent, budget: &mut ImageBudget) -> Result<Option<Value>, String> {
    let blocks = match content {
        UserContent::Text(text) => {
            return Ok((!text.trim().is_empty()).then(|| Value::String(text.clone())));
        }
        UserContent::Blocks(blocks) => blocks,
    };
    let mut converted = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            InputBlock::Text(text) if !text.text.trim().is_empty() => {
                converted.push(text_block(&text.text));
            }
            InputBlock::Text(_) => {}
            InputBlock::Image(image) => converted.push(budget.image_block(image)?),
        }
    }
    Ok((!converted.is_empty()).then_some(Value::Array(converted)))
}

fn tool_result_content(
    content: &[InputBlock],
    is_error: bool,
    budget: &mut ImageBudget,
) -> Result<Value, String> {
    let has_images = content
        .iter()
        .any(|block| matches!(block, InputBlock::Image(image) if !image.data.trim().is_empty()));
    if !has_images {
        let text = content
            .iter()
            .filter_map(|block| match block {
                InputBlock::Text(text) if !text.text.is_empty() => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let text = if !text.trim().is_empty() {
            text
        } else if is_error {
            TOOL_ERROR_WITHOUT_OUTPUT_TEXT.to_string()
        } else {
            String::new()
        };
        return Ok(Value::String(text));
    }
    let mut blocks = Vec::with_capacity(content.len() + 1);
    let mut has_text = false;
    for block in content {
        match block {
            InputBlock::Text(text) if !text.text.is_empty() => {
                blocks.push(text_block(&text.text));
                has_text = true;
            }
            InputBlock::Image(image) if !image.data.trim().is_empty() => {
                blocks.push(budget.image_block(image)?);
            }
            _ => {}
        }
    }
    if !has_text {
        blocks.insert(0, text_block(ATTACHED_IMAGE_TEXT));
    }
    Ok(Value::Array(blocks))
}

/// Converts messages already prepared for the target model by the transcript transform, with
/// the indexes of converted transient context carriers, which cannot anchor the cached prefix.
/// `retains_runtime_context` says whether the model keeps carriers in its history by default.
pub(crate) fn convert_messages(
    messages: &[Message],
    replay_thinking_enabled: bool,
    retains_runtime_context: bool,
    allow_empty_signature: bool,
) -> Result<(Vec<Value>, HashSet<usize>), String> {
    let mut params = Vec::with_capacity(messages.len());
    let mut cache_breakpoint_opt_outs = HashSet::new();
    let mut budget = ImageBudget::default();
    let active_tool_turn_assistant_index = if replay_thinking_enabled {
        None
    } else {
        find_active_tool_turn_assistant_index(messages)
    };
    let mut index = 0;
    while index < messages.len() {
        match &messages[index] {
            Message::User(message) => {
                if let Some(content) = user_content(&message.content, &mut budget)? {
                    if message.runtime_context_carrier == Some(true)
                        && !message
                            .runtime_context_carrier_retained
                            .unwrap_or(retains_runtime_context)
                    {
                        cache_breakpoint_opt_outs.insert(params.len());
                    }
                    params.push(json!({ "role": "user", "content": content }));
                }
            }
            Message::Assistant(message) => {
                let mut blocks = Vec::with_capacity(message.content.len());
                let mut omitted_thinking = false;
                for block in &message.content {
                    match block {
                        AssistantBlock::Text(text) => {
                            if !text.text.trim().is_empty() {
                                blocks.push(text_block(&text.text));
                            }
                        }
                        AssistantBlock::Thinking(thinking) => {
                            if !replay_thinking_enabled
                                && active_tool_turn_assistant_index != Some(index)
                            {
                                omitted_thinking = true;
                                continue;
                            }
                            let signature = thinking
                                .thinking_signature
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or_default();
                            if thinking.redacted == Some(true) {
                                let Some(data) = thinking
                                    .thinking_signature
                                    .as_deref()
                                    .filter(|data| !data.is_empty())
                                else {
                                    return Err(
                                        "redacted thinking block is missing its opaque signature"
                                            .to_string(),
                                    );
                                };
                                blocks.push(json!({ "type": "redacted_thinking", "data": data }));
                                continue;
                            }
                            let is_reasoning_content = signature == REASONING_CONTENT_SIGNATURE;
                            let has_native_signature =
                                !signature.is_empty() && !is_reasoning_content;
                            if thinking.thinking.trim().is_empty() && !has_native_signature {
                                continue;
                            }
                            if signature.is_empty() && !allow_empty_signature {
                                blocks.push(text_block(&thinking.thinking));
                            } else if !is_reasoning_content {
                                blocks.push(json!({
                                    "type": "thinking",
                                    "thinking": thinking.thinking,
                                    "signature": signature,
                                }));
                            }
                        }
                        AssistantBlock::ToolCall(call) => {
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": call.id,
                                "name": call.name,
                                "input": call.arguments,
                            }));
                        }
                    }
                }
                if blocks.is_empty() && omitted_thinking {
                    blocks.push(text_block(OMITTED_REASONING_TEXT));
                }
                if !blocks.is_empty() {
                    params.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            Message::ToolResult(_) => {
                let mut tool_results = Vec::new();
                while let Some(Message::ToolResult(result)) = messages.get(index) {
                    tool_results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": result.tool_call_id,
                        "content": tool_result_content(
                            &result.content,
                            result.is_error,
                            &mut budget,
                        )?,
                        "is_error": result.is_error,
                    }));
                    index += 1;
                }
                params.push(json!({ "role": "user", "content": tool_results }));
                continue;
            }
        }
        index += 1;
    }
    Ok((params, cache_breakpoint_opt_outs))
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
