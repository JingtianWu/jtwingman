use super::*;
use base64::Engine;
use codex_app_server_protocol::ThreadVoiceErrorKind;
use pretty_assertions::assert_eq;
use test_case::test_case;

fn output_events(with_pcm: bool) -> Vec<Value> {
    let mut events = vec![
        session_updated("provider-session"),
        json!({"type":"response.created","response":{"id":"reply"}}),
        json!({"type":"response.content_part.added","response_id":"reply","item_id":"speech","content_index":0,"part":{"type":"audio"}}),
    ];
    if with_pcm {
        events.push(json!({"type":"response.output_audio.delta","response_id":"reply","item_id":"speech","content_index":0,
            "delta":base64::engine::general_purpose::STANDARD.encode(vec![0; 9600])}));
    }
    events
}

fn report(thread_id: &str, session_id: &str, frames: u64, outcome: &str) -> Value {
    json!({"threadId":thread_id,"report":{"voiceSessionId":session_id,"items":[{
        "position":{"replyId":"reply","itemId":"speech","part":0},
        "playedFrames":frames,"outcome":outcome
    }]}})
}

#[test_case(false, true; "typed input")]
#[test_case(true, true; "explicit stop")]
#[test_case(false, false; "cancel before first PCM")]
#[tokio::test]
async fn playback_report_precedes_the_following_control(stop: bool, with_pcm: bool) -> Result<()> {
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![
            output_events(with_pcm),
            vec![json!({"type":"response.done","response":{"id":"reply","status":"cancelled"}})],
            vec![],
            vec![],
            vec![],
        ])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    let session_id = started.voice_session_id.expect("attempt identity");
    if with_pcm {
        let audio = harness.read_voice_event("audio").await?;
        assert_eq!(audio.voice_session_id.as_deref(), Some(session_id.as_str()));
    } else {
        harness.read_voice_event("audioStarted").await?;
    }
    let playback = harness
        .mcp
        .send_request(
            "thread/voice/playback",
            Some(report(
                &harness.thread_id,
                &session_id,
                if with_pcm { 480 } else { 0 },
                "interrupted",
            )),
        )
        .await?;
    // Deliberately do not await the report response: these are consecutive shell writes.
    let following = harness.mcp.send_request(if stop { "thread/voice/stop" } else { "thread/voice/appendText" }, Some(
        if stop { json!({"threadId":harness.thread_id}) }
        else { json!({"threadId":harness.thread_id,"text":"Again.","role":"user","requestResponse":true}) }
    )).await?;
    let _: Value = timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(playback)).await??;
    let _: Value = timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(following)).await??;
    assert_eq!(
        harness.sideband_outbound_request(1).await["type"],
        "response.cancel"
    );
    assert_eq!(
        harness.sideband_outbound_request(2).await,
        json!({
            "type":"conversation.item.truncate","item_id":"speech","content_index":0,
            "audio_end_ms":if with_pcm { 20 } else { 0 },
        })
    );
    if stop {
        let closed = harness.read_voice_event("close").await?;
        assert_eq!(voice_close_reason(&closed), Some("requested"));
        assert_eq!(
            closed.voice_session_id.as_deref(),
            Some(session_id.as_str())
        );
    } else {
        assert_eq!(
            harness.sideband_outbound_request(3).await["type"],
            "conversation.item.create"
        );
        assert_eq!(
            harness.sideband_outbound_request(4).await["type"],
            "response.create"
        );
    }
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn stale_playback_report_cannot_interrupt_the_current_attempt() -> Result<()> {
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![
            output_events(true),
            vec![],
            vec![],
        ])]),
    )
    .await?;
    harness.start_websocket_realtime().await?;
    harness.read_voice_event("audio").await?;
    let request = harness
        .mcp
        .send_request(
            "thread/voice/playback",
            Some(report(&harness.thread_id, "dead-attempt", 480, "failed")),
        )
        .await?;
    let _: Value = timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request)).await??;
    harness
        .append_text(harness.thread_id.clone(), "Context only", false)
        .await?;
    // No cancellation or truncation precedes the context append.
    assert_eq!(
        harness.sideband_outbound_request(1).await["type"],
        "conversation.item.create"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn native_playback_failure_is_visible_and_ends_only_its_session() -> Result<()> {
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![
            output_events(true),
            vec![],
            vec![],
        ])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    let session_id = started.voice_session_id.expect("attempt identity");
    harness.read_voice_event("audio").await?;
    let request = harness
        .mcp
        .send_request(
            "thread/voice/playback",
            Some(report(&harness.thread_id, &session_id, 0, "failed")),
        )
        .await?;
    let _: Value = timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request)).await??;
    let error = harness.read_voice_event("error").await?;
    assert_eq!(voice_error(&error).1, "Audio playback failed");
    assert_eq!(voice_error(&error).0, ThreadVoiceErrorKind::Playback);
    assert_eq!(error.voice_session_id.as_deref(), Some(session_id.as_str()));
    let closed = harness.read_voice_event("close").await?;
    assert_eq!(voice_close_reason(&closed), Some("error"));
    assert_eq!(
        closed.voice_session_id.as_deref(),
        Some(session_id.as_str())
    );
    harness.shutdown().await;
    Ok(())
}

#[test_case("invalid_api_key", ThreadVoiceErrorKind::Permanent; "authentication")]
#[test_case("insufficient_quota", ThreadVoiceErrorKind::Permanent; "quota")]
#[test_case("billing_hard_limit_reached", ThreadVoiceErrorKind::Permanent; "billing")]
#[test_case("server_error", ThreadVoiceErrorKind::Transient; "provider outage")]
#[tokio::test]
async fn provider_error_classification_reaches_the_recovery_owner(
    code: &str,
    kind: ThreadVoiceErrorKind,
) -> Result<()> {
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![vec![
            session_updated("provider"),
            json!({"type":"error","error":{"code":code,"message":"Provider failure"}}),
        ]])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    let error = harness.read_voice_event("error").await?;
    assert_eq!(
        error,
        ThreadVoiceEventNotification {
            thread_id: harness.thread_id.clone(),
            voice_session_id: started.voice_session_id,
            event: ThreadVoiceEvent::Error {
                kind,
                message: "Provider failure".to_string(),
            },
        }
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn transcript_is_saved_without_waiting_for_a_playback_receipt() -> Result<()> {
    let mut events = output_events(true);
    events.push(
        json!({"type":"conversation.item.added","previous_item_id":null,
        "item":{"id":"speech","type":"message","role":"assistant","content":[{"type":"audio"}]}}),
    );
    events.push(json!({"type":"response.output_audio_transcript.done","item_id":"speech","transcript":"Already saved while speaking."}));
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![events])]),
    )
    .await?;
    harness.start_websocket_realtime().await?;
    harness.read_voice_event("transcriptDone").await?;
    let request = harness
        .mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id: harness.thread_id.clone(),
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let page: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request)).await??;
    let transcripts = page
        .data
        .into_iter()
        .filter_map(|entry| match entry {
            ThreadTimelineEntry::Realtime { item, .. } => match item.content {
                ThreadVoiceItemContent::TranscriptSegment { text, .. } => Some(text),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        transcripts,
        vec!["Already saved while speaking.".to_string()]
    );
    harness.shutdown().await;
    Ok(())
}

#[test_case(480, false; "part of the reply was heard")]
#[test_case(0, true; "none of the reply was heard")]
#[tokio::test]
async fn a_press_that_cuts_off_a_reply_leaves_the_words_unanswered_only_if_none_was_heard(
    played_frames: u64,
    answered_by_the_next_release: bool,
) -> Result<()> {
    let cleared = json!({"type": "input_audio_buffer.cleared"});
    let mut reply = output_events(/*with_pcm*/ true);
    reply.remove(0);
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![
            vec![session_updated("provider-session")],
            vec![
                json!({"type": "input_audio_buffer.speech_started", "item_id": "item_user"}),
                json!({"type": "input_audio_buffer.committed", "item_id": "item_user", "previous_item_id": null}),
            ],
            vec![],
            vec![cleared.clone()],
            reply,
            vec![json!({"type":"response.done","response":{"id":"reply","status":"cancelled"}})],
            vec![],
            vec![],
            vec![cleared.clone()],
            vec![],
            vec![cleared],
            vec![],
        ])]),
    )
    .await?;
    let started = harness
        .start_websocket_realtime_in(Some(RealtimeInputMode::PushToTalk))
        .await?;
    let session_id = started.voice_session_id.expect("attempt identity");
    let thread_id = started.thread_id;

    harness
        .voice_turn(thread_id.clone(), RealtimeVoiceTurnAction::Begin)
        .await?;
    harness.append_audio(thread_id.clone()).await?;
    harness
        .voice_turn(thread_id.clone(), RealtimeVoiceTurnAction::End)
        .await?;
    harness.read_voice_event("audio").await?;

    // A new press, as the shell sends it: what played of the reply, then the key.
    let playback = harness
        .mcp
        .send_request(
            "thread/voice/playback",
            Some(report(
                &thread_id,
                &session_id,
                played_frames,
                "interrupted",
            )),
        )
        .await?;
    let press = harness
        .mcp
        .send_thread_realtime_voice_turn_request(ThreadVoiceVoiceTurnParams {
            thread_id: thread_id.clone(),
            action: RealtimeVoiceTurnAction::Begin,
        })
        .await?;
    let _: Value = timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(playback)).await??;
    let _: ThreadVoiceVoiceTurnResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(press)).await??;
    // The press is taken back, then a silent press follows.
    harness
        .voice_turn(thread_id.clone(), RealtimeVoiceTurnAction::Discard)
        .await?;
    harness
        .voice_turn(thread_id.clone(), RealtimeVoiceTurnAction::Begin)
        .await?;
    harness
        .voice_turn(thread_id.clone(), RealtimeVoiceTurnAction::End)
        .await?;

    let mut ended = Vec::new();
    while ended.len() < 3 {
        ended.push(harness.read_voice_event("turnEnded").await?.event);
    }
    assert_eq!(
        ended[2],
        ThreadVoiceEvent::TurnEnded {
            reply_requested: answered_by_the_next_release,
            discarded: false,
        }
    );
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 6).await,
        json!({
            "type":"conversation.item.truncate","item_id":"speech","content_index":0,
            "audio_end_ms": played_frames * 1000 / 24_000,
        })
    );
    if answered_by_the_next_release {
        assert_eq!(
            harness
                .sideband_outbound_request(/*request_index*/ 11)
                .await["type"],
            "response.create"
        );
    } else {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(harness.realtime_server.connections()[0].len(), 11);
    }
    harness.shutdown().await;
    Ok(())
}
