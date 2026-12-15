use super::*;
use codex_voice::PreviousItem;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use pretty_assertions::assert_eq;
use serde_json::json;

fn parse(event: Value) -> Option<VoiceEvent> {
    parse_realtime_event_v2(&event.to_string())
}

fn item(id: &str) -> ItemId {
    ItemId(id.to_string())
}

#[test]
fn completed_function_calls_are_admitted_once_at_output_item_completion() {
    let call = json!({"type":"function_call", "id":"item1", "name":"exec_command", "status":"completed", "call_id":"call1", "arguments":"{}"});
    assert_eq!(
        parse(json!({"type":"response.output_item.done", "item":call})),
        Some(VoiceEvent::ToolCall {
            call_id: "call1".to_string(),
            item: item("item1"),
            name: "exec_command".to_string(),
            arguments: "{}".to_string(),
        })
    );
    assert_eq!(
        parse(json!({"type":"conversation.item.done", "item":call})),
        Some(VoiceEvent::ItemDone {
            item: item("item1")
        })
    );
    let mut incomplete = call;
    incomplete["status"] = json!("incomplete");
    assert_eq!(
        parse(json!({"type":"response.output_item.done", "item":incomplete})),
        None
    );
}

#[test]
fn session_updates_carry_their_instructions() {
    assert_eq!(
        parse(json!({
            "type": "session.updated",
            "session": {"id": "sess_123", "instructions": "backend prompt"}
        })),
        Some(VoiceEvent::SessionUpdated {
            instructions: Some("backend prompt".to_string()),
            expires_at: None,
        })
    );
}

#[test]
fn session_updates_say_when_the_provider_ends_the_session() {
    assert_eq!(
        parse(json!({
            "type": "session.updated",
            "session": {"id": "sess_123", "expires_at": 1791789886}
        })),
        Some(VoiceEvent::SessionUpdated {
            instructions: None,
            expires_at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1791789886)),
        })
    );
}

#[test]
fn added_items_say_what_they_hold() {
    let added = |item: Value| parse(json!({"type": "conversation.item.added", "item": item}));
    let kind = |event: Option<VoiceEvent>| match event {
        Some(VoiceEvent::ItemAdded { kind, .. }) => Some(kind),
        _ => None,
    };

    assert_eq!(
        added(json!({"id": "item_1", "type": "message", "role": "user",
            "content": [{"type": "input_audio"}]})),
        Some(VoiceEvent::ItemAdded {
            item: item("item_1"),
            previous: PreviousItem::Unknown,
            kind: ItemKind::UserSpeech,
        })
    );
    assert_eq!(
        kind(added(
            json!({"id": "item_2", "type": "message", "role": "user",
            "content": [{"type": "input_text", "text": "typed"}]})
        )),
        Some(ItemKind::UserMessage)
    );
    assert_eq!(
        kind(added(
            json!({"id": "item_3", "type": "message", "role": "assistant"})
        )),
        Some(ItemKind::AssistantMessage)
    );
    assert_eq!(
        kind(added(json!({"id": "item_4", "type": "function_call"}))),
        Some(ItemKind::Other)
    );
    // An item without an id cannot be followed.
    assert_eq!(added(json!({"type": "message", "seq": 7})), None);
    assert_eq!(
        kind(parse(json!({"type": "conversation.item.created",
            "item": {"id": "item_5", "type": "message", "role": "user"}}))),
        Some(ItemKind::UserMessage)
    );
}

#[test]
fn the_silence_tool_is_silence_not_a_tool_call() {
    assert_eq!(
        parse(json!({
            "type": "conversation.item.done",
            "item": {
                "id": "item_silent",
                "type": "function_call",
                "name": "remain_silent",
                "call_id": "call_silent",
                "arguments": "{}"
            }
        })),
        Some(VoiceEvent::Silence {
            call_id: "call_silent".to_string(),
            item: item("item_silent"),
        })
    );
}

#[test]
fn transcripts_name_their_speech_or_item() {
    assert_eq!(
        parse(json!({
            "type": "conversation.item.input_audio_transcription.delta",
            "item_id": "item_input_1",
            "content_index": 0,
            "delta": "hello"
        })),
        Some(VoiceEvent::InputTranscriptDelta {
            speech: Some(SpeechId("item_input_1".to_string())),
            delta: "hello".to_string(),
        })
    );
    for kind in [
        "response.output_audio_transcript.done",
        "response.output_text.done",
    ] {
        let field = if kind.ends_with("transcript.done") {
            "transcript"
        } else {
            "text"
        };
        assert_eq!(
            parse(json!({"type": kind, field: "hello there"})),
            Some(VoiceEvent::OutputTranscriptDone {
                item: None,
                text: "hello there".to_string(),
            })
        );
    }
}

#[test]
fn output_audio_defaults_its_shape_and_keeps_its_position() {
    assert_eq!(
        parse(json!({"type": "response.output_audio.delta", "delta": "AQID"})),
        Some(VoiceEvent::AudioOut(AudioChunk {
            position: None,
            item: None,
            data: "AQID".to_string(),
            sample_rate: 24_000,
            channels: 1,
            samples_per_channel: None,
        }))
    );
    assert_eq!(
        parse(json!({
            "type": "response.audio.delta",
            "delta": "AQID",
            "response_id": "resp_1",
            "item_id": "item_audio_1",
            "content_index": 0
        })),
        Some(VoiceEvent::AudioOut(AudioChunk {
            position: Some(AudioPosition {
                reply: ReplyId("resp_1".to_string()),
                item: item("item_audio_1"),
                part: 0,
            }),
            item: Some(item("item_audio_1")),
            data: "AQID".to_string(),
            sample_rate: 24_000,
            channels: 1,
            samples_per_channel: None,
        }))
    );
}

#[test]
fn speech_and_its_order_are_followed() {
    assert_eq!(
        parse(json!({
            "type": "input_audio_buffer.speech_started",
            "audio_start_ms": 1200,
            "item_id": "item_input_1"
        })),
        Some(VoiceEvent::SpeechStarted {
            speech: Some(SpeechId("item_input_1".to_string())),
            audio_start_ms: Some(1200),
        })
    );
    assert_eq!(
        parse(json!({
            "type": "input_audio_buffer.speech_stopped",
            "audio_end_ms": 3400,
            "item_id": "item_input_1"
        })),
        Some(VoiceEvent::SpeechStopped {
            speech: Some(SpeechId("item_input_1".to_string())),
            audio_end_ms: Some(3400),
        })
    );
    assert_eq!(
        parse(json!({
            "type": "input_audio_buffer.committed",
            "previous_item_id": "item_reply_0",
            "item_id": "item_input_1"
        })),
        Some(VoiceEvent::SpeechCommitted {
            speech: SpeechId("item_input_1".to_string()),
            previous: PreviousItem::Item(item("item_reply_0")),
        })
    );
    assert_eq!(
        parse(json!({
            "type": "conversation.item.added",
            "previous_item_id": null,
            "item": {"id": "item_input_1", "type": "message", "role": "user"}
        })),
        Some(VoiceEvent::ItemAdded {
            item: item("item_input_1"),
            previous: PreviousItem::First,
            kind: ItemKind::UserMessage,
        })
    );
    assert_eq!(
        parse(json!({
            "type": "conversation.item.input_audio_transcription.failed",
            "item_id": "item_input_1",
            "error": {"message": "no speech"}
        })),
        Some(VoiceEvent::InputTranscriptFailed {
            speech: SpeechId("item_input_1".to_string()),
        })
    );
}

#[test]
fn replies_start_and_end_with_their_request() {
    assert_eq!(
        parse(json!({"type": "response.created", "response": {"id": "resp_created_1"}})),
        Some(VoiceEvent::ReplyStarted {
            reply: ReplyId("resp_created_1".to_string()),
            request: None,
        })
    );
    assert_eq!(
        parse(json!({
            "type": "response.created",
            "response": {"id": "resp_created_2", "metadata": {"request_id": "jt-7"}}
        })),
        Some(VoiceEvent::ReplyStarted {
            reply: ReplyId("resp_created_2".to_string()),
            request: Some(RequestId("jt-7".to_string())),
        })
    );
    assert_eq!(
        parse(json!({"type": "response.cancelled", "response": {"id": "resp_cancelled_1"}})),
        Some(VoiceEvent::ReplyCancelled {
            reply: Some(ReplyId("resp_cancelled_1".to_string())),
        })
    );
    // The silence tool needs no continuation; a real tool call does.
    for (name, status, awaits, expected) in [
        ("remain_silent", "completed", false, ReplyStatus::Completed),
        ("web__run", "failed", true, ReplyStatus::Failed),
    ] {
        assert_eq!(
            parse(json!({
                "type": "response.done",
                "response": {"status": status, "output": [{
                    "id": "item_123", "type": "function_call", "name": name,
                    "call_id": "call_123", "arguments": "{}"
                }]}
            })),
            Some(VoiceEvent::ReplyDone {
                reply: None,
                status: expected,
                awaits_tool_result: awaits,
                usage: None,
            })
        );
    }
    for (status, expected) in [
        ("cancelled", ReplyStatus::Cancelled),
        ("incomplete", ReplyStatus::Incomplete),
    ] {
        assert_eq!(
            parse(json!({
                "type": "response.done",
                "response": {"id": "resp_1", "status": status, "output": [],
                    "usage": {"total_tokens": 42}}
            })),
            Some(VoiceEvent::ReplyDone {
                reply: Some(ReplyId("resp_1".to_string())),
                status: expected,
                awaits_tool_result: false,
                usage: Some(VoiceUsage {
                    total_tokens: 42,
                    ..VoiceUsage::default()
                }),
            })
        );
    }
}

/// A reply's usage in OpenAI's shape (as in a recorded `gpt-realtime` reply), with audio both
/// ways.
#[test]
fn response_done_carries_its_usage() {
    let usage = json!({
        "total_tokens": 2_744, "input_tokens": 2_712, "output_tokens": 32,
        "input_token_details": {"text_tokens": 1_712, "audio_tokens": 1_000, "image_tokens": 0,
            "cached_tokens": 1_216,
            "cached_tokens_details": {"text_tokens": 1_216, "audio_tokens": 0, "image_tokens": 0}},
        "output_token_details": {"text_tokens": 12, "audio_tokens": 20, "reasoning_tokens": 22}
    });
    assert_eq!(
        parse(json!({"type": "response.done",
            "response": {"id": "resp_1", "status": "completed", "output": [], "usage": usage}})),
        Some(VoiceEvent::ReplyDone {
            reply: Some(ReplyId("resp_1".to_string())),
            status: ReplyStatus::Completed,
            awaits_tool_result: false,
            usage: Some(VoiceUsage {
                input_tokens: 2_712,
                cached_tokens: 1_216,
                output_tokens: 32,
                reasoning_tokens: 22,
                input_audio_tokens: 1_000,
                output_audio_tokens: 20,
                total_tokens: 2_744,
            }),
        })
    );
    // A cancelled reply still reports what it used.
    let Some(VoiceEvent::ReplyDone { usage, .. }) = parse(json!({"type": "response.done",
        "response": {"id": "resp_2", "status": "cancelled", "usage": {"input_tokens": 9}}}))
    else {
        panic!("a reply's end");
    };
    assert_eq!(
        usage,
        Some(VoiceUsage {
            input_tokens: 9,
            ..VoiceUsage::default()
        })
    );
}

/// The transcription model's tokens arrive with the transcript; a usage of seconds counts none.
#[test]
fn transcription_completed_carries_its_usage() {
    let completed = |usage: Value| {
        parse(
            json!({"type": "conversation.item.input_audio_transcription.completed",
            "item_id": "item_u", "content_index": 0, "transcript": "What time is it?",
            "usage": usage}),
        )
    };
    assert_eq!(
        completed(
            json!({"type": "tokens", "input_tokens": 14, "output_tokens": 6,
            "total_tokens": 20, "input_token_details": {"text_tokens": 0, "audio_tokens": 14}})
        ),
        Some(VoiceEvent::InputTranscriptDone {
            speech: Some(SpeechId("item_u".to_string())),
            text: "What time is it?".to_string(),
            usage: Some(VoiceUsage {
                input_tokens: 14,
                output_tokens: 6,
                input_audio_tokens: 14,
                total_tokens: 20,
                ..VoiceUsage::default()
            }),
        })
    );
    assert_eq!(
        completed(json!({"type": "duration", "seconds": 2.5})),
        Some(VoiceEvent::InputTranscriptDone {
            speech: Some(SpeechId("item_u".to_string())),
            text: "What time is it?".to_string(),
            usage: None,
        })
    );
}

#[test]
fn errors_are_classed_for_what_jt_does_about_them() {
    let error = |message: &str, code: Option<&str>| {
        parse(json!({"type": "error", "error": {"message": message, "code": code}}))
    };

    assert_eq!(
        error("bad key", Some("invalid_api_key")),
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::Permanent,
            "bad key"
        )))
    );
    assert_eq!(
        error("Cancellation failed: no active response found", None),
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::NothingToInterrupt,
            "Cancellation failed: no active response found"
        )))
    );
    assert_eq!(
        error(
            "Conversation already has an active response in progress: resp_1",
            None
        ),
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::ReplyInProgress,
            "Conversation already has an active response in progress: resp_1"
        )))
    );
    assert_eq!(
        error("server hiccup", None),
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::Transient,
            "server hiccup"
        )))
    );
}
