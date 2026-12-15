//! Qwen-Omni-Realtime's server events as JT's voice events: a reply is matched to the request that
//! asked for it, a reply's tool calls are released when it completes, and the recognizer's running
//! transcript becomes the text it has confirmed.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;

use codex_voice::AudioChunk;
use codex_voice::AudioPosition;
use codex_voice::ItemId;
use codex_voice::ItemKind;
use codex_voice::PreviousItem;
use codex_voice::REMAIN_SILENT_TOOL_NAME;
use codex_voice::ReplyId;
use codex_voice::ReplyStatus;
use codex_voice::RequestId;
use codex_voice::SpeechId;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use serde_json::Value;
use tracing::debug;

/// Qwen's output audio: 24 kHz mono PCM16.
pub(super) const QWEN_OUTPUT_SAMPLE_RATE: u32 = 24_000;

/// The longest a Qwen realtime session lasts: the provider closes it then.
const QWEN_SESSION_LIMIT: std::time::Duration = std::time::Duration::from_secs(120 * 60);

/// A tool call of the reply in progress, held until the reply completes.
struct HeldCall {
    call_id: String,
    item: String,
    name: String,
    arguments: String,
    inconsistent: bool,
}

impl HeldCall {
    /// Whether this is the same call as one of `name` with `arguments`, which a hand-over never
    /// reads.
    fn is(&self, name: &str, arguments: &str) -> bool {
        self.name == name && (codex_voice::hands_over(name) || self.arguments == arguments)
    }
}

/// The translation's state, kept by the session's reader.
#[derive(Default)]
pub(super) struct QwenEvents {
    /// The session speaks text instead of audio, so text deltas are the reply's words.
    text_output: bool,
    /// Requests JT sent and no reply has answered yet, in order.
    pub(super) pending_requests: VecDeque<(String, RequestId)>,
    /// The reply in progress and its tool calls.
    pub(super) active_reply: Option<String>,
    held_calls: Vec<HeldCall>,
    /// The text the recognizer has confirmed so far, per spoken item.
    confirmed: HashMap<String, String>,
    /// When the provider ends the session: its longest session after the connection began.
    ends_at: Option<std::time::SystemTime>,
    /// The provider has ended the session for idleness, so its close says nothing new.
    idle_ended: bool,
}

impl QwenEvents {
    pub(super) fn new(text_output: bool) -> Self {
        Self {
            text_output,
            ends_at: Some(std::time::SystemTime::now() + QWEN_SESSION_LIMIT),
            ..Self::default()
        }
    }

    /// The events one server message makes, in order.
    pub(super) fn translate(&mut self, message: &Value) -> Vec<VoiceEvent> {
        let kind = message["type"].as_str().unwrap_or_default();
        let item_id = || message["item_id"].as_str().map(str::to_string);
        let text = |field: &str| message[field].as_str().map(str::to_string);
        let event = match kind {
            "session.updated" => Some(VoiceEvent::SessionUpdated {
                instructions: text_at(&message["session"], "instructions"),
                expires_at: super::protocol_common::session_expires_at(message).or(self.ends_at),
            }),
            "input_audio_buffer.speech_started" => Some(VoiceEvent::SpeechStarted {
                speech: item_id().map(SpeechId),
                audio_start_ms: message["audio_start_ms"].as_u64(),
            }),
            "input_audio_buffer.speech_stopped" => Some(VoiceEvent::SpeechStopped {
                speech: item_id().map(SpeechId),
                audio_end_ms: message["audio_end_ms"].as_u64(),
            }),
            "input_audio_buffer.committed" => item_id().map(|id| VoiceEvent::SpeechCommitted {
                speech: SpeechId(id),
                previous: previous_item(message),
            }),
            "input_audio_buffer.cleared" => Some(VoiceEvent::InputCleared),
            // The running transcript is the confirmed `text` and a draft `stash`; JT takes
            // what the recognizer has confirmed since the last delta.
            "conversation.item.input_audio_transcription.delta" => {
                let id = item_id();
                let now = text("text").unwrap_or_default();
                let before = self
                    .confirmed
                    .entry(id.clone().unwrap_or_default())
                    .or_default();
                let delta = now
                    .strip_prefix(before.as_str())
                    .filter(|delta| !delta.is_empty())
                    .map(str::to_string);
                *before = now;
                delta.map(|delta| VoiceEvent::InputTranscriptDelta {
                    speech: id.map(SpeechId),
                    delta,
                })
            }
            "conversation.item.input_audio_transcription.completed" => {
                let id = item_id();
                if let Some(id) = &id {
                    self.confirmed.remove(id);
                }
                text("transcript").map(|text| VoiceEvent::InputTranscriptDone {
                    speech: id.map(SpeechId),
                    text,
                    usage: None,
                })
            }
            "conversation.item.input_audio_transcription.failed" => item_id().map(|id| {
                self.confirmed.remove(&id);
                VoiceEvent::InputTranscriptFailed {
                    speech: SpeechId(id),
                }
            }),
            "conversation.item.created" => {
                let item = &message["item"];
                item["id"].as_str().map(|id| VoiceEvent::ItemAdded {
                    item: ItemId(id.to_string()),
                    previous: previous_item(message),
                    kind: item_kind(item),
                })
            }
            "response.created" => {
                let reply = response_id(message);
                self.active_reply = reply.clone();
                self.held_calls.clear();
                reply.map(|reply| VoiceEvent::ReplyStarted {
                    reply: ReplyId(reply),
                    request: self
                        .pending_requests
                        .pop_front()
                        .map(|(_, request)| request),
                })
            }
            "response.content_part.added" if message["part"]["type"] == "audio" => {
                audio_position(message).map(VoiceEvent::AudioStarted)
            }
            "response.audio.delta" => text("delta").map(|data| {
                VoiceEvent::AudioOut(AudioChunk {
                    position: audio_position(message),
                    item: item_id().map(ItemId),
                    data,
                    sample_rate: QWEN_OUTPUT_SAMPLE_RATE,
                    channels: 1,
                    samples_per_channel: None,
                })
            }),
            "response.audio.done" => audio_position(message).map(VoiceEvent::AudioDone),
            // Qwen sends the reply's words twice, as text and as the audio's transcript.
            "response.audio_transcript.delta" if !self.text_output => {
                text("delta").map(|delta| VoiceEvent::OutputTranscriptDelta {
                    item: item_id().map(ItemId),
                    delta,
                })
            }
            "response.audio_transcript.done" if !self.text_output => {
                text("transcript").map(|text| VoiceEvent::OutputTranscriptDone {
                    item: item_id().map(ItemId),
                    text,
                })
            }
            "response.text.delta" if self.text_output => {
                text("delta").map(|delta| VoiceEvent::OutputTranscriptDelta {
                    item: item_id().map(ItemId),
                    delta,
                })
            }
            "response.text.done" if self.text_output => {
                text("text").map(|text| VoiceEvent::OutputTranscriptDone {
                    item: item_id().map(ItemId),
                    text,
                })
            }
            "response.function_call_arguments.done" => {
                self.hold_call(
                    message,
                    message["call_id"].as_str(),
                    message["item_id"].as_str(),
                    message["name"].as_str(),
                    message["arguments"].as_str(),
                );
                None
            }
            "response.output_item.done" => {
                let item = &message["item"];
                if item["type"] == "function_call" {
                    self.hold_call(
                        message,
                        item["call_id"].as_str(),
                        item["id"].as_str(),
                        item["name"].as_str(),
                        item["arguments"].as_str(),
                    );
                    None
                } else {
                    item["id"].as_str().map(|id| VoiceEvent::ItemDone {
                        item: ItemId(id.to_string()),
                    })
                }
            }
            "response.done" => return self.reply_done(message),
            "error" => {
                if let Some(event_id) = message["error"]["event_id"].as_str() {
                    self.pending_requests.retain(|(id, _)| id != event_id);
                } else if self.active_reply.is_none()
                    && message["error"]["message"].as_str().is_some_and(|text| {
                        text.trim().trim_end_matches('.').eq_ignore_ascii_case(
                            "Input speech was not accepted by semantic turn detection",
                        )
                    })
                {
                    self.pending_requests.pop_front();
                }
                let error = error(message);
                if error.class == VoiceErrorClass::Idle {
                    self.idle_ended = true;
                }
                Some(VoiceEvent::Error(error))
            }
            _ => {
                debug!("ignored Qwen realtime event `{kind}`");
                None
            }
        };
        event.into_iter().collect()
    }

    /// The event the provider's close frame makes: its idle close, unless an error already
    /// said so, is an idle end. Any other close stays a lost connection.
    pub(super) fn closed(&mut self, reason: &str) -> Option<VoiceEvent> {
        if self.idle_ended || !is_idle_close(reason) {
            return None;
        }
        self.idle_ended = true;
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::Idle,
            reason,
        )))
    }

    /// Keeps a call of the reply in progress; the first complete form of a call stands.
    fn hold_call(
        &mut self,
        message: &Value,
        call_id: Option<&str>,
        item: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) {
        let (Some(call_id), Some(name)) = (call_id, name) else {
            return;
        };
        let Some(arguments) = written_arguments(name, arguments) else {
            return;
        };
        if self.active_reply.is_none()
            || response_id(message).is_some_and(|reply| self.active_reply.as_ref() != Some(&reply))
        {
            return;
        }
        if let Some(call) = self
            .held_calls
            .iter_mut()
            .find(|call| call.call_id == call_id)
        {
            call.inconsistent |= !call.is(name, arguments);
            return;
        }
        self.held_calls.push(HeldCall {
            call_id: call_id.to_string(),
            item: item.unwrap_or(call_id).to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
            inconsistent: false,
        });
    }

    /// A completed reply releases its calls before it ends; another outcome drops them.
    fn reply_done(&mut self, message: &Value) -> Vec<VoiceEvent> {
        let reply = response_id(message).or_else(|| self.active_reply.clone());
        if reply.is_none() || reply != self.active_reply {
            return Vec::new();
        }
        self.active_reply = None;
        let status = match message["response"]["status"].as_str() {
            Some("cancelled") => ReplyStatus::Cancelled,
            Some("failed") => ReplyStatus::Failed,
            Some("incomplete") => ReplyStatus::Incomplete,
            Some("completed") => ReplyStatus::Completed,
            _ => ReplyStatus::Failed,
        };
        let held = std::mem::take(&mut self.held_calls);
        let mut events = Vec::new();
        let mut awaits_tool_result = false;
        if status == ReplyStatus::Completed {
            let mut calls = Vec::new();
            let mut ids = HashSet::new();
            let mut invalid = false;
            for item in message["response"]["output"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if item["type"] != "function_call" {
                    continue;
                }
                let (Some(call_id), Some(name)) = (item["call_id"].as_str(), item["name"].as_str())
                else {
                    invalid = true;
                    continue;
                };
                let Some(arguments) = written_arguments(name, item["arguments"].as_str()) else {
                    invalid = true;
                    continue;
                };
                invalid |= item["status"] != "completed"
                    || !ids.insert(call_id.to_string())
                    || held
                        .iter()
                        .find(|call| call.call_id == call_id)
                        .is_some_and(|call| call.inconsistent || !call.is(name, arguments));
                calls.push(HeldCall {
                    call_id: call_id.to_string(),
                    item: item["id"].as_str().unwrap_or(call_id).to_string(),
                    name: name.to_string(),
                    arguments: arguments.to_string(),
                    inconsistent: false,
                });
            }
            invalid |= held.iter().any(|call| !ids.contains(&call.call_id));
            if invalid {
                events.push(VoiceEvent::Error(VoiceError::transient(
                    "The final tool-call snapshot was incomplete or inconsistent. No tools from this response were executed.")));
                calls.clear();
            }
            for call in calls {
                if call.name == REMAIN_SILENT_TOOL_NAME {
                    events.push(VoiceEvent::Silence {
                        call_id: call.call_id,
                        item: ItemId(call.item),
                    });
                } else {
                    awaits_tool_result = true;
                    events.push(VoiceEvent::ToolCall {
                        call_id: call.call_id,
                        item: ItemId(call.item),
                        name: call.name,
                        arguments: call.arguments,
                    });
                }
            }
        }
        events.push(VoiceEvent::ReplyDone {
            reply: reply.map(ReplyId),
            status,
            awaits_tool_result,
            usage: super::protocol_v2::parse_usage(&message["response"]["usage"]),
        });
        events
    }
}

/// Whether JT acts on a call of `name` even when its arguments are missing: those that cannot be
/// read go to slow thinking.
fn takes_any_arguments(name: &str) -> bool {
    codex_voice::hands_over(name) || codex_voice::acts_at_once(name) || name == "manage_delegation"
}

/// A call's arguments as written; none, where the tool takes a call without them.
fn written_arguments<'a>(name: &str, arguments: Option<&'a str>) -> Option<&'a str> {
    arguments.or_else(|| takes_any_arguments(name).then_some(""))
}

fn text_at(value: &Value, field: &str) -> Option<String> {
    value[field].as_str().map(str::to_string)
}

fn response_id(message: &Value) -> Option<String> {
    message["response"]["id"]
        .as_str()
        .or_else(|| message["response_id"].as_str())
        .map(str::to_string)
}

fn previous_item(message: &Value) -> PreviousItem {
    match message.get("previous_item_id") {
        None => PreviousItem::Unknown,
        Some(Value::String(id)) => PreviousItem::Item(ItemId(id.clone())),
        Some(_) => PreviousItem::First,
    }
}

fn audio_position(message: &Value) -> Option<AudioPosition> {
    Some(AudioPosition {
        reply: ReplyId(message["response_id"].as_str()?.to_string()),
        item: ItemId(message["item_id"].as_str()?.to_string()),
        part: u32::try_from(message["content_index"].as_u64().unwrap_or(0)).ok()?,
    })
}

/// A user message all of audio is speech; JT's text is a typed message.
fn item_kind(item: &Value) -> ItemKind {
    if item["type"] != "message" {
        return ItemKind::Other;
    }
    match item["role"].as_str() {
        Some("assistant") => ItemKind::AssistantMessage,
        Some("user") => {
            let content = item["content"].as_array();
            if content.is_some_and(|content| {
                !content.is_empty() && content.iter().all(|part| part["type"] == "input_audio")
            }) {
                ItemKind::UserSpeech
            } else {
                ItemKind::UserMessage
            }
        }
        _ => ItemKind::Other,
    }
}

/// Qwen's error, classed: a spent quota and a refused key, model or permission are permanent;
/// the rest may pass.
fn error(message: &Value) -> VoiceError {
    let error = &message["error"];
    let text = error["message"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .unwrap_or("Qwen realtime request failed")
        .to_string();
    let normalized = format!("{} {text}", error["code"].as_str().unwrap_or_default())
        .to_lowercase()
        .replace(['_', '.', '-'], " ");
    let class = if is_idle_close(&normalized) {
        VoiceErrorClass::Idle
    } else if normalized.contains("no active response") {
        VoiceErrorClass::NothingToInterrupt
    } else if normalized.contains("active response") {
        VoiceErrorClass::ReplyInProgress
    } else if ["insufficient quota", "insufficientquota", "quota exceeded"]
        .iter()
        .any(|pattern| normalized.contains(pattern))
    {
        VoiceErrorClass::Permanent
    } else if [
        "rate limit",
        "throttl",
        "limit requests",
        "limitrequests",
        "resourceexhausted",
        "resource exhausted",
        "service unavailable",
        "internal error",
        "system error",
        "modelservicefailed",
        "timeout",
        "temporar",
    ]
    .iter()
    .any(|pattern| normalized.contains(pattern))
    {
        VoiceErrorClass::Transient
    } else if [
        "invalid api key",
        "invalidapikey",
        "invalid model",
        "authentication",
        "unauthorized",
        "unauthorised",
        "forbidden",
        "permission",
        "model not found",
        "model not supported",
    ]
    .iter()
    .any(|pattern| normalized.contains(pattern))
    {
        VoiceErrorClass::Permanent
    } else {
        VoiceErrorClass::Transient
    };
    VoiceError::new(class, text)
}

/// Qwen closes a session after 300 seconds without the user's input, saying so in its error
/// and its close frame: "... no user input was received for 300 seconds". An earlier close
/// said "no response was generated" instead.
fn is_idle_close(text: &str) -> bool {
    let text = text.to_lowercase();
    ["no user input was received", "no response was generated"]
        .iter()
        .any(|phrase| text.contains(phrase))
}

#[cfg(test)]
#[path = "qwen_events_tests.rs"]
mod tests;
