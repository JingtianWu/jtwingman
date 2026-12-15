use crate::endpoint::realtime_websocket::protocol_common::parse_error_event;
use crate::endpoint::realtime_websocket::protocol_common::parse_item_id;
use crate::endpoint::realtime_websocket::protocol_common::parse_previous_item;
use crate::endpoint::realtime_websocket::protocol_common::parse_realtime_payload;
use crate::endpoint::realtime_websocket::protocol_common::parse_session_updated_event;
use codex_voice::AudioChunk;
use codex_voice::AudioPosition;
use codex_voice::ItemId;
use codex_voice::ItemKind;
use codex_voice::REMAIN_SILENT_TOOL_NAME;
use codex_voice::ReplyId;
use codex_voice::ReplyStatus;
use codex_voice::RequestId;
use codex_voice::SpeechId;
use codex_voice::VoiceEvent;
use codex_voice::VoiceUsage;
use serde_json::Map as JsonMap;
use serde_json::Value;
use tracing::debug;

const DEFAULT_AUDIO_SAMPLE_RATE: u32 = 24_000;
const DEFAULT_AUDIO_CHANNELS: u16 = 1;

pub(super) fn parse_realtime_event_v2(payload: &str) -> Option<VoiceEvent> {
    let (parsed, message_type) = parse_realtime_payload(payload, "realtime v2")?;
    let speech = || parse_item_id(&parsed).map(SpeechId);
    let item = || parse_item_id(&parsed).map(ItemId);
    let text = |field: &str| {
        parsed
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_string)
    };

    match message_type.as_str() {
        "response.output_item.done" => {
            let item = parsed.get("item")?;
            (item.get("type").and_then(Value::as_str) == Some("function_call")
                && item.get("name").and_then(Value::as_str) != Some(REMAIN_SILENT_TOOL_NAME)
                && item.get("status").and_then(Value::as_str) == Some("completed"))
            .then(|| VoiceEvent::ToolCall {
                call_id: item["call_id"].as_str().unwrap_or_default().to_string(),
                item: ItemId(item["id"].as_str().unwrap_or_default().to_string()),
                name: item["name"].as_str().unwrap_or_default().to_string(),
                arguments: item["arguments"].as_str().unwrap_or_default().to_string(),
            })
        }
        "response.content_part.added" if parsed["part"]["type"] == "audio" => {
            parse_audio_position(&parsed).map(VoiceEvent::AudioStarted)
        }
        "response.output_audio.done" | "response.audio.done" => {
            parse_audio_position(&parsed).map(VoiceEvent::AudioDone)
        }
        "session.updated" => parse_session_updated_event(&parsed),
        "response.output_audio.delta" | "response.audio.delta" => {
            parse_output_audio_delta_event(&parsed)
        }
        "conversation.item.input_audio_transcription.delta" => {
            Some(VoiceEvent::InputTranscriptDelta {
                speech: speech(),
                delta: text("delta")?,
            })
        }
        "conversation.item.input_audio_transcription.completed" => {
            Some(VoiceEvent::InputTranscriptDone {
                speech: speech(),
                text: text("transcript")?,
                // A transcription reports tokens, or only the seconds it heard, which JT does
                // not count.
                usage: (parsed["usage"]["type"] == "tokens")
                    .then(|| parse_usage(&parsed["usage"]))
                    .flatten(),
            })
        }
        "response.output_text.delta" | "response.output_audio_transcript.delta" => {
            Some(VoiceEvent::OutputTranscriptDelta {
                item: item(),
                delta: text("delta")?,
            })
        }
        "response.output_text.done" => Some(VoiceEvent::OutputTranscriptDone {
            item: item(),
            text: text("text")?,
        }),
        "response.output_audio_transcript.done" => Some(VoiceEvent::OutputTranscriptDone {
            item: item(),
            text: text("transcript")?,
        }),
        "input_audio_buffer.speech_started" => Some(VoiceEvent::SpeechStarted {
            speech: speech(),
            audio_start_ms: parsed.get("audio_start_ms").and_then(Value::as_u64),
        }),
        "input_audio_buffer.speech_stopped" => Some(VoiceEvent::SpeechStopped {
            speech: speech(),
            audio_end_ms: parsed.get("audio_end_ms").and_then(Value::as_u64),
        }),
        "conversation.item.input_audio_transcription.failed" => {
            speech().map(|speech| VoiceEvent::InputTranscriptFailed { speech })
        }
        "input_audio_buffer.cleared" => Some(VoiceEvent::InputCleared),
        "input_audio_buffer.committed" => speech().map(|speech| VoiceEvent::SpeechCommitted {
            speech,
            previous: parse_previous_item(&parsed),
        }),
        "conversation.item.added" | "conversation.item.created" => {
            let item = parsed.get("item")?;
            Some(VoiceEvent::ItemAdded {
                item: ItemId(item.get("id")?.as_str()?.to_string()),
                previous: parse_previous_item(&parsed),
                kind: item_kind(item),
            })
        }
        "conversation.item.done" => parse_conversation_item_done_event(&parsed),
        "response.created" => Some(VoiceEvent::ReplyStarted {
            reply: ReplyId(parse_response_event_response_id(&parsed)?),
            // `response.create` tags its request with metadata the server echoes back.
            request: parsed["response"]["metadata"]["request_id"]
                .as_str()
                .map(|id| RequestId(id.to_string())),
        }),
        "response.cancelled" => Some(VoiceEvent::ReplyCancelled {
            reply: parse_response_event_response_id(&parsed).map(ReplyId),
        }),
        "response.done" => Some(VoiceEvent::ReplyDone {
            reply: parse_response_event_response_id(&parsed).map(ReplyId),
            status: match parsed["response"]["status"].as_str() {
                Some("cancelled") => ReplyStatus::Cancelled,
                Some("failed") => ReplyStatus::Failed,
                Some("incomplete") => ReplyStatus::Incomplete,
                _ => ReplyStatus::Completed,
            },
            // The silence tool is answered without a reply, so no continuation follows it.
            awaits_tool_result: parsed["response"]["output"]
                .as_array()
                .is_some_and(|output| {
                    output.iter().any(|item| {
                        item["type"] == "function_call" && item["name"] != REMAIN_SILENT_TOOL_NAME
                    })
                }),
            usage: parse_usage(&parsed["response"]["usage"]),
        }),
        "error" => parse_error_event(&parsed),
        _ => {
            debug!("received unsupported realtime v2 event type: {message_type}, data: {payload}");
            None
        }
    }
}

/// A reply's or a transcription's usage object; `None` when the provider sent none, and 0 for
/// each count it left out.
pub(super) fn parse_usage(usage: &Value) -> Option<VoiceUsage> {
    let count = |value: &Value| value.as_u64().unwrap_or(0);
    usage.is_object().then(|| VoiceUsage {
        input_tokens: count(&usage["input_tokens"]),
        cached_tokens: count(&usage["input_token_details"]["cached_tokens"]),
        output_tokens: count(&usage["output_tokens"]),
        reasoning_tokens: count(&usage["output_token_details"]["reasoning_tokens"]),
        input_audio_tokens: count(&usage["input_token_details"]["audio_tokens"]),
        output_audio_tokens: count(&usage["output_token_details"]["audio_tokens"]),
        total_tokens: count(&usage["total_tokens"]),
    })
}

/// A user message whose content is all audio is speech; other messages are typed or JT's.
fn item_kind(item: &Value) -> ItemKind {
    if item.get("type").and_then(Value::as_str) != Some("message") {
        return ItemKind::Other;
    }
    match item.get("role").and_then(Value::as_str) {
        Some("assistant") => ItemKind::AssistantMessage,
        Some("user") => {
            let spoken = item
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| {
                    !content.is_empty()
                        && content.iter().all(|part| {
                            part.get("type").and_then(Value::as_str) == Some("input_audio")
                        })
                });
            if spoken {
                ItemKind::UserSpeech
            } else {
                ItemKind::UserMessage
            }
        }
        _ => ItemKind::Other,
    }
}

fn parse_response_event_response_id(parsed: &Value) -> Option<String> {
    parsed
        .get("response")
        .and_then(Value::as_object)
        .and_then(|response| response.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            parsed
                .get("response_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn parse_audio_position(parsed: &Value) -> Option<AudioPosition> {
    Some(AudioPosition {
        reply: ReplyId(parsed.get("response_id")?.as_str()?.to_string()),
        item: ItemId(parsed.get("item_id")?.as_str()?.to_string()),
        part: u32::try_from(parsed.get("content_index")?.as_u64()?).ok()?,
    })
}

fn parse_output_audio_delta_event(parsed: &Value) -> Option<VoiceEvent> {
    let data = parsed
        .get("delta")
        .and_then(Value::as_str)
        .map(str::to_string)?;
    let sample_rate = parsed
        .get("sample_rate")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(DEFAULT_AUDIO_SAMPLE_RATE);
    let num_channels = parsed
        .get("channels")
        .or_else(|| parsed.get("num_channels"))
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(DEFAULT_AUDIO_CHANNELS);
    Some(VoiceEvent::AudioOut(AudioChunk {
        position: parse_audio_position(parsed),
        item: parse_item_id(parsed).map(ItemId),
        data,
        sample_rate,
        channels: num_channels,
        samples_per_channel: parsed
            .get("samples_per_channel")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
    }))
}

fn parse_conversation_item_done_event(parsed: &Value) -> Option<VoiceEvent> {
    let item = parsed.get("item")?.as_object()?;
    if let Some(noop) = parse_noop_requested_event(item) {
        return Some(noop);
    }

    item.get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .map(|item_id| VoiceEvent::ItemDone {
            item: ItemId(item_id),
        })
}

fn parse_noop_requested_event(item: &JsonMap<String, Value>) -> Option<VoiceEvent> {
    let item_type = item.get("type").and_then(Value::as_str);
    let item_name = item.get("name").and_then(Value::as_str);
    if item_type != Some("function_call") || item_name != Some(REMAIN_SILENT_TOOL_NAME) {
        return None;
    }

    let call_id = item
        .get("call_id")
        .and_then(Value::as_str)
        .or_else(|| item.get("id").and_then(Value::as_str))?;
    let item_id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(call_id)
        .to_string();

    Some(VoiceEvent::Silence {
        call_id: call_id.to_string(),
        item: ItemId(item_id),
    })
}

#[cfg(test)]
#[path = "protocol_v2_tests.rs"]
mod tests;
