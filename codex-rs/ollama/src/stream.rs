//! Ollama's streamed chat records as contract events, with usage estimates and a check for garbled
//! text. Tool calls become executable only at the terminal record, since Ollama can report a length
//! stop after them.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_chat_completions::estimate_string_chars;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::CacheTelemetry;
use codex_protocol::conversation::ContextUsage;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::quote_unsafe_integer_literals;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;

use crate::model::OLLAMA_API;
use crate::model::OllamaModel;
use crate::model::is_cloud_kimi_model_ref;
use crate::request::OllamaRequest;
use crate::request::tool_call_name;

pub const MALFORMED_FRAGMENT_ERROR_MESSAGE: &str =
    "JT transport error: malformed_streaming_fragment";
pub const INCOMPLETE_STREAM_ERROR_MESSAGE: &str =
    "Ollama API stream ended without a final response";
const MALFORMED_TOOL_CALL_MESSAGE: &str =
    "Provider completed tool call with malformed JSON arguments";
const CHARS_PER_TOKEN: usize = 4;
const INLINE_REASONING_MIN_PREFIX_CHARS: usize = 80;
const INLINE_REASONING_MAX_PENDING_CHARS: usize = 512;
const GARBLED_MIN_CHARS: usize = 80;
const GARBLED_SYMBOLS: &str = "$#%&=\"'_~`^|\\/*+-[]{}()<>:;,.!?";

/// Whether Ollama rejected a prompt that exceeds its context window.
pub fn is_context_overflow(message: &str) -> bool {
    static OVERFLOW: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?i)\bollama\b.*(?:context length|too many tokens|context window)|\btruncating input\b.*\btoo long\b").ok()
    });
    OVERFLOW
        .as_ref()
        .is_some_and(|overflow| overflow.is_match(message))
}

/// Why a stream failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    pub message: String,
}

impl StreamError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

fn estimate_tokens(chars: usize) -> u64 {
    if chars == 0 {
        return 0;
    }
    u64::try_from(((chars as f64) / CHARS_PER_TOKEN as f64).round().max(1.0) as usize)
        .unwrap_or(u64::MAX)
}

fn json_chars(value: Option<&Value>) -> usize {
    value.map_or(0, |value| estimate_string_chars(&value.to_string()))
}

/// Kimi on Ollama's service can open its answer with reasoning, ended by a variation selector.
#[derive(Debug, Default)]
struct KimiInlineReasoning {
    bypass: bool,
}

enum Visible {
    Text(String),
    Pending,
}

fn inline_reasoning_split(text: &str, final_text: bool) -> (Visible, bool) {
    static BOUNDARY: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(^|\s)\x{FE0F}\s*").ok());
    let length = text.encode_utf16().count();
    let Some(found) = BOUNDARY
        .as_ref()
        .and_then(|boundary| boundary.captures(text))
    else {
        if !final_text && length <= INLINE_REASONING_MAX_PENDING_CHARS {
            return (Visible::Pending, false);
        }
        return (
            Visible::Text(text.to_string()),
            !final_text && length > INLINE_REASONING_MAX_PENDING_CHARS,
        );
    };
    let (Some(whole), Some(lead)) = (found.get(0), found.get(1)) else {
        return (Visible::Text(text.to_string()), false);
    };
    let prefix = text[..lead.end()].trim();
    let answer = text[whole.end()..].trim();
    if prefix.encode_utf16().count() >= INLINE_REASONING_MIN_PREFIX_CHARS {
        return (Visible::Text(answer.to_string()), false);
    }
    if final_text {
        (Visible::Text(text.to_string()), false)
    } else {
        (Visible::Pending, false)
    }
}

impl KimiInlineReasoning {
    fn resolve(&mut self, text: &str, final_text: bool) -> Visible {
        if self.bypass {
            return Visible::Text(text.to_string());
        }
        let (visible, bypass) = inline_reasoning_split(text, final_text);
        self.bypass |= bypass;
        visible
    }
}

/// Visible text a known model garbled into symbols.
fn is_garbled(text: &str, model_id: &str) -> bool {
    static MODEL: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:glm|kimi)\b").ok());
    static RUN: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"[$#%&="'_~`^|\\/*+\-\[\]{}()<>:;,.!?]{12,}"#).ok());
    if !MODEL.as_ref().is_some_and(|model| model.is_match(model_id)) {
        return false;
    }
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    let length = compact.encode_utf16().count();
    if length < GARBLED_MIN_CHARS {
        return false;
    }
    let letters = compact.chars().filter(|ch| ch.is_alphanumeric()).count();
    let symbols = compact
        .chars()
        .filter(|ch| GARBLED_SYMBOLS.contains(*ch))
        .count();
    let mut counts = std::collections::HashMap::new();
    for ch in compact.chars() {
        *counts.entry(ch).or_insert(0usize) += 1;
    }
    let dominant = counts.values().copied().max().unwrap_or(0);
    let length = length as f64;
    (letters as f64) / length < 0.08
        && (symbols as f64) / length > 0.6
        && ((dominant as f64) / length > 0.22
            || RUN.as_ref().is_some_and(|run| run.is_match(&compact)))
}

/// Reads one NDJSON record.
pub fn parse_record(line: &str) -> Result<Map<String, Value>, StreamError> {
    let Ok(Value::Object(record)) =
        serde_json::from_str::<Value>(&quote_unsafe_integer_literals(line))
    else {
        return Err(StreamError::new(MALFORMED_FRAGMENT_ERROR_MESSAGE));
    };
    if let Some(error) = record.get("error").and_then(Value::as_str) {
        let message = match record
            .get("status")
            .and_then(Value::as_f64)
            .filter(|status| status.is_finite())
        {
            Some(status) => format!("{status}: {error}"),
            None => error.to_string(),
        };
        return Err(StreamError::new(message));
    }
    if !record.get("message").is_some_and(Value::is_object)
        || !record.get("done").is_some_and(Value::is_boolean)
    {
        return Err(StreamError::new(MALFORMED_FRAGMENT_ERROR_MESSAGE));
    }
    Ok(record)
}

fn message_str<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record
        .get("message")
        .and_then(|message| message.get(key))
        .and_then(Value::as_str)
}

/// The response's tool calls, with ids.
fn raw_tool_calls(record: &Map<String, Value>) -> Vec<Map<String, Value>> {
    record
        .get("message")
        .and_then(|message| message.get("tool_calls"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect()
}

/// Turns one response's records into contract events.
pub struct StreamReducer {
    model: OllamaModel,
    tool_names: HashSet<String>,
    /// Characters the request sent, for a prompt estimate when the server reports none.
    prompt_chars: usize,
    emit_thinking: bool,
    kimi: Option<KimiInlineReasoning>,
    raw_content: String,
    visible: String,
    thinking: String,
    suppressed_thinking: String,
    tool_calls: Vec<Map<String, Value>>,
    streamed_calls: Vec<ToolCall>,
    final_record: Option<Map<String, Value>>,
    pending_final_visible: Option<String>,
    started: bool,
    thinking_started: bool,
    thinking_ended: bool,
    text_started: bool,
    text_closed: bool,
    events: Vec<AssistantMessageEvent>,
}

impl StreamReducer {
    pub fn new(model: &OllamaModel, request: &OllamaRequest) -> Self {
        let mut prompt_chars = 0;
        for message in request
            .payload
            .get("messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            prompt_chars += message
                .get("content")
                .and_then(Value::as_str)
                .map_or(0, estimate_string_chars);
            prompt_chars += message
                .get("thinking")
                .and_then(Value::as_str)
                .map_or(0, estimate_string_chars);
            prompt_chars += json_chars(message.get("images"));
            prompt_chars += json_chars(message.get("tool_calls"));
            prompt_chars += message
                .get("tool_name")
                .and_then(Value::as_str)
                .map_or(0, estimate_string_chars);
        }
        prompt_chars += request.payload.get("tools").map_or_else(
            || estimate_string_chars("[]"),
            |tools| json_chars(Some(tools)),
        );
        Self {
            model: model.clone(),
            tool_names: request.tool_names.clone(),
            prompt_chars,
            emit_thinking: model.reasoning.unwrap_or(true),
            kimi: is_cloud_kimi_model_ref(&model.id).then(KimiInlineReasoning::default),
            raw_content: String::new(),
            visible: String::new(),
            thinking: String::new(),
            suppressed_thinking: String::new(),
            tool_calls: Vec::new(),
            streamed_calls: Vec::new(),
            final_record: None,
            pending_final_visible: None,
            started: false,
            thinking_started: false,
            thinking_ended: false,
            text_started: false,
            text_closed: false,
            events: Vec::new(),
        }
    }

    pub fn drain_events(&mut self) -> Vec<AssistantMessageEvent> {
        std::mem::take(&mut self.events)
    }

    fn message(
        &self,
        content: Vec<AssistantBlock>,
        stop_reason: StopReason,
        usage: Usage,
    ) -> AssistantMessage {
        AssistantMessage {
            content,
            api: OLLAMA_API.to_string(),
            provider: self.model.provider.clone(),
            model: self.model.id.clone(),
            response_model: None,
            response_id: None,
            provider_replay: None,
            turn_id: None,
            diagnostics: None,
            usage,
            stop_reason,
            end_turn: None,
            error_message: None,
            error_code: None,
            error_type: None,
            error_body: None,
            timestamp: now_millis(),
        }
    }

    fn current_content(&self) -> Vec<AssistantBlock> {
        let mut content = Vec::new();
        if !self.thinking.is_empty() {
            content.push(AssistantBlock::Thinking(ThinkingContent {
                thinking: self.thinking.clone(),
                thinking_signature: None,
                redacted: None,
            }));
        }
        if !self.visible.is_empty() {
            content.push(AssistantBlock::Text(TextContent {
                text: self.visible.clone(),
                text_signature: None,
            }));
        }
        content.extend(
            self.streamed_calls
                .iter()
                .cloned()
                .map(AssistantBlock::ToolCall),
        );
        content
    }

    fn partial(&self) -> AssistantMessage {
        self.message(self.current_content(), StopReason::Stop, Usage::default())
    }

    fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            let partial = self.message(Vec::new(), StopReason::Stop, Usage::default());
            self.events.push(AssistantMessageEvent::Start { partial });
        }
    }

    fn text_index(&self) -> usize {
        usize::from(self.thinking_started)
    }

    fn close_thinking(&mut self) {
        if self.thinking_started && !self.thinking_ended {
            self.thinking_ended = true;
            let partial = self.partial();
            self.events.push(AssistantMessageEvent::ThinkingEnd {
                content_index: 0,
                content: self.thinking.clone(),
                partial,
            });
        }
    }

    fn close_text(&mut self) {
        if self.text_started && !self.text_closed {
            self.text_closed = true;
            let partial = self.partial();
            self.events.push(AssistantMessageEvent::TextEnd {
                content_index: self.text_index(),
                content: self.visible.clone(),
                partial,
            });
        }
    }

    fn flush_visible(&mut self, next: Option<String>) {
        let Some(next) = next.filter(|next| !next.is_empty()) else {
            return;
        };
        // A sanitizer may rewrite earlier text; then the latest text is sent again whole.
        let delta = if self.visible.is_empty() {
            next.clone()
        } else if let Some(rest) = next.strip_prefix(self.visible.as_str()) {
            rest.to_string()
        } else {
            next.clone()
        };
        if delta.is_empty() {
            return;
        }
        if self.thinking_started && !self.thinking_ended {
            self.close_thinking();
        }
        self.ensure_started();
        if !self.text_started {
            self.text_started = true;
            let partial = self.partial();
            self.events.push(AssistantMessageEvent::TextStart {
                content_index: self.text_index(),
                partial,
            });
        }
        self.visible = next;
        self.events.push(AssistantMessageEvent::TextDelta {
            content_index: self.text_index(),
            delta,
            partial: None,
        });
    }

    fn resolve_visible(&mut self, final_text: bool) -> Option<String> {
        match &mut self.kimi {
            None => Some(self.raw_content.clone()),
            Some(kimi) => match kimi.resolve(&self.raw_content, final_text) {
                Visible::Text(text) => Some(text),
                Visible::Pending => None,
            },
        }
    }

    /// Reduces one record.
    pub fn push(&mut self, record: Map<String, Value>) -> Result<(), StreamError> {
        if self.final_record.is_some() {
            return Err(StreamError::new(MALFORMED_FRAGMENT_ERROR_MESSAGE));
        }
        let thinking_delta = message_str(&record, "thinking")
            .or_else(|| message_str(&record, "reasoning"))
            .filter(|delta| !delta.is_empty())
            .map(str::to_string);
        if let Some(delta) = &thinking_delta {
            if self.emit_thinking {
                self.ensure_started();
                if !self.thinking_started {
                    self.thinking_started = true;
                    let partial = self.partial();
                    self.events.push(AssistantMessageEvent::ThinkingStart {
                        content_index: 0,
                        partial,
                    });
                }
                self.thinking.push_str(delta);
                let partial = Some(self.partial());
                self.events.push(AssistantMessageEvent::ThinkingDelta {
                    content_index: 0,
                    delta: delta.clone(),
                    partial,
                });
            } else {
                self.suppressed_thinking.push_str(delta);
            }
        }
        if let Some(content) = message_str(&record, "content").filter(|content| !content.is_empty())
        {
            self.raw_content.push_str(content);
            let visible = self.resolve_visible(false);
            self.flush_visible(visible);
        }
        let calls = raw_tool_calls(&record);
        if !calls.is_empty() {
            // Held text settles before calls, so later indices cannot overwrite it.
            let visible = self.resolve_visible(true);
            self.flush_visible(visible);
            self.close_thinking();
            self.close_text();
            for mut call in calls {
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map_or_else(
                        || format!("ollama_call_{}", uuid::Uuid::new_v4()),
                        str::to_string,
                    );
                call.insert("id".to_string(), Value::String(id));
                self.tool_calls.push(call);
            }
        }
        if record.get("done") == Some(&Value::Bool(true)) {
            self.pending_final_visible = self.resolve_visible(true);
            self.final_record = Some(record);
        }
        Ok(())
    }

    fn usage(&self, record: &Map<String, Value>, output_chars: usize) -> Usage {
        let count = |key: &str| record.get(key).and_then(Value::as_u64);
        let reported_prompt = count("prompt_eval_count");
        let reported_output = count("eval_count");
        let prompt = reported_prompt.unwrap_or_else(|| estimate_tokens(self.prompt_chars));
        let output = reported_output.unwrap_or_else(|| estimate_tokens(output_chars));
        // Ollama counts cached tokens inside the prompt; JT records input as uncached.
        let cache_read = count("prompt_eval_cached_count").map(|cached| cached.min(prompt));
        Usage {
            input: prompt - cache_read.unwrap_or(0),
            output,
            cache_read: cache_read.unwrap_or(0),
            cache_write: 0,
            cache_telemetry: Some(if cache_read.is_some() {
                CacheTelemetry::Available
            } else {
                CacheTelemetry::Unavailable
            }),
            cache_write_1h: None,
            context_usage: (reported_prompt.is_some() && reported_output.is_some()).then_some(
                ContextUsage::Available {
                    prompt_tokens: prompt,
                    total_tokens: prompt + output,
                },
            ),
            total_tokens: prompt + output,
            ..Usage::default()
        }
    }

    /// Ends a stream that closed.
    pub fn finish(&mut self) -> Result<(), StreamError> {
        let Some(record) = self.final_record.take() else {
            return Err(StreamError::new(INCOMPLETE_STREAM_ERROR_MESSAGE));
        };
        let model_id = self.model.id.clone();
        let garbled = || {
            StreamError::new(format!(
                "Ollama returned non-linguistic garbled visible text for {model_id}; retry or switch models"
            ))
        };
        if self
            .pending_final_visible
            .as_deref()
            .is_some_and(|text| is_garbled(text, &self.model.id))
        {
            return Err(garbled());
        }
        let pending = self.pending_final_visible.take();
        self.flush_visible(pending);
        if is_garbled(&self.visible, &self.model.id) {
            return Err(garbled());
        }
        // A length stop never keeps an executable-looking call.
        let length_stop = record.get("done_reason").and_then(Value::as_str) == Some("length");
        let calls = if length_stop {
            Vec::new()
        } else {
            self.tool_calls.clone()
        };
        let stop_reason = if length_stop {
            StopReason::Length
        } else if !calls.is_empty() {
            StopReason::ToolUse
        } else {
            StopReason::Stop
        };
        let mut content = Vec::new();
        if self.model.reasoning != Some(false) && !self.thinking.is_empty() {
            content.push(AssistantBlock::Thinking(ThinkingContent {
                thinking: self.thinking.clone(),
                thinking_signature: None,
                redacted: None,
            }));
        }
        if !self.visible.is_empty() {
            content.push(AssistantBlock::Text(TextContent {
                text: self.visible.clone(),
                text_signature: None,
            }));
        }
        let mut finished_calls = Vec::new();
        for call in &calls {
            let function = call.get("function");
            let name = function
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = match function.and_then(|function| function.get("arguments")) {
                Some(Value::Object(arguments)) => arguments.clone(),
                Some(Value::String(text)) => {
                    match serde_json::from_str::<Value>(&quote_unsafe_integer_literals(text)) {
                        Ok(Value::Object(arguments)) => arguments,
                        _ => return Err(StreamError::new(MALFORMED_TOOL_CALL_MESSAGE)),
                    }
                }
                _ => return Err(StreamError::new(MALFORMED_TOOL_CALL_MESSAGE)),
            };
            let call = ToolCall {
                is_async: false,
                id: call
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: tool_call_name(name, &self.tool_names),
                arguments,
                thought_signature: None,
                execution_mode: None,
            };
            content.push(AssistantBlock::ToolCall(call.clone()));
            finished_calls.push(call);
        }
        // An estimate over the terminal message: its text, its thinking (the streamed thinking,
        // else the record's own), its reasoning field and its calls.
        let final_thinking = if self.thinking.is_empty() {
            message_str(&record, "thinking").unwrap_or_default()
        } else {
            self.thinking.as_str()
        };
        let output_chars = estimate_string_chars(&self.suppressed_thinking)
            + estimate_string_chars(&self.visible)
            + estimate_string_chars(final_thinking)
            + message_str(&record, "reasoning").map_or(0, estimate_string_chars)
            + if calls.is_empty() {
                0
            } else {
                json_chars(Some(&Value::Array(
                    calls.iter().cloned().map(Value::Object).collect(),
                )))
            };
        let usage = self.usage(&record, output_chars);
        self.close_thinking();
        self.close_text();
        if stop_reason == StopReason::ToolUse {
            for call in finished_calls {
                self.ensure_started();
                self.streamed_calls.push(ToolCall {
                    arguments: Map::new(),
                    ..call.clone()
                });
                let content_index = self.current_content().len() - 1;
                let partial = self.partial();
                self.events.push(AssistantMessageEvent::ToolCallStart {
                    content_index,
                    partial,
                });
                if let Some(last) = self.streamed_calls.last_mut() {
                    *last = call.clone();
                }
                let partial = Some(self.partial());
                self.events.push(AssistantMessageEvent::ToolCallDelta {
                    content_index,
                    delta: Value::Object(call.arguments.clone()).to_string(),
                    partial,
                });
                let partial = self.partial();
                self.events.push(AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    tool_call: call,
                    partial,
                });
            }
        }
        let reason = match stop_reason {
            StopReason::Length => DoneReason::Length,
            StopReason::ToolUse => DoneReason::ToolUse,
            _ => DoneReason::Stop,
        };
        let message = self.message(content, stop_reason, usage);
        self.events
            .push(AssistantMessageEvent::Done { reason, message });
        Ok(())
    }

    /// Ends a failed stream with no content.
    pub fn fail(&mut self, error: StreamError, aborted: bool) {
        let mut message = self.message(
            Vec::new(),
            if aborted {
                StopReason::Aborted
            } else {
                StopReason::Error
            },
            Usage::default(),
        );
        if !aborted && is_context_overflow(&error.message) {
            message.error_code = Some("context_window_exceeded".to_string());
        }
        message.error_message = Some(error.message);
        self.events.push(AssistantMessageEvent::Error {
            reason: if aborted {
                ErrorReason::Aborted
            } else {
                ErrorReason::Error
            },
            error: message,
        });
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
