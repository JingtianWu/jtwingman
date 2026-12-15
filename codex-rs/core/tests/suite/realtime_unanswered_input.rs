//! Recovery after a lost connection: what the next connection sends, per row of the recovery
//! case table.

use anyhow::Result;
use base64::Engine;
use codex_app_server_protocol::ThreadTimelineEntry;
use codex_app_server_protocol::ThreadVoiceItemContent;
use codex_protocol::protocol::ConversationAudioParams;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::RealtimeVoiceTurn;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::realtime::RealtimeItemContent;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_protocol::realtime_playback::RealtimePlaybackItem;
use codex_protocol::realtime_playback::RealtimePlaybackOutcome;
use codex_protocol::realtime_playback::RealtimePlaybackReport;
use codex_thread_store::ListTimelineParams;
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;

/// The shared tools these voice tests call.
const VOICE_TOOLS: &[&str] = &["request_user_input", "lookup"];

/// Realtime connections in the order they open; the server's first connection serves the
/// model.
const FIRST: usize = 1;
const SECOND: usize = 2;
const THIRD: usize = 3;

/// `ms` of 24 kHz 16-bit samples whose bytes are all `value`.
fn tone(value: u8, ms: usize) -> Vec<u8> {
    vec![value; ms * 24 * 2]
}

fn session_updated() -> Value {
    json!({"type": "session.updated", "session": {"id": "sess_1", "instructions": "prompt"}})
}

/// Voice detection of a speech item lying between `start_ms` and `end_ms` of the connection's
/// audio.
fn speech(item_id: &str, start_ms: u64, end_ms: u64) -> Vec<Value> {
    vec![
        json!({"type": "input_audio_buffer.speech_started", "item_id": item_id, "audio_start_ms": start_ms}),
        json!({"type": "input_audio_buffer.speech_stopped", "item_id": item_id, "audio_end_ms": end_ms}),
        json!({"type": "input_audio_buffer.committed", "item_id": item_id, "previous_item_id": null}),
    ]
}

fn cleared() -> Value {
    json!({"type": "input_audio_buffer.cleared"})
}

fn created(response_id: &str, request_id: &str) -> Value {
    json!({"type": "response.created",
           "response": {"id": response_id, "metadata": {"request_id": request_id}}})
}

fn done(response_id: &str, status: &str) -> Value {
    json!({"type": "response.done", "response": {"id": response_id, "status": status, "output": []}})
}

fn transcript(item_id: &str, text: &str) -> Value {
    json!({"type": "conversation.item.input_audio_transcription.completed",
           "item_id": item_id, "content_index": 0, "transcript": text})
}

/// The request for a reply to the input named `request_id`.
fn reply_request(request_id: &str) -> Value {
    json!({"type": "response.create", "response": {"metadata": {"request_id": request_id}}})
}

/// Replies to requests the script leaves open, so a connection stays up.
fn quiet(requests: usize) -> Vec<Vec<Value>> {
    vec![Vec::new(); requests]
}

/// The first realtime connection's script, with an opening session update; the connection is
/// lost after its last scripted request.
fn lost_after(requests: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    std::iter::once(vec![session_updated()])
        .chain(requests)
        .collect()
}

/// A connection that stays up after the session update.
fn reconnected(requests: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    std::iter::once(vec![session_updated()])
        .chain(requests)
        .chain(quiet(/*requests*/ 400))
        .collect()
}

async fn request_start(test: &TestCodex, input_mode: RealtimeInputMode) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode,
        }))
        .await?;
    Ok(())
}

async fn start_voice(test: &TestCodex, input_mode: RealtimeInputMode) -> Result<()> {
    request_start(test, input_mode).await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::SessionUpdated { .. },
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    Ok(())
}

async fn start(server: &WebSocketTestServer) -> Result<TestCodex> {
    start_in(server, RealtimeInputMode::PushToTalk).await
}

async fn start_in(
    server: &WebSocketTestServer,
    input_mode: RealtimeInputMode,
) -> Result<TestCodex> {
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS));
    let test = builder.build_with_websocket_server(server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    start_voice(&test, input_mode).await?;
    Ok(test)
}

/// Waits for the connection to end.
async fn lost(test: &TestCodex) {
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationClosed(_) => Some(()),
        _ => None,
    })
    .await;
}

/// The HUD reconnects once the connection ended.
async fn reconnect(test: &TestCodex) -> Result<()> {
    reconnect_in(test, RealtimeInputMode::PushToTalk).await
}

async fn reconnect_in(test: &TestCodex, input_mode: RealtimeInputMode) -> Result<()> {
    lost(test).await;
    start_voice(test, input_mode).await
}

async fn key(test: &TestCodex, action: RealtimeVoiceTurnAction) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationVoiceTurn(action))
        .await?;
    Ok(())
}

async fn say(test: &TestCodex, pcm: &[u8]) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationAudio(ConversationAudioParams {
            frame: RealtimeAudioFrame {
                position: None,
                data: base64::engine::general_purpose::STANDARD.encode(pcm),
                sample_rate: 24_000,
                num_channels: 1,
                samples_per_channel: Some((pcm.len() / 2) as u32),
                item_id: None,
            },
        }))
        .await?;
    Ok(())
}

/// A push-to-talk turn: press, speak, release.
async fn talk(test: &TestCodex, pcm: &[u8]) -> Result<()> {
    key(test, RealtimeVoiceTurnAction::Begin).await?;
    if !pcm.is_empty() {
        say(test, pcm).await?;
    }
    key(test, RealtimeVoiceTurnAction::End).await
}

async fn type_text(test: &TestCodex, text: &str, request_response: bool) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            request_response,
            text: text.to_string(),
            role: ConversationTextRole::User,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    Ok(())
}

/// The native player reports a reply's first frames.
async fn heard(test: &TestCodex, response_id: &str) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationPlayback(RealtimePlaybackReport {
            realtime_session_id: test.session_configured.session_id.to_string(),
            items: vec![RealtimePlaybackItem {
                position: RealtimeAudioPosition {
                    response_id: response_id.to_string(),
                    item_id: "item_reply".to_string(),
                    content_index: 0,
                },
                played_frames: 480,
                outcome: RealtimePlaybackOutcome::Playing,
            }],
        }))
        .await?;
    Ok(())
}

async fn response_created(test: &TestCodex) {
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseCreated(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
}

/// A connection's requests once it has been quiet for a while.
async fn received(server: &WebSocketTestServer, connection: usize) -> Vec<Value> {
    tokio::time::sleep(Duration::from_millis(500)).await;
    server
        .connections()
        .get(connection)
        .into_iter()
        .flatten()
        .map(core_test_support::responses::WebSocketRequest::body_json)
        .collect()
}

fn kinds(requests: &[Value]) -> Vec<&str> {
    requests
        .iter()
        .map(|request| request["type"].as_str().unwrap_or_default())
        .collect()
}

/// Speech audio sent, in order, without the silence that ends each turn.
fn spoken(requests: &[Value]) -> Vec<u8> {
    requests
        .iter()
        .filter(|request| request["type"] == "input_audio_buffer.append")
        .filter_map(|request| {
            base64::engine::general_purpose::STANDARD
                .decode(request["audio"].as_str().unwrap_or_default())
                .ok()
        })
        .filter(|audio| audio.iter().any(|byte| *byte != 0))
        .flatten()
        .collect()
}

fn reply_requests(requests: &[Value]) -> Vec<Value> {
    requests
        .iter()
        .filter(|request| request["type"] == "response.create")
        .cloned()
        .collect()
}

/// Texts of the messages the replay created.
fn replayed_texts(requests: &[Value]) -> Vec<String> {
    requests
        .iter()
        .filter(|request| request["type"] == "conversation.item.create")
        .filter_map(|request| request["item"]["content"][0]["text"].as_str())
        .map(str::to_string)
        .collect()
}

/// The released speech never reached the history and its reply went unheard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unrecorded_speech_whose_reply_went_unheard_is_resent_and_asked_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        kinds(&requests),
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
        ]
    );
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// The speech is in the history; only the reply is asked for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_speech_is_not_resent_and_its_reply_is_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared(), transcript("item_1", "turn on the lights")],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), Vec::<u8>::new());
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] turn on the lights".to_string()]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A turn committed in parts, only the first part recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_unrecorded_part_of_a_turn_is_resent() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 200), speech("item_2", 200, 600)].concat(),
            vec![],
            vec![cleared(), transcript("item_1", "turn on")],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &[tone(1, 200), tone(2, 200), tone(3, 200)].concat()).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), [tone(2, 200), tone(3, 200)].concat());
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// The release was sent but its clear never confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_the_server_never_confirmed_is_resent_and_answered_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![speech("item_1", 0, 200), vec![], vec![]]),
        reconnected(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A press cut the unheard reply, then its own turn was taken back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn words_waiting_for_a_release_keep_waiting_after_reconnecting() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
            vec![done("resp_1", "cancelled")],
            speech("item_2", 1000, 1200),
            vec![],
            vec![cleared()],
        ]),
        reconnected(vec![
            vec![],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    response_created(&test).await;
    key(&test, RealtimeVoiceTurnAction::Begin).await?;
    say(&test, &tone(2, 200)).await?;
    key(&test, RealtimeVoiceTurnAction::Discard).await?;
    reconnect(&test).await?;
    // The words sent again resolve, once their clear is confirmed, without asking for a reply.
    server.wait_for_request(SECOND, /*request_index*/ 4).await;
    assert_eq!(
        reply_requests(&received(&server, SECOND).await),
        Vec::<Value>::new()
    );
    // A silent press answers them once released.
    talk(&test, &[]).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(
        kinds(&requests).last().copied(),
        Some("response.create"),
        "the reply is asked only after the release"
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-2")]);
    server.shutdown().await;
    Ok(())
}

/// A release with no audio leaves no turn behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_release_unresolved_at_the_loss_leaves_no_turn_behind() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![], vec![]]),
        reconnected(vec![speech("item_1", 0, 200), vec![], vec![cleared()]]),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &[]).await?;
    reconnect(&test).await?;
    talk(&test, &tone(1, 200)).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        kinds(&requests),
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
        ]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// Two losses in a row, more than 30 s across two released turns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_turn_keeps_its_own_audio_across_two_losses() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(quiet(/*requests*/ 6)),
        lost_after(Vec::new()),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 16_000)).await?;
    talk(&test, &tone(2, 16_000)).await?;
    lost(&test).await;
    // The second connection is lost while it sends the speech again.
    request_start(&test, RealtimeInputMode::PushToTalk).await?;
    reconnect(&test).await?;

    let requests = received(&server, THIRD).await;
    let expected = [tone(1, 16_000), tone(2, 16_000)].concat();
    // The amount first, so a wrong one fails without diffing seconds of audio.
    assert_eq!(spoken(&requests).len(), expected.len());
    assert!(spoken(&requests) == expected);
    assert_eq!(
        kinds(&requests)
            .iter()
            .filter(|kind| **kind == "input_audio_buffer.clear")
            .count(),
        2
    );
    server.shutdown().await;
    Ok(())
}

/// The hold the shell takes back at the loss.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hold_taken_back_while_reconnecting_is_neither_resent_nor_answered() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![]]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    key(&test, RealtimeVoiceTurnAction::Begin).await?;
    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    key(&test, RealtimeVoiceTurnAction::Discard).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// A stop while reconnecting drops everything unanswered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_reconnecting_drops_what_was_unanswered() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    lost(&test).await;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// Voice off, or a switch away, while reconnecting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_off_while_reconnecting_drops_what_was_unanswered() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    lost(&test).await;
    test.codex.submit(Op::RealtimeConversationClose).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// Y2: the first frame's report arrives after the connection ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_heard_after_the_loss_answers_its_input() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    lost(&test).await;
    heard(&test, "resp_1").await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// Y1: a report for an older reply arrives while newer input awaits its answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_reply_heard_does_not_answer_newer_input() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![],
            // The reply to the speech is created only once the newer text is in.
            vec![created("resp_1", "jt-1")],
            vec![],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::VoiceTurn(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    type_text(&test, "and the kitchen", /*request_response*/ true).await?;
    lost(&test).await;
    heard(&test, "resp_1").await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-2")]);
    server.shutdown().await;
    Ok(())
}

/// Y3: a reply that failed is no answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_reply_is_asked_for_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1"), done("resp_1", "failed")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A reply that completed without audio answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_completed_without_audio_is_not_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1"), done("resp_1", "completed")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// A reply partly heard before the loss; context-only text asks nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_partly_heard_is_not_asked_again_and_context_text_is_only_replayed() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
            vec![],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    response_created(&test).await;
    heard(&test, "resp_1").await?;
    type_text(&test, "for context", /*request_response*/ false).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] for context".to_string()]
    );
    assert_eq!(spoken(&requests), Vec::<u8>::new());
    assert_eq!(reply_requests(&requests), Vec::<Value>::new());
    server.shutdown().await;
    Ok(())
}

/// Typed text whose reply went unheard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_text_whose_reply_went_unheard_is_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![], vec![created("resp_1", "jt-1")]]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    type_text(&test, "what time is it", /*request_response*/ true).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] what time is it".to_string()]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A press cut the typed text's unheard reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_reply_cut_off_by_a_press_is_not_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            vec![],
            vec![created("resp_1", "jt-1")],
            vec![done("resp_1", "cancelled")],
            vec![],
            vec![cleared()],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    type_text(&test, "what time is it", /*request_response*/ true).await?;
    response_created(&test).await;
    talk(&test, &[]).await?;
    reconnect(&test).await?;

    assert_eq!(
        reply_requests(&received(&server, SECOND).await),
        Vec::<Value>::new()
    );
    server.shutdown().await;
    Ok(())
}

/// Stopped text, then speech, then a loss before the speech's transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopped_text_is_never_answered_while_later_speech_is() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            vec![],
            vec![created("resp_1", "jt-1")],
            vec![done("resp_1", "cancelled")],
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    type_text(&test, "what time is it", /*request_response*/ true).await?;
    response_created(&test).await;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-2")]);
    server.shutdown().await;
    Ok(())
}

/// The turn detection a session update sets.
fn turn_detection(request: &Value) -> Value {
    request["session"]["audio"]["input"]["turn_detection"].clone()
}

fn detection(automatic: bool) -> Value {
    json!({"type": "server_vad", "interrupt_response": automatic, "create_response": automatic,
           "silence_duration_ms": 500})
}

fn server_reply(response_id: &str) -> Value {
    json!({"type": "response.created", "response": {"id": response_id}})
}

/// Always listening, speech in progress at the loss.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speech_in_progress_is_resent_as_a_turn_then_always_listening_resumes() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![
            json!({"type": "input_audio_buffer.speech_started",
                                     "item_id": "item_1", "audio_start_ms": 0}),
        ]]),
        reconnected(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    // The server does not answer the resent speech by itself.
    assert_eq!(turn_detection(&requests[0]), detection(/*automatic*/ false));
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    let last = requests.last().cloned().unwrap_or_default();
    assert_eq!(turn_detection(&last), detection(/*automatic*/ true));
    server.shutdown().await;
    Ok(())
}

/// Always listening, committed speech missing from the history, its reply unheard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_speech_missing_from_history_is_resent_and_answered_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 200), vec![server_reply("resp_1")]].concat(),
        ]),
        // Lost again once always listening is back, the reply still unheard.
        lost_after(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;
    reconnect_in(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(turn_detection(&requests[0]), detection(/*automatic*/ false));
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    let last = requests.last().cloned().unwrap_or_default();
    assert_eq!(turn_detection(&last), detection(/*automatic*/ true));
    let requests = received(&server, THIRD).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// Always listening, the speech is in the history, its reply unheard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_always_listening_speech_is_only_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [
                speech("item_1", 0, 200),
                vec![
                    transcript("item_1", "what time is it"),
                    server_reply("resp_1"),
                ],
            ]
            .concat(),
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(turn_detection(&requests[0]), detection(/*automatic*/ true));
    assert_eq!(spoken(&requests), Vec::<u8>::new());
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] what time is it".to_string()]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// Always listening, the server's reply was heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_heard_reply_the_server_made_answers_the_speech() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 200), vec![server_reply("resp_1")]].concat(),
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    heard(&test, "resp_1").await?;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    assert_eq!(
        kinds(&received(&server, SECOND).await),
        vec!["session.update"]
    );
    server.shutdown().await;
    Ok(())
}

/// Always listening, a stop while reconnecting drops what was committed and
/// unanswered, while the speech in progress goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_reconnecting_keeps_speech_in_progress() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![
            json!({"type": "input_audio_buffer.speech_started",
                                     "item_id": "item_1", "audio_start_ms": 0}),
        ]]),
        reconnected(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    // Sent again as a turn the server does not answer by itself, then answered once it resolves.
    assert_eq!(turn_detection(&requests[0]), detection(/*automatic*/ false));
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    let last = requests.last().cloned().unwrap_or_default();
    assert_eq!(turn_detection(&last), detection(/*automatic*/ true));
    server.shutdown().await;
    Ok(())
}

/// Y4: a reply nobody heard stays in the saved conversation and the HUD, not in the replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_nobody_heard_is_left_out_of_the_replay_only() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let reply = "It is noon.";
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared(), transcript("item_1", "what time is it")],
            vec![
                created("resp_1", "jt-1"),
                json!({"type": "conversation.item.added", "previous_item_id": "item_1",
                       "item": {"id": "item_r1", "type": "message", "role": "assistant"}}),
                json!({"type": "response.content_part.added", "response_id": "resp_1",
                       "item_id": "item_r1", "content_index": 0, "part": {"type": "audio"}}),
                json!({"type": "response.output_audio_transcript.delta", "response_id": "resp_1",
                       "item_id": "item_r1", "delta": reply}),
                json!({"type": "response.output_audio_transcript.done", "response_id": "resp_1",
                       "item_id": "item_r1", "transcript": reply}),
                json!({"type": "conversation.item.done",
                       "item": {"id": "item_r1", "type": "message", "role": "assistant"}}),
            ],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    // The history JT keeps, which the saved timeline reads.
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_history_mode(ThreadHistoryMode::Paginated);
    let test = builder.build_with_websocket_server(&server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    talk(&test, &tone(1, 200)).await?;
    // The HUD shows the reply.
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::HistoryItemCompleted(item),
            ..
        }) => matches!(&item.content, RealtimeItemContent::TranscriptSegment { text, .. }
            if text == reply)
        .then_some(()),
        _ => None,
    })
    .await;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] what time is it".to_string()]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    test.thread_store
        .flush_thread(test.session_configured.thread_id)
        .await?;
    let saved = test
        .thread_store
        .list_timeline(ListTimelineParams {
            thread_id: test.session_configured.thread_id,
            cursor: None,
            page_size: 100,
        })
        .await?
        .items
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
        saved,
        vec!["what time is it".to_string(), reply.to_string()]
    );
    server.shutdown().await;
    Ok(())
}

/// A voice session whose model asks the user a question, a tool call only the user's answer
/// completes; the realtime connections are the websocket server's only ones.
async fn start_with_question(ws: &WebSocketTestServer) -> Result<TestCodex> {
    let api = start_mock_server().await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                config.experimental_request_user_input_enabled = true;
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;
    Ok(test)
}

/// The reply to typed text: only a tool call asking the user a question.
fn question_reply() -> Vec<Value> {
    question_reply_as("question_1", "resp_1", "jt-1")
}

fn question_reply_as(call_id: &str, response_id: &str, request_id: &str) -> Vec<Value> {
    let call = json!({"type": "function_call", "status": "completed",
                      "id": format!("item_{call_id}"),
                      "call_id": call_id, "name": "request_user_input",
                      "arguments": json!({"questions": [{"id": "color", "header": "Color",
                          "question": "Which color?", "options": [
                              {"label": "Blue", "description": "Use blue."},
                              {"label": "Green", "description": "Use green."}]}]}).to_string()});
    vec![
        created(response_id, request_id),
        json!({"type": "response.output_item.done", "item": call}),
        json!({"type": "response.done",
               "response": {"id": response_id, "status": "completed", "output": [call]}}),
    ]
}

async fn ask_question(test: &TestCodex) -> Result<String> {
    type_text(test, "pick a color", /*request_response*/ true).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    Ok(request.turn_id)
}

/// Asks the question on a connection lost right after it; the question and the loss arrive in
/// either order.
async fn ask_question_then_lose(test: &TestCodex) -> Result<String> {
    type_text(test, "pick a color", /*request_response*/ true).await?;
    let (mut question, mut lost) = (None, false);
    while question.is_none() || !lost {
        match test.codex.next_event().await?.msg {
            EventMsg::RequestUserInput(request) => question = Some(request.turn_id),
            EventMsg::RealtimeConversationClosed(_) => lost = true,
            _ => {}
        }
    }
    Ok(question.unwrap_or_default())
}

async fn answer_question(test: &TestCodex, turn_id: String) -> Result<()> {
    test.codex
        .submit(Op::UserInputAnswer {
            id: turn_id,
            response: serde_json::from_value(json!({"answers": {"color": {"answers": ["Blue"]}}}))?,
        })
        .await?;
    Ok(())
}

fn tool_results(requests: &[Value]) -> usize {
    requests
        .iter()
        .filter(|request| request["item"]["type"] == "function_call_output")
        .count()
}

/// Outcome notes of tools an earlier connection ran: labelled data, never a tool result.
fn outcome_notes(requests: &[Value]) -> usize {
    requests
        .iter()
        .filter(|request| {
            request["item"]["type"] == "message"
                && request["item"]["role"] == "system"
                && request["item"]["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| {
                        text.contains("A tool's outcome")
                            && text.contains("[done] request_user_input")
                    })
        })
        .count()
}

/// The tool finished before the loss; its continuation went unheard. The next connection gets
/// its outcome as a note, never the call, and the reply is asked again with the note in view;
/// the tool does not run twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_finished_before_the_loss_is_noted_and_its_reply_asked_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![
        lost_after(vec![
            vec![],
            question_reply(),
            vec![],
            vec![],
            vec![created("resp_2", "jt-1")],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    let question = ask_question(&test).await?;
    answer_question(&test, question).await?;
    reconnect(&test).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    // No call is replayed: each result reaches the new session as its outcome note.
    assert_eq!((tool_results(&requests), outcome_notes(&requests)), (0, 1));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    // The note is in view before the reply is asked again.
    let note = requests
        .iter()
        .position(|request| outcome_notes(std::slice::from_ref(request)) == 1);
    let reply = requests
        .iter()
        .position(|request| request["type"] == "response.create");
    assert!(
        matches!((note, reply), (Some(note), Some(reply)) if note < reply),
        "{note:?} {reply:?}"
    );
    // The tool does not run again.
    let mut questions = 0;
    while let Ok(Ok(event)) =
        tokio::time::timeout(Duration::from_millis(300), test.codex.next_event()).await
    {
        if matches!(event.msg, EventMsg::RequestUserInput(_)) {
            questions += 1;
        }
    }
    assert_eq!(questions, 0, "the tool ran again");
    ws.shutdown().await;
    Ok(())
}

/// The tool finishes while JT reconnects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_finished_while_reconnecting_continues_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![
        lost_after(vec![vec![], question_reply()]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    let question = ask_question_then_lose(&test).await?;
    answer_question(&test, question).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    // No call is replayed: each result reaches the new session as its outcome note.
    assert_eq!((tool_results(&requests), outcome_notes(&requests)), (0, 1));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    ws.shutdown().await;
    Ok(())
}

/// The tool finishes after JT reconnected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_finished_after_reconnecting_continues_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![
        lost_after(vec![vec![], question_reply()]),
        // After the replay of the text and the call: a reply asked there would finish, and the
        // continuation would then be asked for as well.
        reconnected(vec![
            vec![],
            vec![],
            vec![created("resp_2", "jt-1"), done("resp_2", "completed")],
        ]),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    let question = ask_question_then_lose(&test).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;
    answer_question(&test, question).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    // No call is replayed: each result reaches the new session as its outcome note.
    assert_eq!((tool_results(&requests), outcome_notes(&requests)), (0, 1));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    ws.shutdown().await;
    Ok(())
}

/// A stop while the tool runs; its result arrives later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_result_after_a_stop_restarts_no_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![
        lost_after(vec![vec![], question_reply()]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    let question = ask_question_then_lose(&test).await?;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    answer_question(&test, question).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    assert_eq!(
        reply_requests(&received(&ws, /*connection*/ 1).await),
        Vec::<Value>::new()
    );
    ws.shutdown().await;
    Ok(())
}

/// A second loss before the resent speech resolved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resent_speech_survives_a_second_loss() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        lost_after(Vec::new()),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    lost(&test).await;
    // The second connection is lost while it sends the speech again.
    request_start(&test, RealtimeInputMode::PushToTalk).await?;
    reconnect(&test).await?;

    let requests = received(&server, THIRD).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A silent release answers the waiting words even when the loss comes before its
/// clear is confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_release_lost_before_its_confirmation_answers_the_waiting_words() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
            vec![done("resp_1", "cancelled")],
            vec![],
            vec![],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    response_created(&test).await;
    talk(&test, &[]).await?;
    reconnect(&test).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-2")]);
    server.shutdown().await;
    Ok(())
}

/// Always listening sends again at most the latest 30 s across its commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_listening_resends_the_latest_30_seconds_across_commits() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 20_000), vec![server_reply("resp_1")]].concat(),
            [
                speech("item_2", 20_000, 40_000),
                vec![server_reply("resp_2")],
            ]
            .concat(),
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 20_000)).await?;
    // The first commit is in before the next speech.
    response_created(&test).await;
    say(&test, &tone(2, 20_000)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    let expected = [tone(1, 10_000), tone(2, 20_000)].concat();
    // The amount first, so a wrong one fails without diffing seconds of audio.
    assert_eq!(spoken(&requests).len(), expected.len());
    assert!(spoken(&requests) == expected);
    server.shutdown().await;
    Ok(())
}

/// A stop after a tool's result is queued; its continuation never follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_tool_continuation_is_dropped_by_a_stop() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![reconnected(vec![
        vec![],
        question_reply(),
        vec![],
        vec![],
        vec![],
        vec![cleared()],
    ])])
    .await;
    let test = start_with_question(&ws).await?;

    let question = ask_question(&test).await?;
    // The key is down, so the result's continuation waits for the turn.
    key(&test, RealtimeVoiceTurnAction::Begin).await?;
    answer_question(&test, question).await?;
    ws.wait_for_request(/*connection_index*/ 0, /*request_index*/ 4)
        .await;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    key(&test, RealtimeVoiceTurnAction::Discard).await?;

    let requests = received(&ws, /*connection*/ 0).await;
    assert_eq!(tool_results(&requests), 1);
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    ws.shutdown().await;
    Ok(())
}

/// A press cut the reply that called the tool; its result is kept for the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_continuation_waits_for_the_release_when_a_press_cut_its_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![reconnected(vec![
        speech("item_1", 0, 200),
        vec![],
        vec![cleared()],
        question_reply(),
        vec![],
        vec![],
        vec![],
        vec![cleared()],
        vec![],
        vec![cleared()],
    ])])
    .await;
    let test = start_with_question(&ws).await?;

    talk(&test, &tone(1, 200)).await?;
    let question = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.turn_id.clone()),
        _ => None,
    })
    .await;
    key(&test, RealtimeVoiceTurnAction::Begin).await?;
    answer_question(&test, question).await?;
    ws.wait_for_request(/*connection_index*/ 0, /*request_index*/ 6)
        .await;
    key(&test, RealtimeVoiceTurnAction::Discard).await?;
    // The discarded turn resolves, with no reply for the result.
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload:
                RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
                    discarded: true, ..
                }),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    talk(&test, &[]).await?;

    let requests = received(&ws, /*connection*/ 0).await;
    assert_eq!(
        reply_requests(&requests),
        vec![reply_request("jt-1"), reply_request("jt-2")]
    );
    ws.shutdown().await;
    Ok(())
}

/// Speech missing from the history and a tool result held while JT reconnected; the
/// continuation follows the speech sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_tool_result_is_continued_after_the_resent_speech() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            question_reply(),
        ]),
        // The replay (the call and, when recorded by then, its result), the resent turn, and
        // the confirmation of its clear.
        reconnected(vec![
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    talk(&test, &tone(1, 200)).await?;
    let question = {
        let (mut question, mut lost) = (None, false);
        while question.is_none() || !lost {
            match test.codex.next_event().await?.msg {
                EventMsg::RequestUserInput(request) => question = Some(request.turn_id),
                EventMsg::RealtimeConversationClosed(_) => lost = true,
                _ => {}
            }
        }
        question.unwrap_or_default()
    };
    answer_question(&test, question).await?;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    let clear = kinds(&requests)
        .iter()
        .position(|kind| *kind == "input_audio_buffer.clear");
    let create = kinds(&requests)
        .iter()
        .position(|kind| *kind == "response.create");
    assert_eq!(spoken(&requests), tone(1, 200));
    assert!(clear < create, "the continuation follows the resent speech");
    ws.shutdown().await;
    Ok(())
}

/// Two tool calls span the reconnect; their continuation is asked once, after both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_calls_spanning_a_reconnect_continue_once_after_all_results() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let calls = ["question_1", "question_2"].map(|call_id| {
        json!({"type": "function_call", "status": "completed", "id": format!("item_{call_id}"),
               "call_id": call_id, "name": "request_user_input",
               "arguments": json!({"questions": [{"id": "color", "header": "Color",
                   "question": "Which color?", "options": [
                       {"label": "Blue", "description": "Use blue."},
                       {"label": "Green", "description": "Use green."}]}]}).to_string()})
    });
    let mut reply = vec![created("resp_1", "jt-1")];
    reply.extend(
        calls
            .iter()
            .map(|call| json!({"type": "response.output_item.done", "item": call})),
    );
    reply.push(json!({"type": "response.done",
                      "response": {"id": "resp_1", "status": "completed", "output": calls}}));
    // Every request of the new connection is answered by a finished reply, so a continuation
    // asked too early is followed by another.
    let finished = vec![created("resp_2", "jt-1"), done("resp_2", "completed")];
    let ws = start_websocket_server(vec![
        lost_after(vec![vec![], reply]),
        std::iter::once(vec![session_updated()])
            .chain(std::iter::repeat_n(finished, 30))
            .collect(),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    // The questions come one at a time: the first is answered while JT reconnects.
    let first = ask_question_then_lose(&test).await?;
    answer_question(&test, first).await?;
    let second = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.turn_id.clone()),
        _ => None,
    })
    .await;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;
    received(&ws, /*connection*/ 1).await;
    answer_question(&test, second).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    // No call is replayed: each result reaches the new session as its outcome note.
    assert_eq!((tool_results(&requests), outcome_notes(&requests)), (0, 2));
    assert_eq!(reply_requests(&requests).len(), 1);
    ws.shutdown().await;
    Ok(())
}

/// Two tool calls both finish while JT reconnects; one continuation follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_results_held_together_continue_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let calls = ["question_1", "question_2"].map(|call_id| {
        json!({"type": "function_call", "status": "completed", "id": format!("item_{call_id}"),
               "call_id": call_id, "name": "request_user_input",
               "arguments": json!({"questions": [{"id": "color", "header": "Color",
                   "question": "Which color?", "options": [
                       {"label": "Blue", "description": "Use blue."},
                       {"label": "Green", "description": "Use green."}]}]}).to_string()})
    });
    let mut reply = vec![created("resp_1", "jt-1")];
    reply.extend(
        calls
            .iter()
            .map(|call| json!({"type": "response.output_item.done", "item": call})),
    );
    reply.push(json!({"type": "response.done",
                      "response": {"id": "resp_1", "status": "completed", "output": calls}}));
    // Every request of the new connection is answered by a finished reply, so a second
    // continuation would follow the first.
    let finished = vec![created("resp_2", "jt-1"), done("resp_2", "completed")];
    let ws = start_websocket_server(vec![
        lost_after(vec![vec![], reply]),
        std::iter::once(vec![session_updated()])
            .chain(std::iter::repeat_n(finished, 30))
            .collect(),
    ])
    .await;
    let test = start_with_question(&ws).await?;

    let first = ask_question_then_lose(&test).await?;
    answer_question(&test, first).await?;
    let second = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.turn_id.clone()),
        _ => None,
    })
    .await;
    answer_question(&test, second).await?;
    // Both results are recorded before JT is back.
    tokio::time::sleep(Duration::from_millis(500)).await;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&ws, /*connection*/ 1).await;
    // No call is replayed: each result reaches the new session as its outcome note.
    assert_eq!((tool_results(&requests), outcome_notes(&requests)), (0, 2));
    assert_eq!(reply_requests(&requests).len(), 1);
    ws.shutdown().await;
    Ok(())
}

/// Lost again while always listening is restored, with new speech since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_listening_caps_resent_and_new_speech_together() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 20_000), vec![server_reply("resp_1")]].concat(),
        ]),
        // The resend (200 frames, the flush and the clear) and the reask; the new speech waits
        // in the ledger for always listening, which this connection never gets back to.
        lost_after(quiet(/*requests*/ 203)),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 20_000)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;
    say(&test, &tone(2, 20_000)).await?;
    reconnect_in(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, THIRD).await;
    let expected = [tone(1, 10_000), tone(2, 20_000)].concat();
    // The amount first, so a wrong one fails without diffing seconds of audio.
    assert_eq!(spoken(&requests).len(), expected.len());
    assert!(spoken(&requests) == expected);
    server.shutdown().await;
    Ok(())
}

/// Realtime events published until the stream stays quiet.
async fn published_until_quiet(test: &TestCodex) -> Vec<RealtimeEvent> {
    let mut published = Vec::new();
    let collect = async {
        while let Ok(event) = test.codex.next_event().await {
            if let EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                payload,
                ..
            }) = event.msg
            {
                published.push(payload);
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), collect).await;
    published
}

/// Speech sent again is invisible to clients as a turn: a press and release while it resolves
/// is the only turn they see end, and the resent speech's transcript still reaches them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resent_turn_ends_without_reaching_clients() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![created("resp_1", "jt-1")],
        ]),
        // The resend, its clear, the reask, then a press (its cancel) and release; both clears
        // are confirmed only after the release.
        reconnected(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![
                cleared(),
                transcript("item_2", "turn on the lights"),
                cleared(),
            ],
        ]),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    reconnect(&test).await?;
    // Pressed once the reply is asked again, before the resent speech resolves.
    server.wait_for_request(SECOND, /*request_index*/ 5).await;
    talk(&test, &[]).await?;

    let published = published_until_quiet(&test).await;
    let ended = published
        .iter()
        .filter(|event| matches!(event, RealtimeEvent::VoiceTurn(turn) if *turn != RealtimeVoiceTurn::Started))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        ended,
        vec![RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
            reply_requested: true,
            discarded: false
        })]
    );
    assert!(published.iter().any(|event| matches!(
        event,
        RealtimeEvent::InputTranscriptDone(done)
            if done.text == "turn on the lights" && done.item_id.as_deref() == Some("item_2")
    )));
    server.shutdown().await;
    Ok(())
}

/// Y4: a start replacing a connection that has not closed yet still leaves the reply nobody
/// heard out of its replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_replacing_a_live_connection_leaves_the_unheard_reply_out() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let reply = "It is noon.";
    let server = start_websocket_server(vec![
        vec![],
        reconnected(vec![
            speech("item_1", 0, 200),
            vec![],
            vec![cleared(), transcript("item_1", "what time is it")],
            vec![
                created("resp_1", "jt-1"),
                json!({"type": "conversation.item.added", "previous_item_id": "item_1",
                       "item": {"id": "item_r1", "type": "message", "role": "assistant"}}),
                json!({"type": "response.content_part.added", "response_id": "resp_1",
                       "item_id": "item_r1", "content_index": 0, "part": {"type": "audio"}}),
                json!({"type": "response.output_audio_transcript.done", "response_id": "resp_1",
                       "item_id": "item_r1", "transcript": reply}),
                json!({"type": "conversation.item.done",
                       "item": {"id": "item_r1", "type": "message", "role": "assistant"}}),
            ],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start(&server).await?;

    talk(&test, &tone(1, 200)).await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ConversationItemDone { .. },
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    // The first connection is still up, as when the HUD retries on an error before the close.
    request_start(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(
        replayed_texts(&requests),
        vec!["[USER] what time is it".to_string()]
    );
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A stop while a tool runs; its result closes the call as context with no reply, and a
/// later tool on the same connection is still continued.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_stopped_mid_run_blocks_no_later_tool_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![reconnected(vec![
        vec![],
        question_reply(),
        vec![],
        vec![],
        vec![],
        question_reply_as("question_2", "resp_2", "jt-2"),
        vec![],
        vec![],
    ])])
    .await;
    let test = start_with_question(&ws).await?;

    let first = ask_question(&test).await?;
    key(&test, RealtimeVoiceTurnAction::Stop).await?;
    answer_question(&test, first).await?;
    // The stopped tool's result reaches the connection, with no reply after it.
    ws.wait_for_request(/*connection_index*/ 0, /*request_index*/ 4)
        .await;
    let second = ask_question(&test).await?;
    answer_question(&test, second).await?;

    let requests = received(&ws, /*connection*/ 0).await;
    assert_eq!(tool_results(&requests), 2);
    assert_eq!(
        reply_requests(&requests),
        vec![
            reply_request("jt-1"),
            reply_request("jt-2"),
            reply_request("jt-2")
        ]
    );
    ws.shutdown().await;
    Ok(())
}

/// Speech sent again is nobody speaking now: its voice detection never reaches clients.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resent_speech_boundaries_never_reach_clients() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![
            json!({"type": "input_audio_buffer.speech_started",
                                     "item_id": "item_1", "audio_start_ms": 0}),
        ]]),
        reconnected(vec![
            speech("item_2", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let published = published_until_quiet(&test).await;
    assert!(
        published
            .iter()
            .any(|event| matches!(event, RealtimeEvent::InputAudioCommitted { .. })),
        "the resent speech was judged"
    );
    assert!(!published.iter().any(|event| matches!(
        event,
        RealtimeEvent::InputAudioSpeechStarted(_) | RealtimeEvent::InputAudioSpeechStopped(_)
    )));
    server.shutdown().await;
    Ok(())
}

async fn choose_mode(test: &TestCodex, input_mode: RealtimeInputMode) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationInputMode(input_mode))
        .await?;
    Ok(())
}

/// A mode change keeps unanswered input: a reply requested behind an active response is still
/// asked for once that response ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_change_keeps_a_deferred_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        reconnected(vec![
            vec![],
            vec![created("resp_1", "jt-1")],
            vec![],
            speech("item_1", 0, 200),
            vec![],
            vec![cleared()],
            vec![done("resp_1", "cancelled")],
        ]),
    ])
    .await;
    let test = start(&server).await?;

    type_text(&test, "what time is it", /*request_response*/ true).await?;
    response_created(&test).await;
    // A press cuts the typed reply; the release asks for one behind it.
    talk(&test, &tone(1, 200)).await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended { .. }),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    choose_mode(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, FIRST).await;
    assert_eq!(
        reply_requests(&requests),
        vec![reply_request("jt-1"), reply_request("jt-2")]
    );
    server.shutdown().await;
    Ok(())
}

/// A mode chosen while JT reconnects: leaving always listening drops its speech in progress,
/// while the committed speech still unanswered is sent again and asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_always_listening_while_reconnecting_keeps_unanswered_speech() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 200), vec![server_reply("resp_1")]].concat(),
            vec![json!({"type": "input_audio_buffer.speech_started",
                        "item_id": "item_2", "audio_start_ms": 200})],
        ]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    response_created(&test).await;
    say(&test, &tone(2, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::PushToTalk).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// Always listening keeps what the user says while JT reconnects and sends it once back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speech_while_reconnecting_is_sent_once_back() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![]]),
        reconnected(Vec::new()),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    say(&test, &tone(2, 200)).await?;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, SECOND).await;
    assert_eq!(spoken(&requests), [tone(1, 200), tone(2, 200)].concat());
    server.shutdown().await;
    Ok(())
}

/// New speech right after an always-listening reconnect follows the resend: it reaches the
/// server once always listening is back, so the server answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speech_right_after_reconnecting_waits_for_always_listening() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![
            [speech("item_1", 0, 200), vec![server_reply("resp_1")]].concat(),
        ]),
        // The resent turn (two frames, its flush and clear), then the reask, which confirms the
        // clear.
        reconnected(vec![vec![], vec![], vec![], vec![], vec![cleared()]]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    lost(&test).await;
    start_voice(&test, RealtimeInputMode::AlwaysListening).await?;
    say(&test, &tone(3, 200)).await?;

    let requests = received(&server, SECOND).await;
    let restored = requests
        .iter()
        .rposition(|request| turn_detection(request) == detection(/*automatic*/ true));
    let new_speech = requests.iter().position(|request| {
        request["type"] == "input_audio_buffer.append"
            && request["audio"] == base64::engine::general_purpose::STANDARD.encode(tone(3, 200))
    });
    assert!(
        restored.is_some() && new_speech > restored,
        "{:?}",
        kinds(&requests)
    );
    server.shutdown().await;
    Ok(())
}

/// Choosing push to talk while resent speech is judged drops the audio held for always
/// listening, and later speech is sent as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn choosing_push_to_talk_during_replay_releases_later_microphone_input() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![]]),
        reconnected(vec![
            vec![],
            vec![],
            vec![],
            vec![],
            vec![cleared()],
            speech("item_new", 1000, 1200),
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    reconnect_in(&test, RealtimeInputMode::AlwaysListening).await?;
    server.wait_for_request(SECOND, /*request_index*/ 4).await;
    // These always-listening frames wait for replay; choosing push to talk takes them back.
    say(&test, &tone(2, 200)).await?;
    choose_mode(&test, RealtimeInputMode::PushToTalk).await?;
    // A context item orders the server's clear acknowledgement after the mode change.
    type_text(&test, "mode changed", /*request_response*/ false).await?;
    wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::InputAudioCleared,
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    talk(&test, &tone(3, 200)).await?;

    let requests = received(&server, SECOND).await;
    let expected = [tone(1, 200), tone(3, 200)].concat();
    assert_eq!(spoken(&requests).len(), expected.len());
    assert!(spoken(&requests) == expected);
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    server.shutdown().await;
    Ok(())
}

/// A second loss before resent speech is judged: the next connection sends it again without
/// automatic replies, then returns to always listening.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_loss_during_replay_keeps_automatic_replies_disabled() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        lost_after(vec![vec![]]),
        // The replay's clear is never acknowledged, and no new speech arrives.
        lost_after(quiet(/*requests*/ 4)),
        reconnected(vec![
            speech("item_3", 0, 200),
            vec![],
            vec![],
            vec![cleared()],
        ]),
    ])
    .await;
    let test = start_in(&server, RealtimeInputMode::AlwaysListening).await?;

    say(&test, &tone(1, 200)).await?;
    reconnect_in(&test, RealtimeInputMode::AlwaysListening).await?;
    reconnect_in(&test, RealtimeInputMode::AlwaysListening).await?;

    let requests = received(&server, THIRD).await;
    assert_eq!(turn_detection(&requests[0]), detection(/*automatic*/ false));
    assert_eq!(spoken(&requests), tone(1, 200));
    assert_eq!(reply_requests(&requests), vec![reply_request("jt-1")]);
    assert_eq!(
        turn_detection(&requests.last().cloned().unwrap_or_default()),
        detection(/*automatic*/ true)
    );
    server.shutdown().await;
    Ok(())
}
