//! Prepares a stored conversation for one target model.
//!
//! Replays reasoning only where the target can read it, keeps a failed turn's place without
//! replaying its output, replaces images for models without image input, moves asynchronous
//! results next to their calls when the target has no asynchronous tools, and gives every
//! unanswered call an error result.

use std::collections::HashMap;
use std::collections::HashSet;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use super::AssistantBlock;
use super::AssistantMessage;
use super::InputBlock;
use super::Message;
use super::StopReason;
use super::TextContent;
use super::ToolCall;
use super::ToolResultMessage;
use super::UserContent;
use crate::openai_models::InputModality;

const NON_VISION_USER_IMAGE_PLACEHOLDER: &str = "(image omitted: model does not support images)";
const NON_VISION_TOOL_IMAGE_PLACEHOLDER: &str =
    "(tool image omitted: model does not support images)";
const MISSING_TOOL_RESULT_TEXT: &str = "No result provided";

/// Older failed turns stored this text in place of content.
pub const STREAM_ERROR_FALLBACK_TEXT: &str = "[assistant turn failed before producing content]";

/// Keeps a failed turn's place without replaying its unfinished output.
pub const FAILED_ASSISTANT_REPLAY_TEXT: &str = "[This turn failed before it completed. Do not redo its work without confirming with the user first.]";

/// The model a conversation is being prepared for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    pub provider: String,
    pub api: String,
    pub id: String,
    pub input: Vec<InputModality>,
}

/// How the target model treats reasoning from the message's source model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingReplayMode {
    /// Replay reasoning only from the same provider, API and model.
    Default,
    /// The target reads the source's reasoning as its own.
    Preserve,
    /// The target cannot read the source's reasoning at all.
    Drop,
}

/// Decides how the target reads a message's reasoning.
pub type ThinkingReplayModeFn<'a> = &'a dyn Fn(&AssistantMessage, &ModelRef) -> ThinkingReplayMode;

/// Rewrites a foreign tool call id into one the target accepts.
pub type NormalizeToolCallIdFn<'a> = &'a dyn Fn(&str, &ModelRef, &AssistantMessage) -> String;

/// What the target model's adapter decides.
#[derive(Default)]
pub struct TransformHooks<'a> {
    /// Without it, every pair is `Default`.
    pub thinking_replay_mode: Option<ThinkingReplayModeFn<'a>>,
    pub normalize_tool_call_id: Option<NormalizeToolCallIdFn<'a>>,
}

enum FailedReplay {
    Keep,
    Drop,
    Marker,
}

fn is_same_route(message: &AssistantMessage, model: &ModelRef) -> bool {
    message.provider == model.provider && message.api == model.api && message.model == model.id
}

fn is_stream_error_fallback_text(text: &str) -> bool {
    let text = text.trim();
    text.is_empty() || text == STREAM_ERROR_FALLBACK_TEXT
}

/// Classifies a failed turn before its thinking or tool calls are projected.
fn resolve_failed_replay(message: &AssistantMessage) -> FailedReplay {
    if !matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
        return FailedReplay::Keep;
    }
    if message
        .content
        .iter()
        .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
    {
        return FailedReplay::Drop;
    }
    let has_text = message.content.iter().any(|block| {
        matches!(block, AssistantBlock::Text(text) if !is_stream_error_fallback_text(&text.text))
    });
    if has_text {
        FailedReplay::Marker
    } else {
        FailedReplay::Drop
    }
}

fn replace_images_with_placeholder(content: Vec<InputBlock>, placeholder: &str) -> Vec<InputBlock> {
    let mut result: Vec<InputBlock> = Vec::with_capacity(content.len());
    for block in content {
        let InputBlock::Image(image) = &block else {
            result.push(block);
            continue;
        };
        let repeated =
            matches!(result.last(), Some(InputBlock::Text(text)) if text.text == placeholder);
        // An image without data is not an attachment, so nothing stands in for it.
        if !image.data.trim().is_empty() && !repeated {
            result.push(InputBlock::Text(TextContent {
                text: placeholder.to_string(),
                text_signature: None,
            }));
        }
    }
    result
}

fn transform_assistant(
    message: AssistantMessage,
    model: &ModelRef,
    tool_call_id_map: &mut HashMap<String, String>,
    hooks: &TransformHooks<'_>,
) -> AssistantMessage {
    let replay_mode = hooks
        .thinking_replay_mode
        .map_or(ThinkingReplayMode::Default, |resolve| {
            resolve(&message, model)
        });
    let same_model = replay_mode == ThinkingReplayMode::Preserve || is_same_route(&message, model);
    let mut content = Vec::with_capacity(message.content.len());
    for block in &message.content {
        match block {
            AssistantBlock::Thinking(thinking) => {
                if replay_mode == ThinkingReplayMode::Drop {
                    continue;
                }
                if thinking.redacted == Some(true) {
                    if same_model {
                        content.push(block.clone());
                    }
                    continue;
                }
                if same_model
                    && thinking
                        .thinking_signature
                        .as_ref()
                        .is_some_and(|signature| !signature.is_empty())
                {
                    content.push(block.clone());
                    continue;
                }
                if thinking.thinking.trim().is_empty() {
                    continue;
                }
                content.push(if same_model {
                    block.clone()
                } else {
                    AssistantBlock::Text(TextContent {
                        text: thinking.thinking.clone(),
                        text_signature: None,
                    })
                });
            }
            AssistantBlock::Text(text) => {
                content.push(if same_model {
                    block.clone()
                } else {
                    AssistantBlock::Text(TextContent {
                        text: text.text.clone(),
                        text_signature: None,
                    })
                });
            }
            AssistantBlock::ToolCall(call) => {
                // Pairing uses the trimmed ids as shared keys, before the target's own rewrite.
                let trimmed_id = call.id.trim().to_string();
                if same_model {
                    content.push(AssistantBlock::ToolCall(ToolCall {
                        id: trimmed_id,
                        ..call.clone()
                    }));
                    continue;
                }
                let id = hooks.normalize_tool_call_id.map_or_else(
                    || trimmed_id.clone(),
                    |normalize| normalize(&trimmed_id, model, &message),
                );
                if id != trimmed_id {
                    tool_call_id_map.insert(trimmed_id, id.clone());
                }
                content.push(AssistantBlock::ToolCall(ToolCall {
                    is_async: false,
                    id,
                    thought_signature: None,
                    ..call.clone()
                }));
            }
        }
    }
    AssistantMessage { content, ..message }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

struct Pending {
    tool_calls: Vec<ToolCall>,
    result_ids: HashSet<String>,
}

impl Pending {
    fn flush(&mut self, result: &mut Vec<Message>) {
        for call in self.tool_calls.drain(..) {
            if !self.result_ids.contains(&call.id) {
                result.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: call.id,
                    tool_name: call.name,
                    content: vec![InputBlock::Text(TextContent {
                        text: MISSING_TOOL_RESULT_TEXT.to_string(),
                        text_signature: None,
                    })],
                    details: None,
                    is_error: true,
                    timestamp: now_millis(),
                }));
            }
        }
        self.result_ids.clear();
    }
}

/// Returns `messages` prepared for `model`; the input is left unchanged.
pub fn transform_messages(
    messages: &[Message],
    model: &ModelRef,
    hooks: &TransformHooks<'_>,
) -> Vec<Message> {
    let mut tool_call_id_map = HashMap::new();
    // Other models need ordinary adjacent calls and results. Keep real delayed outcomes before
    // the source model's asynchronous capability is stripped.
    let mut async_owners: HashMap<String, usize> = HashMap::new();
    let mut relocated: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut moved_results: HashSet<usize> = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            Message::Assistant(assistant) => {
                let same_model = is_same_route(assistant, model);
                for block in &assistant.content {
                    if let AssistantBlock::ToolCall(call) = block {
                        let id = call.id.trim();
                        if call.is_async && !same_model {
                            async_owners.insert(id.to_string(), index);
                        } else {
                            async_owners.remove(id);
                        }
                    }
                }
            }
            Message::ToolResult(tool_result) => {
                if let Some(owner) = async_owners.remove(tool_result.tool_call_id.trim()) {
                    relocated.entry(owner).or_default().push(index);
                    moved_results.insert(index);
                }
            }
            Message::User(_) => {}
        }
    }
    let order: Vec<usize> = if moved_results.is_empty() {
        (0..messages.len()).collect()
    } else {
        (0..messages.len())
            .filter(|index| !moved_results.contains(index))
            .flat_map(|index| {
                std::iter::once(index).chain(relocated.get(&index).into_iter().flatten().copied())
            })
            .collect()
    };

    let supports_images = model.input.contains(&InputModality::Image);
    let mut result = Vec::with_capacity(order.len());
    // Kept in call order; a repeated id keeps its first place.
    let mut pending_async_calls: Vec<ToolCall> = Vec::new();
    let mut pending = Pending {
        tool_calls: Vec::new(),
        result_ids: HashSet::new(),
    };

    for index in order {
        match messages[index].clone() {
            Message::Assistant(assistant) => {
                let failed_replay = resolve_failed_replay(&assistant);
                let assistant = transform_assistant(assistant, model, &mut tool_call_id_map, hooks);
                pending.flush(&mut result);
                match failed_replay {
                    FailedReplay::Drop => continue,
                    FailedReplay::Marker => {
                        result.push(Message::Assistant(AssistantMessage {
                            content: vec![AssistantBlock::Text(TextContent {
                                text: FAILED_ASSISTANT_REPLAY_TEXT.to_string(),
                                text_signature: None,
                            })],
                            ..assistant
                        }));
                        continue;
                    }
                    FailedReplay::Keep => {}
                }
                for block in &assistant.content {
                    let AssistantBlock::ToolCall(call) = block else {
                        continue;
                    };
                    if call.is_async {
                        match pending_async_calls
                            .iter_mut()
                            .find(|pending_call| pending_call.id == call.id)
                        {
                            Some(pending_call) => *pending_call = call.clone(),
                            None => pending_async_calls.push(call.clone()),
                        }
                    } else {
                        pending.tool_calls.push(call.clone());
                    }
                }
                result.push(Message::Assistant(assistant));
            }
            Message::User(mut user) => {
                if !supports_images && let UserContent::Blocks(blocks) = user.content {
                    user.content = UserContent::Blocks(replace_images_with_placeholder(
                        blocks,
                        NON_VISION_USER_IMAGE_PLACEHOLDER,
                    ));
                }
                pending.flush(&mut result);
                result.push(Message::User(user));
            }
            Message::ToolResult(mut tool_result) => {
                if !supports_images {
                    tool_result.content = replace_images_with_placeholder(
                        tool_result.content,
                        NON_VISION_TOOL_IMAGE_PLACEHOLDER,
                    );
                }
                let trimmed_id = tool_result.tool_call_id.trim();
                let tool_call_id = tool_call_id_map
                    .get(trimmed_id)
                    .cloned()
                    .unwrap_or_else(|| trimmed_id.to_string());
                tool_result.tool_call_id = tool_call_id.clone();
                pending_async_calls.retain(|call| call.id != tool_call_id);
                pending.result_ids.insert(tool_call_id);
                result.push(Message::ToolResult(tool_result));
            }
        }
    }
    // Asynchronous calls may get their results after later assistant fragments. Only a closed
    // conversation without their result needs the ordinary missing-result repair.
    pending.tool_calls.append(&mut pending_async_calls);
    pending.flush(&mut result);
    result
}

#[cfg(test)]
#[path = "transform_tests.rs"]
mod tests;
