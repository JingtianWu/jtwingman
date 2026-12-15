//! Converse's event stream as contract events: AWS event-stream frames, each an event named by
//! `:event-type` with a JSON payload, or an exception named by `:exception-type`.

use std::collections::HashMap;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use aws_smithy_eventstream::frame::DecodedFrame;
use aws_smithy_eventstream::frame::MessageFrameDecoder;
use aws_smithy_types::event_stream::Message as FrameMessage;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::BytesMut;
use codex_anthropic::stream_reducer::StreamError;
use codex_anthropic::stream_reducer::apply_refusal;
use codex_anthropic::stream_reducer::parse_terminal_tool_arguments;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::ContextUsage;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use serde_json::Map;
use serde_json::Value;

use crate::model::BedrockModel;
use crate::model::uses_streaming_refusal_contract;

/// Bedrock's words for a prompt past the model's context.
pub fn is_context_overflow(body: &str) -> bool {
    let lower = body.to_lowercase();
    let validation = lower.contains("validationexception") || lower.contains("validation");
    let stream_error = lower.contains("modelstreamerrorexception");
    (validation
        && (lower.contains("input is too long")
            || lower.contains("max input token")
            || (lower.contains("input token") && lower.contains("exceed"))
            || ((lower.contains("exceeds the max") || lower.contains("exceed the max"))
                && lower.contains("tokens"))))
        || (stream_error
            && (lower.contains("input is too long") || lower.contains("too many input tokens")))
}

/// Exceptions' prefixes, so retry and overflow matching sees stable categories.
pub fn error_prefix(exception: &str) -> String {
    let name = {
        let mut chars = exception.chars();
        chars
            .next()
            .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
            .unwrap_or_default()
    };
    match name.as_str() {
        "InternalServerException" => "Internal server error".to_string(),
        "ModelStreamErrorException" => "Model stream error".to_string(),
        "ValidationException" => "Validation error".to_string(),
        "ThrottlingException" => "Throttling error".to_string(),
        "ServiceUnavailableException" => "Service unavailable".to_string(),
        _ => name,
    }
}

/// An exception's message as the stream reports it.
pub fn exception_message(exception: &str, payload: &Value) -> String {
    let message = payload["message"]
        .as_str()
        .or_else(|| payload["Message"].as_str())
        .unwrap_or("An unknown error occurred");
    format!("{}: {message}", error_prefix(exception))
}

/// One decoded stream message.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Event { name: String, payload: Value },
    Exception { name: String, payload: Value },
}

fn header(message: &FrameMessage, name: &str) -> Option<String> {
    message
        .headers()
        .iter()
        .find(|header| header.name().as_str() == name)
        .and_then(|header| header.value().as_string().ok())
        .map(|value| value.as_str().to_string())
}

/// Splits the response bytes into Converse's messages.
#[derive(Default)]
pub struct Frames {
    decoder: MessageFrameDecoder,
    buffer: BytesMut,
    incomplete: bool,
}

impl Frames {
    /// Consume frames in order, retaining earlier events if a later frame fails.
    pub fn push(
        &mut self,
        chunk: &[u8],
        mut consume: impl FnMut(&Frame) -> Result<(), StreamError>,
    ) -> Result<(), StreamError> {
        self.buffer.extend_from_slice(chunk);
        loop {
            // The decoder can consume a prelude while leaving an empty buffer.
            self.incomplete |= !self.buffer.is_empty();
            match self.decoder.decode_frame(&mut self.buffer) {
                Ok(DecodedFrame::Complete(message)) => {
                    self.incomplete = false;
                    let payload = if message.payload().is_empty() {
                        Value::Object(Map::new())
                    } else {
                        serde_json::from_slice(message.payload()).map_err(|_| {
                            StreamError::new("Bedrock stream error: malformed event payload")
                        })?
                    };
                    let message_type = header(&message, ":message-type");
                    let frame = if message_type.as_deref() == Some("exception") {
                        Frame::Exception {
                            name: header(&message, ":exception-type").unwrap_or_default(),
                            payload,
                        }
                    } else if message_type.as_deref() == Some("error") {
                        Frame::Exception {
                            name: header(&message, ":error-code").unwrap_or_default(),
                            payload: header(&message, ":error-message")
                                .map(|message| serde_json::json!({ "message": message }))
                                .unwrap_or(payload),
                        }
                    } else {
                        Frame::Event {
                            name: header(&message, ":event-type").unwrap_or_default(),
                            payload,
                        }
                    };
                    consume(&frame)?;
                }
                Ok(DecodedFrame::Incomplete) => return Ok(()),
                Err(error) => {
                    return Err(StreamError::new(format!(
                        "Bedrock stream error: malformed frame ({error})"
                    )));
                }
            }
        }
    }

    pub fn finish(&self) -> Result<(), StreamError> {
        if self.incomplete {
            Err(StreamError::new(
                "Bedrock stream ended with an incomplete frame",
            ))
        } else {
            Ok(())
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// Converse's stop reasons.
fn stop_reason(reason: Option<&str>) -> (StopReason, Option<String>) {
    match reason {
        Some("end_turn" | "stop_sequence") => (StopReason::Stop, None),
        Some("max_tokens" | "model_context_window_exceeded") => (StopReason::Length, None),
        Some("tool_use") => (StopReason::ToolUse, None),
        Some(reason) => (StopReason::Error, Some(reason.to_string())),
        None => (StopReason::Error, None),
    }
}

/// Builds one reply from Converse's events.
pub struct StreamReducer {
    output: AssistantMessage,
    events: Vec<AssistantMessageEvent>,
    /// Claude classifiers may refuse after partial output, so on those routes nothing is
    /// delivered until `messageStop` shows the reply stands.
    deferred: Option<Vec<AssistantMessageEvent>>,
    /// Stream block index to content index, for blocks still open.
    open: HashMap<i64, usize>,
    tool_inputs: HashMap<usize, String>,
    redacted: HashMap<i64, Vec<u8>>,
    sealed_tool_calls: Vec<usize>,
    saw_message_stop: bool,
}

impl StreamReducer {
    pub fn new(model: &BedrockModel) -> Self {
        Self {
            output: AssistantMessage {
                content: Vec::new(),
                api: model.api.clone(),
                provider: model.provider.clone(),
                model: model.id.clone(),
                response_model: None,
                response_id: None,
                provider_replay: None,
                turn_id: None,
                diagnostics: None,
                usage: Usage::default(),
                stop_reason: StopReason::Stop,
                end_turn: None,
                error_message: None,
                error_code: None,
                error_type: None,
                error_body: None,
                timestamp: now_millis(),
            },
            events: Vec::new(),
            deferred: uses_streaming_refusal_contract(model).then(Vec::new),
            open: HashMap::new(),
            tool_inputs: HashMap::new(),
            redacted: HashMap::new(),
            sealed_tool_calls: Vec::new(),
            saw_message_stop: false,
        }
    }

    pub fn drain_events(&mut self) -> Vec<AssistantMessageEvent> {
        std::mem::take(&mut self.events)
    }

    fn emit(&mut self, event: AssistantMessageEvent) {
        match &mut self.deferred {
            Some(deferred) => deferred.push(event),
            None => self.events.push(event),
        }
    }

    fn partial(&self) -> AssistantMessage {
        self.output.clone()
    }

    fn open_block(&mut self, index: i64, block: AssistantBlock) -> usize {
        self.output.content.push(block);
        let content_index = self.output.content.len() - 1;
        self.open.insert(index, content_index);
        content_index
    }

    pub fn push(&mut self, frame: &Frame) -> Result<(), StreamError> {
        let (name, payload) = match frame {
            Frame::Exception { name, payload } => {
                let message = exception_message(name, payload);
                let mut error = StreamError::new(message.clone());
                if is_context_overflow(&format!("{name} {message}")) {
                    error.code = Some("context_window_exceeded".to_string());
                }
                return Err(error);
            }
            Frame::Event { name, payload } => (name.as_str(), payload),
        };
        let index = payload["contentBlockIndex"].as_i64();
        match name {
            "messageStart" => {
                if payload["role"]
                    .as_str()
                    .is_some_and(|role| role != "assistant")
                {
                    return Err(StreamError::new(
                        "Unexpected assistant message start but got user message start instead",
                    ));
                }
                self.emit(AssistantMessageEvent::Start {
                    partial: self.partial(),
                });
            }
            "contentBlockStart" => {
                let tool_use = &payload["start"]["toolUse"];
                if let (Some(index), true) = (index, tool_use.is_object()) {
                    let content_index = self.open_block(
                        index,
                        AssistantBlock::ToolCall(ToolCall {
                            is_async: false,
                            id: tool_use["toolUseId"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                            name: tool_use["name"].as_str().unwrap_or_default().to_string(),
                            arguments: tool_use["input"].as_object().cloned().unwrap_or_default(),
                            thought_signature: None,
                            execution_mode: None,
                        }),
                    );
                    self.tool_inputs.insert(content_index, String::new());
                    self.emit(AssistantMessageEvent::ToolCallStart {
                        content_index,
                        partial: self.partial(),
                    });
                }
            }
            "contentBlockDelta" => {
                if let Some(index) = index {
                    self.delta(index, &payload["delta"])?;
                }
            }
            "contentBlockStop" => {
                if let Some(index) = index {
                    self.stop_block(index);
                }
            }
            "messageStop" => {
                self.saw_message_stop = true;
                let reason = payload["stopReason"].as_str();
                if reason == Some("refusal") {
                    let fields = &payload["additionalModelResponseFields"];
                    let details = fields
                        .get("stop_details")
                        .or_else(|| fields.get("stopDetails"));
                    let provider = self.output.provider.clone();
                    apply_refusal(&mut self.output, details, &provider);
                } else {
                    let (stop_reason, error_message) = stop_reason(reason);
                    self.output.stop_reason = stop_reason;
                    if error_message.is_some() {
                        self.output.error_message = error_message;
                    }
                }
            }
            "metadata" => self.metadata(&payload["usage"]),
            _ => {}
        }
        Ok(())
    }

    fn delta(&mut self, index: i64, delta: &Value) -> Result<(), StreamError> {
        let content_index = self.open.get(&index).copied();
        if let Some(text) = delta["text"].as_str() {
            // Converse sends no start event for text.
            let content_index = match content_index {
                Some(content_index) => content_index,
                None => {
                    let content_index = self.open_block(
                        index,
                        AssistantBlock::Text(TextContent {
                            text: String::new(),
                            text_signature: None,
                        }),
                    );
                    self.emit(AssistantMessageEvent::TextStart {
                        content_index,
                        partial: self.partial(),
                    });
                    content_index
                }
            };
            if let AssistantBlock::Text(block) = &mut self.output.content[content_index] {
                block.text.push_str(text);
                let partial = Some(self.partial());
                self.emit(AssistantMessageEvent::TextDelta {
                    content_index,
                    delta: text.to_string(),
                    partial,
                });
            }
        } else if let Some(tool_use) = delta.get("toolUse") {
            let Some(content_index) = content_index else {
                return Ok(());
            };
            if !matches!(
                self.output.content[content_index],
                AssistantBlock::ToolCall(_)
            ) {
                return Ok(());
            }
            let input = tool_use["input"].as_str().unwrap_or_default();
            self.tool_inputs
                .entry(content_index)
                .or_default()
                .push_str(input);
            let partial = Some(self.partial());
            self.emit(AssistantMessageEvent::ToolCallDelta {
                content_index,
                delta: input.to_string(),
                partial,
            });
        } else if let Some(reasoning) = delta.get("reasoningContent") {
            let content_index = match content_index {
                Some(content_index) => content_index,
                None => {
                    let content_index = self.open_block(
                        index,
                        AssistantBlock::Thinking(ThinkingContent {
                            thinking: String::new(),
                            thinking_signature: Some(String::new()),
                            redacted: None,
                        }),
                    );
                    self.emit(AssistantMessageEvent::ThinkingStart {
                        content_index,
                        partial: self.partial(),
                    });
                    content_index
                }
            };
            let AssistantBlock::Thinking(block) = &mut self.output.content[content_index] else {
                return Ok(());
            };
            let mut thinking_delta = None;
            if let Some(text) = reasoning["text"].as_str().filter(|text| !text.is_empty()) {
                block.thinking.push_str(text);
                thinking_delta = Some(text.to_string());
            }
            if let Some(signature) = reasoning["signature"].as_str() {
                block
                    .thinking_signature
                    .get_or_insert_with(String::new)
                    .push_str(signature);
            }
            if let Some(redacted) = reasoning["redactedContent"].as_str() {
                let bytes = STANDARD.decode(redacted).map_err(|_| {
                    StreamError::new("Bedrock stream error: malformed redacted reasoning")
                })?;
                self.redacted.entry(index).or_default().extend(bytes);
                block.thinking = "[Reasoning redacted]".to_string();
                block.redacted = Some(true);
            }
            if let Some(delta) = thinking_delta {
                let partial = Some(self.partial());
                self.emit(AssistantMessageEvent::ThinkingDelta {
                    content_index,
                    delta,
                    partial,
                });
            }
        }
        Ok(())
    }

    fn stop_block(&mut self, index: i64) {
        let Some(content_index) = self.open.remove(&index) else {
            return;
        };
        match &mut self.output.content[content_index] {
            AssistantBlock::Text(block) => {
                let content = block.text.clone();
                self.emit(AssistantMessageEvent::TextEnd {
                    content_index,
                    content,
                    partial: self.partial(),
                });
            }
            AssistantBlock::Thinking(block) => {
                // The opaque reasoning is encoded once, at the block's end.
                if block.redacted == Some(true)
                    && let Some(bytes) = self.redacted.remove(&index)
                {
                    block.thinking_signature = Some(STANDARD.encode(bytes));
                }
                let content = block.thinking.clone();
                self.emit(AssistantMessageEvent::ThinkingEnd {
                    content_index,
                    content,
                    partial: self.partial(),
                });
            }
            AssistantBlock::ToolCall(_) => self.sealed_tool_calls.push(content_index),
        }
    }

    fn metadata(&mut self, usage: &Value) {
        if !usage.is_object() {
            return;
        }
        let read = |key: &str| usage[key].as_u64().unwrap_or_default();
        let output = &mut self.output.usage;
        output.input = read("inputTokens");
        output.output = read("outputTokens");
        output.cache_read = read("cacheReadInputTokens");
        output.cache_write = read("cacheWriteInputTokens");
        let prompt = output.input + output.cache_read + output.cache_write;
        output.total_tokens = read("totalTokens").max(prompt + output.output);
        output.context_usage = Some(ContextUsage::Available {
            prompt_tokens: prompt,
            total_tokens: prompt + output.output,
        });
        let one_hour: u64 = usage["cacheDetails"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|detail| detail["ttl"] == "1h")
            .filter_map(|detail| detail["inputTokens"].as_u64())
            .sum();
        if one_hour > 0 {
            output.cache_write_1h = Some(one_hour);
        }
    }

    pub fn finish(&mut self) -> Result<(), StreamError> {
        if !self.saw_message_stop {
            return Err(StreamError::new("Bedrock stream ended before messageStop"));
        }
        if matches!(
            self.output.stop_reason,
            StopReason::Error | StopReason::Aborted
        ) {
            return Err(StreamError::new(
                self.output
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "An unknown error occurred".to_string()),
            ));
        }
        // Some streams omit contentBlockStop; text and thinking are closed here.
        let mut unclosed: Vec<(i64, usize)> = self
            .open
            .iter()
            .map(|(index, content)| (*index, *content))
            .collect();
        unclosed.sort_by_key(|(_, content)| *content);
        for (index, content_index) in unclosed {
            if !matches!(
                self.output.content[content_index],
                AssistantBlock::ToolCall(_)
            ) {
                self.stop_block(index);
            }
        }
        if !self.open.is_empty() {
            return Err(StreamError::new(
                "Provider completed stream with an incomplete tool call",
            ));
        }
        // Every sibling is validated before any call becomes executable.
        let mut admitted = Vec::with_capacity(self.sealed_tool_calls.len());
        for &content_index in &self.sealed_tool_calls {
            let input = self.tool_inputs.remove(&content_index).unwrap_or_default();
            let raw = if input.is_empty() {
                match &self.output.content[content_index] {
                    AssistantBlock::ToolCall(call) => Value::Object(call.arguments.clone()),
                    _ => Value::Object(Map::new()),
                }
            } else {
                Value::String(input)
            };
            admitted.push((content_index, parse_terminal_tool_arguments(&raw)?));
        }
        for (content_index, arguments) in admitted {
            if let AssistantBlock::ToolCall(call) = &mut self.output.content[content_index] {
                call.arguments = arguments;
            }
        }
        for content_index in std::mem::take(&mut self.sealed_tool_calls) {
            if let AssistantBlock::ToolCall(call) = &self.output.content[content_index] {
                let tool_call = call.clone();
                self.emit(AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    tool_call,
                    partial: self.partial(),
                });
            }
        }
        if let Some(deferred) = self.deferred.take() {
            self.events.extend(deferred);
        }
        let reason = match self.output.stop_reason {
            StopReason::Length => DoneReason::Length,
            StopReason::ToolUse => DoneReason::ToolUse,
            _ => DoneReason::Stop,
        };
        self.events.push(AssistantMessageEvent::Done {
            reason,
            message: self.partial(),
        });
        Ok(())
    }

    /// Ends a failed stream: unfinished tool calls never run, and output that waited on a
    /// refusal decision is dropped.
    pub fn fail(&mut self, error: StreamError, aborted: bool) {
        self.output.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        self.output.error_message = Some(error.message);
        self.output.error_code = error.code;
        self.output.error_body = error.body;
        self.output
            .content
            .retain(|block| !matches!(block, AssistantBlock::ToolCall(_)));
        if self.deferred.take().is_some() {
            self.output.content.clear();
        }
        self.events.push(AssistantMessageEvent::Error {
            reason: if aborted {
                ErrorReason::Aborted
            } else {
                ErrorReason::Error
            },
            error: self.partial(),
        });
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
