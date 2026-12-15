//! Gemini's streamed chunks as contract events: text and thought parts become blocks, function
//! calls arrive whole, and a signature without text belongs to the call before it.

use std::collections::HashSet;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use serde_json::Map;
use serde_json::Value;

use crate::model::GoogleModel;
use crate::model::strip_provider_prefix;

/// A failure that ends the stream, with Google's code when it gave one.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamError {
    pub message: String,
    pub code: Option<String>,
}

impl StreamError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// The model path a resource name or id compares by, without the Vertex resource prefix.
fn model_path(id: &str) -> String {
    let id = id
        .split_once("/publishers/google/models/")
        .map(|(_, rest)| rest)
        .or_else(|| id.strip_prefix("publishers/google/models/"))
        .unwrap_or(id);
    if id.starts_with("models/") || id.starts_with("tunedModels/") {
        id.to_string()
    } else {
        format!("models/{}", strip_provider_prefix(id))
    }
}

/// Gemini's finish reasons as the managed transport reads them.
fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "STOP" => StopReason::Stop,
        "MAX_TOKENS" => StopReason::Length,
        _ => StopReason::Error,
    }
}

#[derive(Default)]
struct KnownUsage {
    prompt: u64,
    cached: u64,
    tool_use_prompt: u64,
    candidates: u64,
    thoughts: u64,
}

/// Builds one reply from Gemini's chunks.
pub struct StreamReducer {
    model_id: String,
    output: AssistantMessage,
    events: Vec<AssistantMessageEvent>,
    /// The content index of the text or thinking block still open.
    open_block: Option<usize>,
    tool_call_ids: HashSet<String>,
    usage: KnownUsage,
    saw_terminal_reason: bool,
    terminal_error: Option<StreamError>,
    tool_call_counter: u64,
    completed: bool,
}

impl StreamReducer {
    pub fn new(model: &GoogleModel) -> Self {
        Self {
            model_id: model.id.clone(),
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
            open_block: None,
            tool_call_ids: HashSet::new(),
            usage: KnownUsage::default(),
            saw_terminal_reason: false,
            terminal_error: None,
            tool_call_counter: 0,
            completed: false,
        }
    }

    /// The events ready to deliver.
    pub fn drain_events(&mut self) -> Vec<AssistantMessageEvent> {
        if !self.completed {
            // JT executes a ToolCallEnd immediately. Hold the call and subsequent blocks in
            // order until the stream succeeds and all trailing signatures have arrived.
            let ready = self
                .events
                .iter()
                .position(|event| matches!(event, AssistantMessageEvent::ToolCallStart { .. }))
                .unwrap_or(self.events.len());
            return self.events.drain(..ready).collect();
        }
        std::mem::take(&mut self.events)
            .into_iter()
            .filter_map(|mut event| {
                if matches!(
                    event,
                    AssistantMessageEvent::ToolCallStart { .. }
                        | AssistantMessageEvent::ToolCallDelta { .. }
                        | AssistantMessageEvent::ToolCallEnd { .. }
                ) && self.output.stop_reason != StopReason::ToolUse
                {
                    return None;
                }
                if let AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    tool_call,
                    partial,
                } = &mut event
                    && let AssistantBlock::ToolCall(final_call) =
                        &self.output.content[*content_index]
                {
                    *tool_call = final_call.clone();
                    *partial = self.output.clone();
                }
                Some(event)
            })
            .collect()
    }

    /// The stream's opening event.
    pub fn start(&mut self) {
        self.events.push(AssistantMessageEvent::Start {
            partial: self.output.clone(),
        });
    }

    fn end_open_block(&mut self) {
        let Some(index) = self.open_block.take() else {
            return;
        };
        let event = match &self.output.content[index] {
            AssistantBlock::Text(text) => AssistantMessageEvent::TextEnd {
                content_index: index,
                content: text.text.clone(),
                partial: self.output.clone(),
            },
            AssistantBlock::Thinking(thinking) => AssistantMessageEvent::ThinkingEnd {
                content_index: index,
                content: thinking.thinking.clone(),
                partial: self.output.clone(),
            },
            AssistantBlock::ToolCall(_) => return,
        };
        self.events.push(event);
    }

    fn update_usage(&mut self, metadata: &Map<String, Value>) {
        let read = |key: &str| metadata.get(key).and_then(Value::as_u64);
        for (key, slot) in [
            ("promptTokenCount", &mut self.usage.prompt),
            ("cachedContentTokenCount", &mut self.usage.cached),
            ("toolUsePromptTokenCount", &mut self.usage.tool_use_prompt),
            ("candidatesTokenCount", &mut self.usage.candidates),
            ("thoughtsTokenCount", &mut self.usage.thoughts),
        ] {
            if let Some(value) = read(key) {
                *slot = value;
            }
        }
        let output = self.usage.candidates + self.usage.thoughts;
        self.output.usage = Usage {
            input: self.usage.prompt.saturating_sub(self.usage.cached) + self.usage.tool_use_prompt,
            output,
            cache_read: self.usage.cached,
            total_tokens: read("totalTokenCount")
                .unwrap_or(self.usage.prompt + output + self.usage.tool_use_prompt),
            ..Usage::default()
        };
    }

    fn push_text(&mut self, thinking: bool, delta: &str, signature: Option<&str>) {
        let open_kind_matches = self.open_block.is_some_and(|index| {
            matches!(
                (&self.output.content[index], thinking),
                (AssistantBlock::Thinking(_), true) | (AssistantBlock::Text(_), false)
            )
        });
        if !open_kind_matches {
            self.end_open_block();
            self.output.content.push(if thinking {
                AssistantBlock::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                })
            } else {
                AssistantBlock::Text(TextContent {
                    text: String::new(),
                    text_signature: None,
                })
            });
            let index = self.output.content.len() - 1;
            self.open_block = Some(index);
            self.events.push(if thinking {
                AssistantMessageEvent::ThinkingStart {
                    content_index: index,
                    partial: self.output.clone(),
                }
            } else {
                AssistantMessageEvent::TextStart {
                    content_index: index,
                    partial: self.output.clone(),
                }
            });
        }
        let Some(index) = self.open_block else {
            return;
        };
        let signature = signature.filter(|signature| !signature.is_empty());
        match &mut self.output.content[index] {
            AssistantBlock::Thinking(block) => {
                block.thinking.push_str(delta);
                if let Some(signature) = signature {
                    block.thinking_signature = Some(signature.to_string());
                }
                self.events.push(AssistantMessageEvent::ThinkingDelta {
                    content_index: index,
                    delta: delta.to_string(),
                    partial: None,
                });
            }
            AssistantBlock::Text(block) => {
                block.text.push_str(delta);
                if let Some(signature) = signature {
                    block.text_signature = Some(signature.to_string());
                }
                self.events.push(AssistantMessageEvent::TextDelta {
                    content_index: index,
                    delta: delta.to_string(),
                    partial: None,
                });
            }
            AssistantBlock::ToolCall(_) => {}
        }
    }

    fn push_call(&mut self, call: &Map<String, Value>, signature: Option<&str>) {
        self.end_open_block();
        let name = call
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let provided = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && !self.tool_call_ids.contains(*id));
        let id = match provided {
            Some(id) => id.to_string(),
            None => {
                self.tool_call_counter += 1;
                format!(
                    "{}_{}_{}",
                    if name.is_empty() { "tool" } else { &name },
                    now_millis(),
                    self.tool_call_counter
                )
            }
        };
        let tool_call = ToolCall {
            is_async: false,
            id: id.clone(),
            name,
            arguments: call
                .get("args")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            thought_signature: signature
                .filter(|signature| !signature.is_empty())
                .map(str::to_string),
            execution_mode: None,
        };
        self.tool_call_ids.insert(id);
        self.output
            .content
            .push(AssistantBlock::ToolCall(tool_call.clone()));
        let index = self.output.content.len() - 1;
        self.events.push(AssistantMessageEvent::ToolCallStart {
            content_index: index,
            partial: self.output.clone(),
        });
        self.events.push(AssistantMessageEvent::ToolCallDelta {
            content_index: index,
            delta: Value::Object(tool_call.arguments.clone()).to_string(),
            partial: None,
        });
        self.events.push(AssistantMessageEvent::ToolCallEnd {
            content_index: index,
            tool_call,
            partial: self.output.clone(),
        });
    }

    /// One chunk of the stream.
    pub fn push(&mut self, chunk: &Value) -> Result<(), StreamError> {
        let Some(chunk) = chunk.as_object() else {
            return Ok(());
        };
        if self.output.response_id.is_none()
            && let Some(id) = chunk.get("responseId").and_then(Value::as_str)
            && !id.is_empty()
        {
            self.output.response_id = Some(id.to_string());
        }
        if let Some(version) = chunk
            .get("modelVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|version| !version.is_empty())
            && model_path(&self.model_id) != model_path(version)
            && self.output.response_model.is_none()
        {
            self.output.response_model = Some(version.to_string());
        }
        if let Some(metadata) = chunk.get("usageMetadata").and_then(Value::as_object) {
            self.update_usage(metadata);
        }
        let candidate = chunk
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| candidates.first())
            .and_then(Value::as_object);
        if candidate.is_none()
            && let Some(feedback) = chunk.get("promptFeedback").and_then(Value::as_object)
        {
            let reason = feedback
                .get("blockReason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("PROMPT_BLOCKED");
            let message = feedback
                .get("blockReasonMessage")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty());
            return Err(StreamError {
                message: match message {
                    Some(message) => format!("Google prompt blocked ({reason}): {message}"),
                    None => format!("Google prompt blocked ({reason})"),
                },
                code: Some(reason.to_string()),
            });
        }
        let Some(candidate) = candidate else {
            return Ok(());
        };
        if let Some(parts) = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts.iter().filter_map(Value::as_object) {
                let text = part.get("text").and_then(Value::as_str);
                let signature = part
                    .get("thoughtSignature")
                    .and_then(Value::as_str)
                    .filter(|signature| !signature.is_empty());
                let call = part.get("functionCall").and_then(Value::as_object);
                let thought = part.get("thought") == Some(&Value::Bool(true));
                if signature.is_some() && call.is_none() && text.is_none() && !thought {
                    // A bare signature belongs to the call just made.
                    if let Some(AssistantBlock::ToolCall(last)) = self.output.content.last_mut() {
                        last.thought_signature = signature.map(str::to_string);
                        continue;
                    }
                }
                if text.is_some() || (signature.is_some() && call.is_none()) {
                    self.push_text(
                        thought || text.is_none(),
                        text.unwrap_or_default(),
                        signature,
                    );
                }
                if let Some(call) = call {
                    self.push_call(call, signature);
                }
            }
        }
        if let Some(reason) = candidate
            .get("finishReason")
            .and_then(Value::as_str)
            .filter(|reason| *reason != "FINISH_REASON_UNSPECIFIED")
        {
            self.saw_terminal_reason = true;
            self.output.stop_reason = stop_reason(reason);
            if self.output.stop_reason == StopReason::Error {
                let message = candidate
                    .get("finishMessage")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|message| !message.is_empty());
                self.terminal_error = Some(StreamError {
                    message: match message {
                        Some(message) => format!("Google generation stopped ({reason}): {message}"),
                        None => format!("Google generation stopped ({reason})"),
                    },
                    code: Some(reason.to_string()),
                });
            }
            // Only a normal stop turns parsed calls into a tool-use turn.
            if self.output.stop_reason == StopReason::Stop
                && self
                    .output
                    .content
                    .iter()
                    .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
            {
                self.output.stop_reason = StopReason::ToolUse;
            }
        }
        Ok(())
    }

    /// The end of the stream: the reply, or why it failed.
    pub fn finish(&mut self) -> Result<(), StreamError> {
        self.end_open_block();
        if let Some(error) = self.terminal_error.take() {
            return Err(error);
        }
        if !self.saw_terminal_reason {
            return Err(StreamError {
                message: "Google stream ended before a terminal finish reason".to_string(),
                code: Some("STREAM_INCOMPLETE".to_string()),
            });
        }
        let reason = match self.output.stop_reason {
            StopReason::Stop => DoneReason::Stop,
            StopReason::Length => DoneReason::Length,
            StopReason::ToolUse => DoneReason::ToolUse,
            StopReason::Error | StopReason::Aborted => {
                return Err(StreamError::new("An unknown error occurred"));
            }
        };
        self.completed = true;
        self.events.push(AssistantMessageEvent::Done {
            reason,
            message: self.output.clone(),
        });
        Ok(())
    }

    /// Ends the reply with an error, keeping what arrived.
    pub fn fail(&mut self, error: StreamError, aborted: bool) {
        self.end_open_block();
        self.completed = true;
        self.output.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        self.output.error_message = Some(error.message);
        self.output.error_code = error.code;
        self.events.push(AssistantMessageEvent::Error {
            reason: if aborted {
                ErrorReason::Aborted
            } else {
                ErrorReason::Error
            },
            error: self.output.clone(),
        });
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
