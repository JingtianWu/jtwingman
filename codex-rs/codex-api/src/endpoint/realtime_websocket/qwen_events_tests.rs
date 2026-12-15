use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use codex_voice::VoiceUsage;

fn translate_all(events: &mut QwenEvents, messages: &[Value]) -> Vec<VoiceEvent> {
    messages
        .iter()
        .flat_map(|message| events.translate(message))
        .collect()
}

#[test]
fn a_reply_answers_the_oldest_request_and_a_reply_of_its_own_answers_none() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    events
        .pending_requests
        .push_back(("event-1".to_string(), RequestId("jt-1".to_string())));
    let created = |id: &str| json!({"type": "response.created", "response": {"id": id}});
    assert_eq!(
        translate_all(&mut events, &[created("resp_1"), created("resp_2")]),
        vec![
            VoiceEvent::ReplyStarted {
                reply: ReplyId("resp_1".to_string()),
                request: Some(RequestId("jt-1".to_string())),
            },
            VoiceEvent::ReplyStarted {
                reply: ReplyId("resp_2".to_string()),
                request: None,
            },
        ]
    );
}

#[test]
fn a_replys_calls_arrive_once_when_it_completes() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    let call = json!({"id": "item_1", "type": "function_call", "status": "completed", "call_id": "call_1",
        "name": "clock", "arguments": "{}"});
    let silence = json!({"id": "item_2", "type": "function_call", "status": "completed", "call_id": "call_2",
        "name": REMAIN_SILENT_TOOL_NAME, "arguments": "{}"});
    let translated = translate_all(
        &mut events,
        &[
            json!({"type": "response.created", "response": {"id": "resp_1"}}),
            json!({"type": "response.function_call_arguments.done", "response_id": "resp_1",
                "item_id": "item_1", "call_id": "call_1", "name": "clock", "arguments": "{}"}),
            json!({"type": "response.output_item.done", "response_id": "resp_1", "item": call}),
            json!({"type": "response.output_item.done", "response_id": "resp_1", "item": silence}),
            json!({"type": "response.done", "response": {"id": "resp_1", "status": "completed",
                "usage": {"total_tokens": 42}, "output": [call, silence]}}),
        ],
    );
    assert_eq!(
        translated[1..],
        [
            VoiceEvent::ToolCall {
                call_id: "call_1".to_string(),
                item: ItemId("item_1".to_string()),
                name: "clock".to_string(),
                arguments: "{}".to_string(),
            },
            VoiceEvent::Silence {
                call_id: "call_2".to_string(),
                item: ItemId("item_2".to_string()),
            },
            VoiceEvent::ReplyDone {
                reply: Some(ReplyId("resp_1".to_string())),
                status: ReplyStatus::Completed,
                awaits_tool_result: true,
                usage: Some(VoiceUsage {
                    total_tokens: 42,
                    ..VoiceUsage::default()
                }),
            },
        ]
    );
}

/// Qwen's reply reports its usage in the same object as OpenAI's; what it leaves out counts 0.
#[test]
fn response_done_carries_its_usage() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    let translated = translate_all(
        &mut events,
        &[
            json!({"type": "response.created", "response": {"id": "resp_1"}}),
            json!({"type": "response.done", "response": {"id": "resp_1", "status": "completed",
                "usage": {"total_tokens": 1_250, "input_tokens": 1_000, "output_tokens": 250,
                    "input_token_details": {"cached_tokens": 400, "audio_tokens": 600},
                    "output_token_details": {"audio_tokens": 200}}}}),
            json!({"type": "response.created", "response": {"id": "resp_2"}}),
            json!({"type": "response.done", "response": {"id": "resp_2", "status": "completed",
                "usage": {"input_tokens": 70}}}),
        ],
    );
    let usages = translated
        .iter()
        .filter_map(|event| match event {
            VoiceEvent::ReplyDone { usage, .. } => Some(*usage),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        usages,
        vec![
            Some(VoiceUsage {
                input_tokens: 1_000,
                cached_tokens: 400,
                output_tokens: 250,
                reasoning_tokens: 0,
                input_audio_tokens: 600,
                output_audio_tokens: 200,
                total_tokens: 1_250,
            }),
            Some(VoiceUsage {
                input_tokens: 70,
                ..VoiceUsage::default()
            }),
        ]
    );
}

#[test]
fn a_cancelled_reply_drops_its_calls() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    let translated = translate_all(
        &mut events,
        &[
            json!({"type": "response.created", "response": {"id": "resp_1"}}),
            json!({"type": "response.function_call_arguments.done", "response_id": "resp_1",
                "item_id": "item_1", "call_id": "call_1", "name": "clock", "arguments": "{}"}),
            json!({"type": "response.done", "response": {"id": "resp_1", "status": "cancelled"}}),
        ],
    );
    assert_eq!(
        translated[1..],
        [VoiceEvent::ReplyDone {
            reply: Some(ReplyId("resp_1".to_string())),
            status: ReplyStatus::Cancelled,
            awaits_tool_result: false,
            usage: None,
        }]
    );
}

#[test]
fn the_running_transcript_arrives_as_the_text_the_recognizer_confirmed() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    let delta = |text: &str, stash: &str| {
        json!({"type": "conversation.item.input_audio_transcription.delta",
            "item_id": "item_u", "text": text, "stash": stash})
    };
    let speech = || Some(SpeechId("item_u".to_string()));
    assert_eq!(
        translate_all(
            &mut events,
            &[
                delta("", "The weather"),
                delta("The weather", " is nice today,"),
                delta("The weather is nice today, ", ""),
                delta("The weather is nice today, ", "sunny"),
                json!({"type": "conversation.item.input_audio_transcription.completed",
                    "item_id": "item_u", "transcript": "The weather is nice today, sunny."}),
            ],
        ),
        vec![
            VoiceEvent::InputTranscriptDelta {
                speech: speech(),
                delta: "The weather".to_string(),
            },
            VoiceEvent::InputTranscriptDelta {
                speech: speech(),
                delta: " is nice today, ".to_string(),
            },
            VoiceEvent::InputTranscriptDone {
                speech: speech(),
                text: "The weather is nice today, sunny.".to_string(),
                usage: None,
            },
        ]
    );
}

#[test]
fn the_reply_s_words_come_from_the_channel_it_speaks_in() {
    let words = [
        json!({"type": "response.text.delta", "item_id": "item_a", "delta": "as text"}),
        json!({"type": "response.audio_transcript.delta", "item_id": "item_a", "delta": "as heard"}),
    ];
    for (text_output, expected) in [(false, "as heard"), (true, "as text")] {
        let mut events = QwenEvents::new(text_output);
        assert_eq!(
            translate_all(&mut events, &words),
            vec![VoiceEvent::OutputTranscriptDelta {
                item: Some(ItemId("item_a".to_string())),
                delta: expected.to_string(),
            }],
            "text output {text_output}"
        );
    }
}

#[test]
fn errors_are_classed_as_permanent_or_passing() {
    let class = |code: &str, message: &str| {
        let mut events = QwenEvents::new(/*text_output*/ false);
        match events
            .translate(&json!({"type": "error", "error": {"code": code, "message": message}}))
            .pop()
        {
            Some(VoiceEvent::Error(error)) => error.class,
            other => panic!("not an error: {other:?}"),
        }
    };
    assert_eq!(
        [
            class("InvalidApiKey", "Invalid API-key provided."),
            class("Arrearage", "Insufficient quota"),
            class("Throttling.RateQuota", "Requests rate limit exceeded."),
            class("invalid_request_error", "Unknown function call id: call_9"),
            class("invalid_request_error", "No active response to cancel"),
        ],
        [
            VoiceErrorClass::Permanent,
            VoiceErrorClass::Permanent,
            VoiceErrorClass::Transient,
            VoiceErrorClass::Transient,
            VoiceErrorClass::NothingToInterrupt,
        ]
    );
}

#[test]
fn the_idle_close_is_an_idle_end() {
    let idle = "Your session was closed because no user input was received for 300 seconds.";
    let idle_end = Some(VoiceEvent::Error(VoiceError::new(
        VoiceErrorClass::Idle,
        idle,
    )));

    // In Qwen's error event, and its close frame then says nothing new.
    let mut events = QwenEvents::new(/*text_output*/ false);
    assert_eq!(
        events
            .translate(&json!({"type": "error", "error": {"code": "", "message": idle}}))
            .pop(),
        idle_end
    );
    assert_eq!(events.closed(idle), None);

    // As the close frame's reason alone.
    let mut events = QwenEvents::new(/*text_output*/ false);
    assert_eq!(events.closed(idle), idle_end);

    // Any other close stays a lost connection.
    let mut events = QwenEvents::new(/*text_output*/ false);
    assert_eq!(events.closed("going away"), None);
    assert_eq!(events.closed(""), None);
}

#[test]
fn qwens_idle_message_is_an_idle_end_in_either_form_and_any_case() {
    let idle_end = |message: &str| {
        Some(VoiceEvent::Error(VoiceError::new(
            VoiceErrorClass::Idle,
            message,
        )))
    };
    for message in [
        "Your session was closed because no user input was received for 300 seconds.",
        "YOUR SESSION WAS CLOSED BECAUSE NO USER INPUT WAS RECEIVED FOR 300 SECONDS.",
        "Your session was closed because no response was generated for 300 seconds",
    ] {
        let mut events = QwenEvents::new(/*text_output*/ false);
        assert_eq!(
            events
                .translate(&json!({"type": "error", "error": {"code": "", "message": message}}))
                .pop(),
            idle_end(message),
            "error event: {message}"
        );

        let mut events = QwenEvents::new(/*text_output*/ false);
        assert_eq!(
            events.closed(message),
            idle_end(message),
            "close frame: {message}"
        );
    }
}

#[test]
fn final_tool_snapshot_is_authoritative() {
    let call = json!({"type": "function_call", "id": "item_1", "status": "completed",
        "call_id": "call_1", "name": "clock", "arguments": "{}"});
    let mut events = QwenEvents::new(/*text_output*/ false);
    events.translate(&json!({"type": "response.created", "response": {"id": "r1"}}));
    let translated = events.translate(&json!({"type": "response.done", "response": {
        "id": "r1", "status": "completed", "output": [call]}}));
    assert!(matches!(&translated[0], VoiceEvent::ToolCall { call_id, .. } if call_id == "call_1"));
}

#[test]
fn inconsistent_final_tool_snapshot_executes_no_calls() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    events.translate(&json!({"type": "response.created", "response": {"id": "r1"}}));
    events.translate(
        &json!({"type": "response.function_call_arguments.done", "response_id": "r1",
        "item_id": "item_1", "call_id": "call_1", "name": "clock", "arguments": "{}"}),
    );
    let translated = events.translate(&json!({"type": "response.done", "response": {
        "id": "r1", "status": "completed", "output": []}}));
    assert!(matches!(&translated[0], VoiceEvent::Error(_)));
    assert!(
        !translated
            .iter()
            .any(|event| matches!(event, VoiceEvent::ToolCall { .. }))
    );
}

/// A hand-over needs no arguments, so one without them is released; another tool's call without
/// them is not.
#[test]
fn only_a_call_that_takes_any_arguments_is_released_without_them() {
    for (name, released) in [
        ("delegate", true),
        ("think_deeper", true),
        ("explain_with_drawing", true),
        ("browser_action", true),
        ("schedule", true),
        ("open_app", true),
        ("manage_delegation", true),
        ("clock", false),
    ] {
        let mut events = QwenEvents::new(/*text_output*/ false);
        events.translate(&json!({"type": "response.created", "response": {"id": "r1"}}));
        let translated = events.translate(&json!({"type": "response.done", "response": {
            "id": "r1", "status": "completed", "output": [{"type": "function_call",
                "status": "completed", "id": "item_1", "call_id": "call_1", "name": name}]}}));
        assert_eq!(
            matches!(&translated[0], VoiceEvent::ToolCall { .. }),
            released,
            "{name}"
        );
    }
}

#[test]
fn a_stale_completion_does_not_release_the_current_replys_calls() {
    let mut events = QwenEvents::new(/*text_output*/ false);
    events.translate(&json!({"type": "response.created", "response": {"id": "current"}}));
    events.translate(
        &json!({"type": "response.function_call_arguments.done", "response_id": "current",
        "call_id": "call_1", "name": "clock", "arguments": "{}"}),
    );
    assert!(
        events
            .translate(&json!({"type": "response.done", "response": {
        "id": "old", "status": "completed", "output": []}}))
            .is_empty()
    );
}

#[test]
fn a_session_ends_two_hours_after_it_began() {
    let two_hours = std::time::Duration::from_secs(120 * 60);
    let before = std::time::SystemTime::now();
    let mut events = QwenEvents::new(/*text_output*/ false);
    let after = std::time::SystemTime::now();
    let updated = translate_all(
        &mut events,
        &[json!({"type": "session.updated", "session": {"id": "sess_1"}})],
    );
    let [
        VoiceEvent::SessionUpdated {
            expires_at: Some(expires_at),
            ..
        },
    ] = updated.as_slice()
    else {
        panic!("no end: {updated:?}");
    };
    assert!(before + two_hours <= *expires_at && *expires_at <= after + two_hours);
}
