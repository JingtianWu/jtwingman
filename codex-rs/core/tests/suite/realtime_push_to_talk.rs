use anyhow::Result;
use base64::Engine;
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
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use tokio::time::timeout;

/// The shared tools these voice tests call.
const VOICE_TOOLS: &[&str] = &["lookup"];

/// The realtime connection is the server's second one; the first serves the model.
const REALTIME: usize = 1;

fn session_updated() -> Value {
    json!({"type": "session.updated", "session": {"id": "sess_1", "instructions": "backend prompt"}})
}

fn speech_started(item_id: &str) -> Value {
    json!({"type": "input_audio_buffer.speech_started", "item_id": item_id, "audio_start_ms": 0})
}

fn committed(item_id: &str) -> Value {
    json!({"type": "input_audio_buffer.committed", "item_id": item_id, "previous_item_id": null})
}

fn cleared() -> Value {
    json!({"type": "input_audio_buffer.cleared"})
}

async fn start(server: &WebSocketTestServer, input_mode: RealtimeInputMode) -> Result<TestCodex> {
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS));
    let test = builder.build_with_websocket_server(server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::SessionUpdated { .. },
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    Ok(test)
}

async fn voice_turn(test: &TestCodex, action: RealtimeVoiceTurnAction) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationVoiceTurn(action))
        .await?;
    Ok(())
}

async fn speak(test: &TestCodex) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationAudio(ConversationAudioParams {
            frame: RealtimeAudioFrame {
                position: None,
                data: "AQID".to_string(),
                sample_rate: 24000,
                num_channels: 1,
                samples_per_channel: Some(1),
                item_id: None,
            },
        }))
        .await?;
    Ok(())
}

async fn turn_ended(test: &TestCodex) -> RealtimeVoiceTurn {
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::VoiceTurn(turn @ RealtimeVoiceTurn::Ended { .. }),
            ..
        }) => Some(turn.clone()),
        _ => None,
    })
    .await
}

async fn request(server: &WebSocketTestServer, index: usize) -> Value {
    timeout(
        Duration::from_secs(5),
        server.wait_for_request(REALTIME, index),
    )
    .await
    .expect("realtime request")
    .body_json()
}

/// The realtime requests after a quiet period, to show nothing further was sent.
async fn settled_request_types(server: &WebSocketTestServer) -> Vec<String> {
    tokio::time::sleep(Duration::from_millis(300)).await;
    server.connections()[REALTIME]
        .iter()
        .map(|request| {
            request.body_json()["type"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

async fn type_with_reply(test: &TestCodex, text: &str) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            request_response: true,
            text: text.to_string(),
            role: ConversationTextRole::User,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    Ok(())
}

/// Realtime events published until the stream stays quiet.
async fn published_until_quiet(test: &TestCodex) -> Vec<RealtimeEvent> {
    let mut published = Vec::new();
    let collect = async {
        loop {
            let event = test.codex.next_event().await.expect("event stream");
            if let EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                payload,
                ..
            }) = event.msg
            {
                published.push(payload);
            }
        }
    };
    let _ = timeout(Duration::from_secs(2), collect).await;
    published
}

fn transcript_done(item_id: &str, transcript: &str) -> Value {
    json!({"type": "conversation.item.input_audio_transcription.completed",
           "item_id": item_id, "content_index": 0, "transcript": transcript})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_sends_the_turn_then_flush_then_clear_and_replies_to_heard_speech() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![cleared()],
            vec![],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    // Push to talk keeps the same voice detection but never replies by itself.
    assert_eq!(
        request(&server, /*index*/ 0).await["session"]["audio"]["input"]["turn_detection"],
        json!({"type": "server_vad", "interrupt_response": false, "create_response": false, "silence_duration_ms": 500})
    );

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;

    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: true,
            discarded: false
        }
    );
    let spoken = request(&server, /*index*/ 1).await;
    assert_eq!(spoken["type"], "input_audio_buffer.append");
    assert_eq!(spoken["audio"], "AQID");
    // Silence longer than the 500 ms silence window closes speech still open at release.
    let flush = request(&server, /*index*/ 2).await;
    assert_eq!(flush["type"], "input_audio_buffer.append");
    let flush = base64::engine::general_purpose::STANDARD
        .decode(flush["audio"].as_str().unwrap_or_default())?;
    assert_eq!(flush.len(), 24_000 * 800 / 1000 * 2);
    assert!(flush.iter().all(|byte| *byte == 0));
    assert_eq!(
        request(&server, /*index*/ 3).await["type"],
        "input_audio_buffer.clear"
    );
    assert_eq!(
        request(&server, /*index*/ 4).await["type"],
        "response.create"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_without_heard_speech_sends_nothing_further() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;

    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discard_deletes_the_turns_speech_and_never_publishes_its_transcript() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![
                speech_started("item_1"),
                committed("item_1"),
                json!({"type": "conversation.item.added", "previous_item_id": null,
                       "item": {"id": "item_1", "type": "message", "role": "user", "content": []}}),
                json!({"type": "conversation.item.input_audio_transcription.completed",
                       "item_id": "item_1", "content_index": 0, "transcript": "never mind"}),
            ],
            vec![],
            vec![cleared()],
            vec![json!({"type": "conversation.item.deleted", "item_id": "item_1"})],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;

    // Every realtime event published up to the turn's end, and shortly after it.
    let published = published_until_quiet(&test).await;
    assert!(
        published.contains(&RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: true
        }))
    );
    let delete = request(&server, /*index*/ 4).await;
    assert_eq!(delete["type"], "conversation.item.delete");
    assert_eq!(delete["item_id"], "item_1");
    assert!(
        !published.iter().any(|event| matches!(
            event,
            RealtimeEvent::InputAudioCommitted { .. }
                | RealtimeEvent::InputTranscriptDone(_)
                | RealtimeEvent::ConversationItemAdded { .. }
                | RealtimeEvent::HistoryItemStarted(_)
                | RealtimeEvent::HistoryItemCompleted(_)
        )),
        "discarded speech was published: {published:?}"
    );
    assert!(
        !settled_request_types(&server)
            .await
            .contains(&"response.create".to_string())
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_before_the_previous_turn_resolves_is_answered_once_after_the_last_release()
-> Result<()> {
    skip_if_no_network!(Ok(()));
    // The server confirms the first clear only after the second turn began, as when the
    // user presses again at once.
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;

    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: true,
            discarded: false
        }
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_listening_ignores_talk_actions_and_stop_cancels_the_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![],
            vec![json!({"type": "response.created", "response": {"id": "resp_1"}})],
            vec![],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::AlwaysListening).await?;

    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            request_response: true,
            text: "count to ten".to_string(),
            role: ConversationTextRole::User,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseCreated(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Stop).await?;

    assert_eq!(
        request(&server, /*index*/ 3).await["type"],
        "response.cancel"
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "conversation.item.create",
            "response.create",
            "response.cancel",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_mode_change_updates_only_turn_detection() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server =
        start_websocket_server(vec![vec![], vec![vec![session_updated()], vec![], vec![]]]).await;
    let test = start(&server, RealtimeInputMode::AlwaysListening).await?;

    test.codex
        .submit(Op::RealtimeConversationInputMode(
            RealtimeInputMode::PushToTalk,
        ))
        .await?;

    assert_eq!(
        request(&server, /*index*/ 1).await,
        json!({
            "type": "session.update",
            "session": {
                "type": "realtime",
                "audio": {"input": {"turn_detection": {
                    "type": "server_vad",
                    "interrupt_response": false,
                    "create_response": false,
                    "silence_duration_ms": 500
                }}}
            }
        })
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_result_during_a_hold_is_answered_only_after_the_turn_ends() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = core_test_support::responses::start_mock_server().await;
    // Every request after the first is answered with a clear confirmation; confirmations
    // that arrive while the key is held must not end the turn.
    let mut realtime = vec![super::realtime_capabilities::call(
        "lookup",
        "lookup_1",
        json!({"value": "violet"}),
    )];
    realtime.extend(vec![vec![cleared()]; 64]);
    let ws = start_websocket_server(vec![realtime]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(codex_core::StartThreadOptions {
            dynamic_tools: vec![codex_protocol::dynamic_tools::DynamicToolSpec::Function(
                codex_protocol::dynamic_tools::DynamicToolFunctionSpec {
                    name: "lookup".to_string(),
                    description: "Look up a value.".to_string(),
                    input_schema: json!({"type": "object", "properties": {"value": {"type": "string"}}}),
                    defer_loading: false,
                },
            )],
            ..codex_core::StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            voice: None,
            input_mode: RealtimeInputMode::PushToTalk,
            realtime_session_id: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: Some(Some("You are JT.".to_string())),
        }))
        .await?;
    let call = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: call.call_id,
            response: codex_protocol::dynamic_tools::DynamicToolResponse {
                content_items: vec![
                    codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem::InputText {
                        text: "RT_CAPABILITY_OK".to_string(),
                    },
                ],
                success: true,
            },
        })
        .await?;
    super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "tool result",
        |request| request.body_json()["item"]["call_id"] == "lookup_1",
    )
    .await;
    let while_held = || {
        ws.connections()[0]
            .iter()
            .map(|request| {
                request.body_json()["type"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect::<Vec<_>>()
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !while_held().contains(&"response.create".to_string()),
        "a reply started while the talk key was held: {:?}",
        while_held()
    );

    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "held reply",
        |request| request.body_json()["type"] == "response.create",
    )
    .await;
    let types = while_held();
    let clear = types
        .iter()
        .position(|kind| kind == "input_audio_buffer.clear");
    let reply = types.iter().position(|kind| kind == "response.create");
    assert!(
        clear.is_some() && clear < reply,
        "the reply preceded the turn's end: {types:?}"
    );

    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discard_after_a_new_press_leaves_the_earlier_words_for_the_next_release() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // The first clear is confirmed only after the second press began.
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;

    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    // Only the second press is taken back, and nothing is answered yet.
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: true
        }
    );
    // A silent press answers the words released before the discard.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: true,
            discarded: false
        }
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_drops_earlier_words_left_for_the_next_release() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    // Words released, then a new press taken back: the words wait for the next release.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;
    turn_ended(&test).await;
    turn_ended(&test).await;

    // Stopping JT gives up on them, so a silent press answers nothing.
    voice_turn(&test, RealtimeVoiceTurnAction::Stop).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    assert!(
        !settled_request_types(&server)
            .await
            .contains(&"response.create".to_string())
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_before_a_released_turn_is_answered_abandons_its_reply_and_keeps_its_words()
-> Result<()> {
    skip_if_no_network!(Ok(()));
    // The turn's clear is confirmed only after the stop, together with the end of the reply
    // the stop cancelled.
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![
                speech_started("item_1"),
                committed("item_1"),
                transcript_done("item_1", "what time is it"),
            ],
            vec![],
            vec![],
            vec![],
            vec![json!({"type": "response.created", "response": {"id": "resp_1"}})],
            vec![
                cleared(),
                json!({"type": "response.done", "response": {"id": "resp_1", "status": "cancelled"}}),
            ],
            vec![],
            vec![cleared()],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        request(&server, /*index*/ 3).await["type"],
        "input_audio_buffer.clear"
    );
    // A reply in progress, so the stop has something to cancel.
    type_with_reply(&test, "hello").await?;
    assert_eq!(
        request(&server, /*index*/ 5).await["type"],
        "response.create"
    );
    voice_turn(&test, RealtimeVoiceTurnAction::Stop).await?;

    let published = published_until_quiet(&test).await;
    assert!(
        published.contains(&RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }))
    );
    // The user's words reach the chat, and the model keeps them.
    assert!(
        published.iter().any(|event| matches!(
            event,
            RealtimeEvent::InputTranscriptDone(done) if done.text == "what time is it"
        )),
        "the stopped turn's line was not published: {published:?}"
    );
    // A silent press after the stop answers nothing.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "conversation.item.create",
            "response.create",
            "response.cancel",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_change_during_a_pending_turn_waits_for_the_turn_to_end() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // The turn's clear is confirmed only after the mode change was asked for.
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![],
            vec![],
            vec![cleared()],
            vec![committed("item_2"), transcript_done("item_2", "still here")],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        request(&server, /*index*/ 3).await["type"],
        "input_audio_buffer.clear"
    );
    test.codex
        .submit(Op::RealtimeConversationInputMode(
            RealtimeInputMode::AlwaysListening,
        ))
        .await?;
    type_with_reply(&test, "hello").await?;

    let published = published_until_quiet(&test).await;
    assert!(
        published.contains(&RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
            reply_requested: true,
            discarded: false
        }))
    );
    // The switch follows the turn's end, so speech after it reaches the chat.
    assert_eq!(
        request(&server, /*index*/ 6).await["session"]["audio"]["input"]["turn_detection"],
        json!({"type": "server_vad", "interrupt_response": true, "create_response": true, "silence_duration_ms": 500})
    );
    assert!(
        published.iter().any(|event| matches!(
            event,
            RealtimeEvent::InputTranscriptDone(done) if done.text == "still here"
        )),
        "speech after the switch was held back: {published:?}"
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "conversation.item.create",
            "response.create",
            "session.update",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_that_cuts_off_an_unheard_reply_leaves_the_words_for_the_next_release() -> Result<()>
{
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![cleared()],
            vec![json!({"type": "response.created", "response": {"id": "resp_1"}})],
            vec![json!({"type": "response.done", "response": {"id": "resp_1", "status": "cancelled"}})],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        request(&server, /*index*/ 4).await["type"],
        "response.create"
    );
    // A new press at human speed cuts the reply off before any of it plays, then is taken back.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;

    let mut ended = Vec::new();
    for _ in 0..3 {
        ended.push(turn_ended(&test).await);
    }
    assert_eq!(
        ended,
        vec![
            RealtimeVoiceTurn::Ended {
                reply_requested: true,
                discarded: false
            },
            RealtimeVoiceTurn::Ended {
                reply_requested: false,
                discarded: true
            },
            // The silent press answers the words whose reply was never heard.
            RealtimeVoiceTurn::Ended {
                reply_requested: true,
                discarded: false
            },
        ]
    );
    assert_eq!(
        settled_request_types(&server).await,
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
            "response.cancel",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "input_audio_buffer.append",
            "input_audio_buffer.clear",
            "response.create",
        ]
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_that_ends_without_audio_answers_the_words() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![cleared()],
            vec![
                json!({"type": "response.created", "response": {"id": "resp_1"}}),
                json!({"type": "response.done", "response": {"id": "resp_1", "status": "completed", "output": []}}),
            ],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseDone(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    // The reply completed without audio, so the words are answered: a later silent press asks
    // nothing.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;

    // The first turn's end was passed while waiting for the reply to finish.
    assert_eq!(
        vec![turn_ended(&test).await, turn_ended(&test).await],
        vec![
            RealtimeVoiceTurn::Ended {
                reply_requested: false,
                discarded: true
            },
            RealtimeVoiceTurn::Ended {
                reply_requested: false,
                discarded: false
            },
        ]
    );
    assert_eq!(
        settled_request_types(&server)
            .await
            .iter()
            .filter(|kind| *kind == "response.create")
            .count(),
        1
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_reply_answers_words_left_for_the_next_release() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // The first clear is confirmed only after the second press began.
    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![session_updated()],
            vec![speech_started("item_1"), committed("item_1")],
            vec![],
            vec![],
            vec![cleared()],
            vec![],
            vec![cleared()],
            vec![],
            vec![
                json!({"type": "response.created", "response": {"id": "resp_1"}}),
                json!({"type": "response.done", "response": {"id": "resp_1", "status": "completed", "output": []}}),
            ],
            vec![],
            vec![cleared()],
        ],
    ])
    .await;
    let test = start(&server, RealtimeInputMode::PushToTalk).await?;

    // Words released, then a new press taken back: the words wait for the next release.
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    speak(&test).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::Discard).await?;
    turn_ended(&test).await;
    turn_ended(&test).await;

    // A typed message's reply answers them too, so a silent press asks nothing more.
    type_with_reply(&test, "hello").await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseDone(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
    voice_turn(&test, RealtimeVoiceTurnAction::Begin).await?;
    voice_turn(&test, RealtimeVoiceTurnAction::End).await?;
    assert_eq!(
        turn_ended(&test).await,
        RealtimeVoiceTurn::Ended {
            reply_requested: false,
            discarded: false
        }
    );
    assert_eq!(
        settled_request_types(&server)
            .await
            .iter()
            .filter(|kind| *kind == "response.create")
            .count(),
        1
    );

    server.shutdown().await;
    Ok(())
}
