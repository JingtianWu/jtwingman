//! The stream reducer's tool calls: streamed tool-call deltas, tool calls recovered from DeepSeek's
//! DSML markup, encrypted reasoning kept with its call, and the finalization that publishes only
//! executable calls.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::quote_unsafe_integer_literals;
use serde_json::Map;
use serde_json::Value;

use crate::html_entities::decode_arguments;
use crate::stream::Current;
use crate::stream::StreamReducer;
use crate::tool_call_deltas::random_call_id;

const MALFORMED_TOOL_CALL_MESSAGE: &str = "Provider returned an incomplete or malformed tool call";

/// A Gemini thought signature an OpenAI-compatible route attaches to a tool call.
fn tool_call_thought_signature(call: &Map<String, Value>) -> Option<String> {
    let non_empty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|signature| !signature.is_empty())
            .map(str::to_string)
    };
    non_empty(
        call.get("extra_content")
            .and_then(|extra| extra.get("google"))
            .and_then(|google| google.get("thought_signature")),
    )
    .or_else(|| {
        non_empty(
            call.get("function")
                .and_then(|function| function.get("thought_signature")),
        )
    })
    .or_else(|| non_empty(call.get("thought_signature")))
}

pub(crate) fn tool_call_at<'a>(
    output: &'a mut AssistantMessage,
    indexes: &[usize],
    index: usize,
) -> Option<&'a mut ToolCall> {
    let position = indexes.iter().position(|known| *known == index)?;
    match output.content.get_mut(position) {
        Some(AssistantBlock::ToolCall(call)) => Some(call),
        _ => None,
    }
}

impl StreamReducer {
    /// Keeps encrypted provider reasoning attached to the first tool call with its id.
    fn remember_tool_call(&mut self, id: &str, index: usize, previous_id: &str) {
        let tracker = &mut self.encrypted;
        if previous_id != id
            && let Some((previous_index, signature)) =
                tracker.first_blocks.get(previous_id).cloned()
            && previous_index == index
        {
            tracker.first_blocks.remove(previous_id);
            if let Some(signature) = signature
                && let Some(call) = tool_call_at(&mut self.output, &self.indexes, index)
                && call.thought_signature.as_deref() == Some(signature.as_str())
            {
                call.thought_signature = None;
            }
        }
        if id.is_empty() || tracker.first_blocks.contains_key(id) {
            return;
        }
        let pending = tracker.pending_details.remove(id);
        tracker
            .first_blocks
            .insert(id.to_string(), (index, pending.clone()));
        if let Some(pending) = pending
            && let Some(call) = tool_call_at(&mut self.output, &self.indexes, index)
        {
            call.thought_signature = Some(pending);
        }
    }

    pub(crate) fn consume_reasoning_details(&mut self, details: Option<&Value>) {
        let Some(Value::Array(details)) = details else {
            return;
        };
        for detail in details.iter().filter_map(Value::as_object) {
            let non_empty = |key: &str| {
                detail
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
            };
            if detail.get("type").and_then(Value::as_str) != Some("reasoning.encrypted")
                || non_empty("data").is_none()
            {
                continue;
            }
            let Some(id) = non_empty("id") else {
                continue;
            };
            let serialized = Value::Object(detail.clone()).to_string();
            if let Some((index, signature)) = self.encrypted.first_blocks.get_mut(id) {
                *signature = Some(serialized.clone());
                let index = *index;
                if let Some(call) = tool_call_at(&mut self.output, &self.indexes, index) {
                    call.thought_signature = Some(serialized);
                }
            } else {
                self.encrypted
                    .pending_details
                    .insert(id.to_string(), serialized);
            }
        }
    }

    /// Ends the current tool call so the next block starts after it.
    fn leave_tool_call(&mut self) {
        if matches!(self.current, Some(Current::ToolCall(_))) {
            self.current = None;
            self.flush_post_tool_deltas();
        }
    }

    pub(crate) fn apply_tool_call_delta(&mut self, call: &Map<String, Value>) {
        let stream_index = call.get("index").and_then(Value::as_i64);
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let function = call.get("function");
        let name = function
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let arguments = function
            .and_then(|function| function.get("arguments"))
            .and_then(Value::as_str)
            .filter(|arguments| !arguments.is_empty());
        let known = stream_index
            .and_then(|stream_index| self.tool_by_stream_index.get(&stream_index).copied())
            .or_else(|| id.and_then(|id| self.tool_by_id.get(id).copied()));
        let index = match known {
            Some(index) => index,
            None => {
                self.leave_tool_call();
                self.before_content_block();
                let block_id = id.unwrap_or_default().to_string();
                let index = self.push_block(AssistantBlock::ToolCall(ToolCall {
                    is_async: false,
                    id: block_id.clone(),
                    name: name.unwrap_or_default().to_string(),
                    arguments: Map::new(),
                    thought_signature: tool_call_thought_signature(call),
                    execution_mode: None,
                }));
                self.tool_arguments.insert(index, String::new());
                self.remember_tool_call(&block_id, index, &block_id);
                let partial = self.partial();
                self.push_event(AssistantMessageEvent::ToolCallStart {
                    content_index: index,
                    partial,
                });
                index
            }
        };
        if let Some(stream_index) = stream_index {
            self.tool_by_stream_index
                .entry(stream_index)
                .or_insert(index);
        }
        if let Some(id) = id {
            let previous_id = tool_call_at(&mut self.output, &self.indexes, index)
                .map(|block| std::mem::replace(&mut block.id, id.to_string()))
                .unwrap_or_default();
            self.tool_by_id.insert(id.to_string(), index);
            self.remember_tool_call(id, index, &previous_id);
        }
        self.current = Some(Current::ToolCall(index));
        // A non-empty name snapshot replaces the stored one, so fragmented or corrected names
        // never freeze on the first fragment.
        let signature = tool_call_thought_signature(call);
        if let Some(block) = tool_call_at(&mut self.output, &self.indexes, index) {
            if let Some(name) = name {
                block.name = name.to_string();
            }
            if signature.is_some() {
                block.thought_signature = signature;
            }
        }
        if let Some(arguments) = arguments {
            self.tool_arguments
                .entry(index)
                .or_default()
                .push_str(arguments);
            let partial = Some(self.partial());
            self.push_event(AssistantMessageEvent::ToolCallDelta {
                content_index: index,
                delta: arguments.to_string(),
                partial,
            });
        }
    }

    /// A tool call DeepSeek wrote as DSML markup. DSML has no call id, so the call gets a
    /// random one that a later response cannot alias.
    pub(crate) fn append_recovered_tool_call(
        &mut self,
        name: String,
        arguments: Map<String, Value>,
    ) {
        self.leave_tool_call();
        self.before_content_block();
        let partial_arguments = Value::Object(arguments.clone()).to_string();
        let index = self.push_block(AssistantBlock::ToolCall(ToolCall {
            is_async: false,
            id: random_call_id(),
            name,
            arguments,
            thought_signature: None,
            execution_mode: None,
        }));
        self.tool_arguments.insert(index, partial_arguments.clone());
        self.current = Some(Current::ToolCall(index));
        let partial = self.partial();
        self.push_event(AssistantMessageEvent::ToolCallStart {
            content_index: index,
            partial,
        });
        let partial = Some(self.partial());
        self.push_event(AssistantMessageEvent::ToolCallDelta {
            content_index: index,
            delta: partial_arguments,
            partial,
        });
    }

    /// Publishes only executable tool calls: a stop without text promotes calls to a tool turn
    /// when `allow_silent_promotion`, and calls with no name or unparsable arguments fail the
    /// turn.
    pub(crate) fn finalize_tool_calls(&mut self, allow_silent_promotion: bool) {
        let is_tool_call = |block: &AssistantBlock| matches!(block, AssistantBlock::ToolCall(_));
        let has_tool_calls = self.output.content.iter().any(is_tool_call);
        if self.output.stop_reason == StopReason::ToolUse && !has_tool_calls {
            self.output.stop_reason = StopReason::Stop;
        }
        let has_text = self.output.content.iter().any(
            |block| matches!(block, AssistantBlock::Text(text) if !text.text.trim().is_empty()),
        );
        if self.output.stop_reason == StopReason::Stop
            && allow_silent_promotion
            && has_tool_calls
            && !has_text
        {
            self.output.stop_reason = StopReason::ToolUse;
        }
        if self.output.stop_reason != StopReason::ToolUse {
            self.remove_tool_calls();
            return;
        }
        let mut parsed = Vec::new();
        for (position, block) in self.output.content.iter().enumerate() {
            let AssistantBlock::ToolCall(call) = block else {
                continue;
            };
            let arguments = self
                .tool_arguments
                .get(&self.indexes[position])
                .map(String::as_str)
                .unwrap_or_default();
            let valid = !call.name.trim().is_empty() && !arguments.trim().is_empty();
            match serde_json::from_str(&quote_unsafe_integer_literals(arguments)) {
                Ok(Value::Object(arguments)) if valid => parsed.push((position, arguments)),
                _ => {
                    self.output.stop_reason = StopReason::Error;
                    self.output.error_message = Some(MALFORMED_TOOL_CALL_MESSAGE.to_string());
                    self.remove_tool_calls();
                    return;
                }
            }
        }
        for (position, mut arguments) in parsed {
            if self.decode_argument_entities {
                decode_arguments(&mut arguments);
            }
            if let AssistantBlock::ToolCall(call) = &mut self.output.content[position] {
                call.arguments = arguments;
            }
        }
    }

    pub(crate) fn remove_tool_calls(&mut self) {
        // End retained blocks while their event indexes still address the partial message.
        self.finish_retained_blocks();
        let content = std::mem::take(&mut self.output.content);
        let mut kept = Vec::with_capacity(content.len());
        let mut indexes = Vec::with_capacity(content.len());
        for (position, block) in content.into_iter().enumerate() {
            if !matches!(block, AssistantBlock::ToolCall(_)) {
                kept.push(block);
                indexes.push(self.indexes[position]);
            }
        }
        self.output.content = kept;
        self.indexes = indexes;
    }
}
