//! Anthropic Messages stream events as the contract's events and final message, with refusals,
//! server-side fallback and the final parse of tool arguments.

use std::collections::HashMap;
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
use codex_protocol::conversation::quote_unsafe_integer_literals;
use codex_protocol::conversation::short_hash;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model_contract::ANTHROPIC_MESSAGES_API;
use crate::model_contract::map_anthropic_stop_reason;
use crate::model_contract::uses_claude_streaming_refusal_contract;
use crate::payload_policy::is_direct_anthropic_model;
use crate::request::AnthropicModel;
use crate::usage::PromptUsage;
use crate::usage::apply_message_delta_usage;
use crate::usage::apply_message_start_usage;

const REDACTED_THINKING_TEXT: &str = "[Reasoning redacted]";
const MALFORMED_TOOL_CALL_ERROR_MESSAGE: &str =
    "Provider completed tool call with malformed JSON arguments";
const MALFORMED_TOOL_CALL_ERROR_CODE: &str = "malformed_tool_call_arguments";

/// Why a stream failed, as the final message reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    pub message: String,
    pub code: Option<String>,
    pub body: Option<String>,
}

impl StreamError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            body: None,
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

fn nullable_string(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map_or(Value::Null, |text| json!(text))
}

fn push_diagnostic(output: &mut AssistantMessage, kind: &str, details: Value) {
    output.diagnostics.get_or_insert_with(Vec::new).push(json!({
        "type": kind,
        "timestamp": now_millis(),
        "details": details,
    }));
}

/// A refusal ends the turn as an error naming its category and explanation (shared with Claude on
/// Bedrock).
pub fn apply_refusal(output: &mut AssistantMessage, stop_details: Option<&Value>, provider: &str) {
    let category = nullable_string(stop_details.and_then(|details| details.get("category")));
    let explanation = nullable_string(stop_details.and_then(|details| details.get("explanation")));
    let category_text = category
        .as_str()
        .map(|category| format!(" (category: {category})"))
        .unwrap_or_default();
    let explanation_text = explanation
        .as_str()
        .map_or_else(|| ".".to_string(), |explanation| format!(": {explanation}"));
    output.stop_reason = StopReason::Error;
    output.error_message = Some(format!(
        "Anthropic refusal{category_text}{explanation_text}"
    ));
    push_diagnostic(
        output,
        "provider_refusal",
        json!({ "provider": provider, "category": category, "explanation": explanation }),
    );
}

fn boundary_model(value: Option<&Value>) -> Value {
    value
        .and_then(|value| value.get("model"))
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map_or(Value::Null, |model| json!(model))
}

/// Escapes raw control characters and doubles backslashes of invalid escapes inside string
/// literals, keeping every valid escape as written.
pub(crate) fn repair_json_string_literals(json: &str) -> String {
    if !json.chars().any(|ch| ch == '\\' || ch <= '\u{1f}') {
        return json.to_string();
    }
    let chars: Vec<char> = json.chars().collect();
    let mut repaired = String::with_capacity(json.len());
    let mut in_string = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if !in_string {
            repaired.push(ch);
            in_string = ch == '"';
        } else if ch == '"' {
            repaired.push(ch);
            in_string = false;
        } else if ch == '\\' {
            match chars.get(index + 1) {
                Some('u')
                    if chars.len() >= index + 6
                        && chars[index + 2..index + 6]
                            .iter()
                            .all(char::is_ascii_hexdigit) =>
                {
                    repaired.extend(&chars[index..index + 6]);
                    index += 5;
                }
                Some(next @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')) => {
                    repaired.push('\\');
                    repaired.push(*next);
                    index += 1;
                }
                _ => repaired.push_str("\\\\"),
            }
        } else if ch <= '\u{1f}' {
            let escaped = serde_json::to_string(&ch.to_string()).unwrap_or_default();
            repaired.push_str(escaped.trim_matches('"'));
        } else {
            repaired.push(ch);
        }
        index += 1;
    }
    repaired
}

fn parse_json_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(&quote_unsafe_integer_literals(text)) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Admits only complete object-shaped arguments. Fine-grained tool streaming skips the server's
/// JSON validation, so string literals are repaired before the call is rejected; truncated or
/// non-object input stays rejected so a cut-off write never runs (shared with Bedrock's Converse
/// stream).
pub fn parse_terminal_tool_arguments(value: &Value) -> Result<Map<String, Value>, StreamError> {
    let text = match value {
        Value::Object(map) => return Ok(map.clone()),
        Value::String(text) => text,
        _ => {
            return Err(malformed_tool_arguments_error(None, false));
        }
    };
    if let Some(parsed) = parse_json_object(text) {
        return Ok(parsed);
    }
    let repaired = repair_json_string_literals(text);
    if repaired != *text
        && let Some(parsed) = parse_json_object(&repaired)
    {
        return Ok(parsed);
    }
    Err(malformed_tool_arguments_error(Some(text), true))
}

/// Bounded, content-free details of rejected arguments.
fn malformed_tool_arguments_error(text: Option<&str>, repair_attempted: bool) -> StreamError {
    let body = json!({
        "code": MALFORMED_TOOL_CALL_ERROR_CODE,
        "argumentChars": text.map(|text| text.encode_utf16().count()).unwrap_or_default(),
        "argumentHash": text.map(short_hash).unwrap_or_default(),
        "repairAttempted": repair_attempted,
    });
    StreamError {
        message: MALFORMED_TOOL_CALL_ERROR_MESSAGE.to_string(),
        code: Some(MALFORMED_TOOL_CALL_ERROR_CODE.to_string()),
        body: Some(body.to_string()),
    }
}

/// Input of a tool call still streaming: its raw seed from `content_block_start` and the
/// streamed JSON so far.
#[derive(Default)]
struct ToolInput {
    seed: Value,
    partial_json: String,
}

/// Reduces one Messages API stream.
pub struct StreamReducer {
    provider: String,
    direct: bool,
    output: AssistantMessage,
    /// Classifier refusals can invalidate partial output, so on models with that contract
    /// nothing is delivered until the terminal stop reason is known.
    deferred: Option<Vec<AssistantMessageEvent>>,
    events: Vec<AssistantMessageEvent>,
    /// Stream block index to content index, for blocks still open.
    block_indexes: HashMap<i64, usize>,
    /// Signature deltas are opaque and complete only at `content_block_stop`, so partial bytes
    /// never reach replay.
    pending_signatures: HashMap<i64, String>,
    tool_inputs: HashMap<usize, ToolInput>,
    sealed_tool_calls: Vec<usize>,
    message_start_prompt: Option<PromptUsage>,
    saw_message_start: bool,
    saw_message_stop: bool,
    saw_stop_reason: bool,
}

impl StreamReducer {
    pub fn new(model: &AnthropicModel) -> Self {
        Self {
            provider: model.provider.clone(),
            direct: is_direct_anthropic_model(model),
            output: AssistantMessage {
                content: Vec::new(),
                api: ANTHROPIC_MESSAGES_API.to_string(),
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
            deferred: uses_claude_streaming_refusal_contract(model.claude()).then(Vec::new),
            events: Vec::new(),
            block_indexes: HashMap::new(),
            pending_signatures: HashMap::new(),
            tool_inputs: HashMap::new(),
            sealed_tool_calls: Vec::new(),
            message_start_prompt: None,
            saw_message_start: false,
            saw_message_stop: false,
            saw_stop_reason: false,
        }
    }

    /// The events ready to deliver.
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

    /// Applies one stream event.
    pub fn push(&mut self, event: &Value) -> Result<(), StreamError> {
        let index = event.get("index").and_then(Value::as_i64);
        match event.get("type").and_then(Value::as_str) {
            Some("error") => Err(StreamError::new(
                event
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty())
                    .unwrap_or("Anthropic Messages stream failed"),
            )),
            Some("message_start") => {
                self.saw_message_start = true;
                let message = event.get("message");
                let read = |field: &str| {
                    message
                        .and_then(|message| message.get(field))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                };
                self.output.response_id = read("id");
                self.output.response_model = read("model");
                let usage = message
                    .and_then(|message| message.get("usage"))
                    .cloned()
                    .unwrap_or_default();
                self.message_start_prompt =
                    apply_message_start_usage(&mut self.output.usage, &usage);
                // Start follows message_start so an SSE error before it arrives first.
                self.emit(AssistantMessageEvent::Start {
                    partial: self.partial(),
                });
                Ok(())
            }
            Some("message_stop") => {
                self.saw_message_stop = true;
                Ok(())
            }
            Some("content_block_start") => {
                self.content_block_start(index.unwrap_or(-1), event.get("content_block"));
                Ok(())
            }
            Some("content_block_delta") => {
                self.content_block_delta(index, event.get("delta"));
                Ok(())
            }
            Some("content_block_stop") => {
                self.content_block_stop(index);
                Ok(())
            }
            Some("message_delta") => self.message_delta(event),
            _ => Ok(()),
        }
    }

    fn content_block_start(&mut self, index: i64, block: Option<&Value>) {
        let kind = block
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str);
        if kind == Some("fallback") && self.deferred.is_some() {
            self.apply_fallback_boundary(block);
            return;
        }
        self.pending_signatures.remove(&index);
        let read = |field: &str| {
            block
                .and_then(|block| block.get(field))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        match kind {
            Some("text") => {
                let text = read("text");
                let content_index = self.push_block(
                    index,
                    AssistantBlock::Text(TextContent {
                        text: text.clone(),
                        text_signature: None,
                    }),
                );
                self.emit(AssistantMessageEvent::TextStart {
                    content_index,
                    partial: self.partial(),
                });
                if !text.is_empty() {
                    self.emit(AssistantMessageEvent::TextDelta {
                        content_index,
                        delta: text,
                        partial: Some(self.partial()),
                    });
                }
            }
            Some("thinking") => {
                let thinking = read("thinking");
                let content_index = self.push_block(
                    index,
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: thinking.clone(),
                        thinking_signature: Some(read("signature")),
                        redacted: None,
                    }),
                );
                self.emit(AssistantMessageEvent::ThinkingStart {
                    content_index,
                    partial: self.partial(),
                });
                if !thinking.is_empty() {
                    self.emit(AssistantMessageEvent::ThinkingDelta {
                        content_index,
                        delta: thinking,
                        partial: Some(self.partial()),
                    });
                }
            }
            Some("redacted_thinking") => {
                let content_index = self.push_block(
                    index,
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: REDACTED_THINKING_TEXT.to_string(),
                        thinking_signature: Some(read("data")),
                        redacted: Some(true),
                    }),
                );
                self.emit(AssistantMessageEvent::ThinkingStart {
                    content_index,
                    partial: self.partial(),
                });
            }
            Some("tool_use") => {
                let input = block.and_then(|block| block.get("input"));
                let content_index = self.push_block(
                    index,
                    AssistantBlock::ToolCall(ToolCall {
                        is_async: false,
                        id: read("id"),
                        name: read("name"),
                        arguments: input
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default(),
                        thought_signature: None,
                        execution_mode: None,
                    }),
                );
                self.tool_inputs.insert(
                    content_index,
                    ToolInput {
                        seed: input
                            .filter(|input| !input.is_null())
                            .cloned()
                            .unwrap_or_else(|| json!({})),
                        partial_json: String::new(),
                    },
                );
                self.emit(AssistantMessageEvent::ToolCallStart {
                    content_index,
                    partial: self.partial(),
                });
            }
            _ => {}
        }
    }

    fn push_block(&mut self, index: i64, block: AssistantBlock) -> usize {
        self.output.content.push(block);
        let content_index = self.output.content.len() - 1;
        self.block_indexes.insert(index, content_index);
        content_index
    }

    /// A server-side fallback drops the thinking and tool calls before it, which must never
    /// replay or run, and rebuilds the deferred timeline from the text the serving model
    /// continued.
    fn apply_fallback_boundary(&mut self, block: Option<&Value>) {
        if let Some(deferred) = &mut self.deferred {
            deferred.clear();
        }
        self.sealed_tool_calls.clear();
        self.block_indexes.clear();
        self.pending_signatures.clear();
        self.tool_inputs.clear();
        self.output.content.retain_mut(|block| match block {
            AssistantBlock::Text(text) => {
                text.text_signature = None;
                true
            }
            _ => false,
        });
        let from_model = boundary_model(block.and_then(|block| block.get("from")));
        let to_model = boundary_model(block.and_then(|block| block.get("to")));
        if let Some(to_model) = to_model.as_str() {
            self.output.response_model = Some(to_model.to_string());
        }
        let provider = self.provider.clone();
        push_diagnostic(
            &mut self.output,
            "provider_fallback",
            json!({ "provider": provider, "fromModel": from_model, "toModel": to_model }),
        );
        self.emit(AssistantMessageEvent::Start {
            partial: self.partial(),
        });
        // Only text survives the boundary.
        for content_index in 0..self.output.content.len() {
            let AssistantBlock::Text(text) = &self.output.content[content_index] else {
                continue;
            };
            let text = text.text.clone();
            self.emit(AssistantMessageEvent::TextStart {
                content_index,
                partial: self.partial(),
            });
            if !text.is_empty() {
                self.emit(AssistantMessageEvent::TextDelta {
                    content_index,
                    delta: text.clone(),
                    partial: Some(self.partial()),
                });
            }
            self.emit(AssistantMessageEvent::TextEnd {
                content_index,
                content: text,
                partial: self.partial(),
            });
        }
    }

    fn content_block_delta(&mut self, index: Option<i64>, delta: Option<&Value>) {
        let Some(index) = index else {
            return;
        };
        let Some(&content_index) = self.block_indexes.get(&index) else {
            return;
        };
        let kind = delta
            .and_then(|delta| delta.get("type"))
            .and_then(Value::as_str);
        let read = |field: &str| {
            delta
                .and_then(|delta| delta.get(field))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        match (&mut self.output.content[content_index], kind) {
            (AssistantBlock::Text(block), Some("text_delta")) => {
                let Some(text) = read("text") else {
                    return;
                };
                block.text.push_str(&text);
                self.emit(AssistantMessageEvent::TextDelta {
                    content_index,
                    delta: text,
                    partial: None,
                });
            }
            (AssistantBlock::Thinking(block), Some("thinking_delta")) => {
                let Some(thinking) = read("thinking") else {
                    return;
                };
                block.thinking.push_str(&thinking);
                self.emit(AssistantMessageEvent::ThinkingDelta {
                    content_index,
                    delta: thinking,
                    partial: None,
                });
            }
            (AssistantBlock::ToolCall(_), Some("input_json_delta")) => {
                let Some(partial_json) = read("partial_json") else {
                    return;
                };
                // Arguments are read once the block is complete; streamed input is not
                // previewed.
                if let Some(input) = self.tool_inputs.get_mut(&content_index) {
                    input.partial_json.push_str(&partial_json);
                }
                self.emit(AssistantMessageEvent::ToolCallDelta {
                    content_index,
                    delta: partial_json,
                    partial: None,
                });
            }
            (AssistantBlock::Thinking(block), Some("signature_delta")) => {
                let Some(signature) = read("signature") else {
                    return;
                };
                match self.pending_signatures.get_mut(&index) {
                    Some(pending) => pending.push_str(&signature),
                    None => {
                        // The streamed signature replaces any seed from content_block_start.
                        block.thinking_signature = Some(String::new());
                        self.pending_signatures.insert(index, signature);
                    }
                }
            }
            _ => {}
        }
    }

    fn content_block_stop(&mut self, index: Option<i64>) {
        let Some(index) = index else {
            return;
        };
        let pending_signature = self.pending_signatures.remove(&index);
        let Some(content_index) = self.block_indexes.remove(&index) else {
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
                if let Some(signature) = pending_signature {
                    block.thinking_signature = Some(signature);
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

    fn message_delta(&mut self, event: &Value) -> Result<(), StreamError> {
        let delta = event.get("delta");
        if let Some(stop_reason) = delta
            .and_then(|delta| delta.get("stop_reason"))
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
        {
            self.saw_stop_reason = true;
            if stop_reason == "refusal" {
                let provider = self.provider.clone();
                apply_refusal(
                    &mut self.output,
                    delta.and_then(|delta| delta.get("stop_details")),
                    &provider,
                );
            } else {
                self.output.stop_reason =
                    map_anthropic_stop_reason(Some(stop_reason)).map_err(StreamError::new)?;
            }
        }
        apply_message_delta_usage(
            &mut self.output.usage,
            event.get("usage"),
            self.message_start_prompt,
        );
        Ok(())
    }

    /// Ends a stream whose events all arrived: checks it completed, admits the tool calls and
    /// delivers the final message.
    pub fn finish(&mut self) -> Result<(), StreamError> {
        // Anthropic ends every SSE response with message_stop; compatible proxies are held to
        // it only for models whose output waits on refusals.
        if (self.direct || self.deferred.is_some()) && !self.saw_message_stop {
            return Err(StreamError::new(
                "Anthropic stream ended before message_stop",
            ));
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
        if self.block_indexes.values().any(|&content_index| {
            matches!(
                self.output.content[content_index],
                AssistantBlock::ToolCall(_)
            )
        }) {
            return Err(StreamError::new(
                "Provider completed stream with an incomplete tool call",
            ));
        }
        if (self.saw_message_start || !self.output.content.is_empty())
            && !self.saw_message_stop
            && !self.saw_stop_reason
        {
            return Err(StreamError::new(
                "Anthropic stream ended before a terminal event",
            ));
        }
        // Every sibling is validated before any call becomes executable.
        let mut admitted = Vec::with_capacity(self.sealed_tool_calls.len());
        for &content_index in &self.sealed_tool_calls {
            let input = self.tool_inputs.remove(&content_index).unwrap_or_default();
            let raw = if input.partial_json.is_empty() {
                input.seed
            } else {
                Value::String(input.partial_json)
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

/// Reduces a complete list of stream events, for tests and replayed streams.
pub fn reduce_stream(
    model: &AnthropicModel,
    events: impl IntoIterator<Item = Value>,
) -> Vec<AssistantMessageEvent> {
    let mut reducer = StreamReducer::new(model);
    let result = events
        .into_iter()
        .try_for_each(|event| reducer.push(&event))
        .and_then(|()| reducer.finish());
    if let Err(error) = result {
        reducer.fail(error, false);
    }
    reducer.drain_events()
}

#[cfg(test)]
#[path = "stream_reducer_tests.rs"]
mod tests;
