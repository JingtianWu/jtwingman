//! Radius's stream events as the contract's: each event names its content block, the message is
//! built up as they arrive, and anything out of order or of the wrong shape ends the stream with an
//! error.

use std::collections::BTreeMap;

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
use codex_protocol::conversation::UsageCost;
use codex_protocol::conversation::quote_unsafe_integer_literals;
use serde_json::Map;
use serde_json::Value;

use crate::RADIUS_API;
use crate::RadiusModel;

fn record<'a>(value: Option<&'a Value>, what: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| format!("Invalid Radius {what}"))
}

fn string(value: Option<&Value>) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Invalid Radius stream string".to_string())
}

fn optional_string(value: Option<&Value>) -> Result<Option<String>, String> {
    value.map(|value| string(Some(value))).transpose()
}

fn number(value: Option<&Value>) -> Result<f64, String> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| "Invalid Radius usage value".to_string())
}

fn tokens(value: Option<&Value>) -> Result<u64, String> {
    // Token counts are whole numbers; a fraction is kept as its floor.
    number(value).map(|value| value as u64)
}

fn usage(value: Option<&Value>) -> Result<Usage, String> {
    let raw = record(value, "stream event object")?;
    let cost = record(raw.get("cost"), "stream event object")?;
    Ok(Usage {
        input: tokens(raw.get("input"))?,
        output: tokens(raw.get("output"))?,
        cache_read: tokens(raw.get("cacheRead"))?,
        cache_write: tokens(raw.get("cacheWrite"))?,
        total_tokens: tokens(raw.get("totalTokens"))?,
        cost: UsageCost {
            input: number(cost.get("input"))?,
            output: number(cost.get("output"))?,
            cache_read: number(cost.get("cacheRead"))?,
            cache_write: number(cost.get("cacheWrite"))?,
            total: number(cost.get("total"))?,
            total_origin: None,
        },
        ..Usage::default()
    })
}

/// A finished call's arguments: an object, or JSON text of one.
fn terminal_arguments(value: Option<&Value>) -> Result<Map<String, Value>, String> {
    let parsed = match value {
        Some(Value::Object(arguments)) => Some(arguments.clone()),
        Some(Value::String(text)) => {
            serde_json::from_str::<Value>(&quote_unsafe_integer_literals(text))
                .ok()
                .and_then(|value| match value {
                    Value::Object(arguments) => Some(arguments),
                    _ => None,
                })
        }
        _ => None,
    };
    parsed.ok_or_else(|| "Radius tool call has malformed arguments".to_string())
}

/// Builds one reply from Radius's events.
#[derive(Debug)]
pub struct EventConverter {
    partial: AssistantMessage,
    /// The argument text of each tool call still streaming, by content index.
    tool_json: BTreeMap<usize, String>,
}

impl EventConverter {
    pub fn new(model: &RadiusModel, timestamp: i64) -> Self {
        Self {
            partial: AssistantMessage {
                content: Vec::new(),
                api: RADIUS_API.to_string(),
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
                timestamp,
            },
            tool_json: BTreeMap::new(),
        }
    }

    /// The contract event for one of Radius's.
    pub fn convert(&mut self, raw: &Value) -> Result<AssistantMessageEvent, String> {
        let event = record(Some(raw), "stream event object")?;
        let kind = string(event.get("type"))?;
        if kind == "done" || kind == "error" {
            self.partial.usage = usage(event.get("usage"))?;
            if let Some(response_id) = optional_string(event.get("responseId"))? {
                self.partial.response_id = Some(response_id);
            }
            let reason = event.get("reason").and_then(Value::as_str);
            let done = match reason {
                Some("stop") => Some((DoneReason::Stop, StopReason::Stop)),
                Some("length") => Some((DoneReason::Length, StopReason::Length)),
                Some("toolUse") => Some((DoneReason::ToolUse, StopReason::ToolUse)),
                _ => None,
            };
            if kind == "done"
                && let Some((reason, stop_reason)) = done
            {
                if !self.tool_json.is_empty() {
                    return Err("Radius stream ended with an unfinished tool call".to_string());
                }
                self.partial.stop_reason = stop_reason;
                return Ok(AssistantMessageEvent::Done {
                    reason,
                    message: self.partial.clone(),
                });
            }
            let failed = match reason {
                Some("error") => Some((ErrorReason::Error, StopReason::Error)),
                Some("aborted") => Some((ErrorReason::Aborted, StopReason::Aborted)),
                _ => None,
            };
            if kind == "error"
                && let Some((reason, stop_reason)) = failed
            {
                self.partial.stop_reason = stop_reason;
                self.partial.error_message = Some(
                    optional_string(event.get("errorMessage"))?
                        .unwrap_or_else(|| "Radius request failed".to_string()),
                );
                return Ok(AssistantMessageEvent::Error {
                    reason,
                    error: self.partial.clone(),
                });
            }
            return Err("Invalid Radius terminal reason".to_string());
        }
        if kind == "start" {
            return Ok(AssistantMessageEvent::Start {
                partial: self.partial.clone(),
            });
        }
        let content_index = event
            .get("contentIndex")
            .and_then(Value::as_u64)
            .filter(|index| *index < (1 << 53))
            .and_then(|index| usize::try_from(index).ok())
            .ok_or_else(|| "Invalid Radius content index".to_string())?;
        if matches!(
            kind.as_str(),
            "text_start" | "thinking_start" | "toolcall_start"
        ) {
            if content_index != self.partial.content.len() {
                return Err("Out-of-order Radius content block".to_string());
            }
            let block = match kind.as_str() {
                "text_start" => AssistantBlock::Text(TextContent {
                    text: String::new(),
                    text_signature: None,
                }),
                "thinking_start" => AssistantBlock::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                }),
                _ => {
                    let call = AssistantBlock::ToolCall(ToolCall {
                        is_async: false,
                        id: string(event.get("id"))?,
                        name: string(event.get("toolName"))?,
                        arguments: Map::new(),
                        thought_signature: None,
                        execution_mode: None,
                    });
                    self.tool_json.insert(content_index, String::new());
                    call
                }
            };
            self.partial.content.push(block);
            let partial = self.partial.clone();
            return Ok(match kind.as_str() {
                "text_start" => AssistantMessageEvent::TextStart {
                    content_index,
                    partial,
                },
                "thinking_start" => AssistantMessageEvent::ThinkingStart {
                    content_index,
                    partial,
                },
                _ => AssistantMessageEvent::ToolCallStart {
                    content_index,
                    partial,
                },
            });
        }
        let converted = match (kind.as_str(), self.partial.content.get_mut(content_index)) {
            ("text_delta", Some(AssistantBlock::Text(block))) => {
                let delta = string(event.get("delta"))?;
                block.text.push_str(&delta);
                Some(AssistantMessageEvent::TextDelta {
                    content_index,
                    delta,
                    partial: None,
                })
            }
            ("text_end", Some(AssistantBlock::Text(block))) => {
                block.text = string(event.get("content"))?;
                if let Some(signature) = optional_string(event.get("contentSignature"))? {
                    block.text_signature = Some(signature);
                }
                let content = block.text.clone();
                Some(AssistantMessageEvent::TextEnd {
                    content_index,
                    content,
                    partial: self.partial.clone(),
                })
            }
            ("thinking_delta", Some(AssistantBlock::Thinking(block))) => {
                let delta = string(event.get("delta"))?;
                block.thinking.push_str(&delta);
                Some(AssistantMessageEvent::ThinkingDelta {
                    content_index,
                    delta,
                    partial: None,
                })
            }
            ("thinking_end", Some(AssistantBlock::Thinking(block))) => {
                block.thinking = string(event.get("content"))?;
                if let Some(signature) = optional_string(event.get("contentSignature"))? {
                    block.thinking_signature = Some(signature);
                }
                block.redacted = match event.get("redacted") {
                    None => None,
                    Some(Value::Bool(redacted)) => Some(*redacted),
                    Some(_) => return Err("Invalid Radius redacted thinking flag".to_string()),
                };
                let content = block.thinking.clone();
                Some(AssistantMessageEvent::ThinkingEnd {
                    content_index,
                    content,
                    partial: self.partial.clone(),
                })
            }
            ("toolcall_delta", Some(AssistantBlock::ToolCall(_))) => {
                match self.tool_json.get_mut(&content_index) {
                    Some(json) => {
                        let delta = string(event.get("delta"))?;
                        json.push_str(&delta);
                        Some(AssistantMessageEvent::ToolCallDelta {
                            content_index,
                            delta,
                            partial: None,
                        })
                    }
                    None => None,
                }
            }
            ("toolcall_end", Some(AssistantBlock::ToolCall(block)))
                if self.tool_json.contains_key(&content_index) =>
            {
                let call = record(event.get("toolCall"), "stream event object")?;
                if call.get("type").and_then(Value::as_str) != Some("toolCall")
                    || call.get("id").and_then(Value::as_str) != Some(block.id.as_str())
                    || call.get("name").and_then(Value::as_str) != Some(block.name.as_str())
                {
                    return Err("Radius terminal tool call does not match its start".to_string());
                }
                block.arguments = terminal_arguments(call.get("arguments"))?;
                if let Some(signature) = optional_string(call.get("thoughtSignature"))? {
                    block.thought_signature = Some(signature);
                }
                let tool_call = block.clone();
                self.tool_json.remove(&content_index);
                Some(AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    tool_call,
                    partial: self.partial.clone(),
                })
            }
            _ => None,
        };
        converted.ok_or_else(|| "Invalid Radius stream event or content block sequence".to_string())
    }

    /// The reply so far, ended by an error.
    pub fn fail(&mut self, message: String, aborted: bool) -> AssistantMessageEvent {
        self.partial.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        self.partial.error_message = Some(message);
        AssistantMessageEvent::Error {
            reason: if aborted {
                ErrorReason::Aborted
            } else {
                ErrorReason::Error
            },
            error: self.partial.clone(),
        }
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
