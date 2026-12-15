//! Voice on Qwen Cloud: JT's voice session against a Qwen-Omni-Realtime stand-in.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

/// A data folder holding a Qwen Standard key for mainland China.
pub(super) fn qwen_home() -> Result<Arc<TempDir>> {
    let home = Arc::new(TempDir::new()?);
    codex_login::AuthManager::new(
        home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    )
    .profiles()
    .upsert(
        "qwen:default",
        codex_login::profiles::ProfileCredential::ApiKey {
            provider: "qwen".to_string(),
            key: "qwen-standard-key".to_string(),
            email: None,
            display_name: None,
            metadata: [(
                codex_login::KEY_BASE_URL_METADATA.to_string(),
                "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string(),
            )]
            .into_iter()
            .collect(),
        },
    )?;
    Ok(home)
}

#[test_case::test_case(false; "initial")]
#[test_case::test_case(true; "refreshed")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_on_qwen_speaks_qwens_wire_with_the_qwen_key(refresh: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![vec![vec![
        json!({"type": "session.updated", "session": {"id": "sess_qwen", "instructions": "x"}}),
        json!({"type": "input_audio_buffer.speech_started", "item_id": "item_u"}),
        json!({"type": "input_audio_buffer.speech_stopped", "item_id": "item_u"}),
        json!({"type": "input_audio_buffer.committed", "item_id": "item_u"}),
        json!({"type": "conversation.item.input_audio_transcription.completed",
            "item_id": "item_u", "transcript": "what time is it"}),
    ]]])
    .await;
    let home = qwen_home()?;
    let mut builder = test_codex().with_home(home).with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            if !refresh {
                config.service_providers.voice = Some("qwen".to_string());
            }
            config.experimental_qwen_realtime_ws_base_url = Some(realtime_base_url);
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    if refresh {
        // Saving a voice choice refreshes an already loaded conversation before reconnecting.
        let mut config = test.config.clone();
        config.service_providers.voice = Some("qwen".to_string());
        config.voice_model = Some("qwen3.8-omni-flash-realtime".to_string());
        config.realtime.voice = Some("Cindy".to_string());
        test.codex.refresh_runtime_config(config).await;
        let config = test.codex.config().await;
        assert_eq!(
            (
                config.voice_provider().id,
                config.voice_model.as_deref(),
                config.realtime.voice.as_deref(),
            ),
            (
                "qwen".to_string(),
                Some("qwen3.8-omni-flash-realtime"),
                Some("Cindy"),
            )
        );
    }

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: (!refresh).then(|| "qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let transcript = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::InputTranscriptDone(done),
            ..
        }) => Some((done.item_id.clone(), done.text.clone())),
        _ => None,
    })
    .await;
    assert_eq!(
        transcript,
        (Some("item_u".to_string()), "what time is it".to_string())
    );

    assert!(
        realtime_server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    let handshake = realtime_server.single_handshake();
    assert_eq!(
        (
            handshake.uri(),
            handshake.header("authorization").as_deref()
        ),
        (
            "/api-ws/v1/realtime?model=qwen3.8-omni-flash-realtime",
            Some("Bearer qwen-standard-key")
        )
    );
    let session = realtime_server.connections()[0][0].body_json();
    let hands_over = session["session"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| tool["function"]["name"] == "think_deeper");
    assert_eq!(
        (
            session["type"].as_str(),
            session["session"]["audio"]["input"]["format"]["sample_rate"].as_u64(),
            session["session"]["audio"]["output"]["voice"].as_str(),
            hands_over,
        ),
        (
            Some("session.update"),
            Some(16_000),
            Some(if refresh { "Cindy" } else { "Tina" }),
            true,
        )
    );

    startup_server.shutdown().await;
    realtime_server.shutdown().await;
    Ok(())
}

// Foreground rotation needs concurrent transports; the scripted Responses fixture accepts
// connections sequentially. This stand-in acknowledges Qwen's session and context events.
struct RotationServer {
    url: String,
    connections: Arc<std::sync::Mutex<Vec<RotationConnection>>>,
    acknowledge: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}
struct RotationConnection {
    requests: Vec<serde_json::Value>,
    events: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
    closed: bool,
}
impl Drop for RotationServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl RotationServer {
    async fn start() -> Self {
        use futures::SinkExt;
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local server");
        let url = format!("ws://{}", listener.local_addr().expect("local address"));
        let connections = Arc::new(std::sync::Mutex::new(Vec::<RotationConnection>::new()));
        let acknowledge = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let log = Arc::clone(&connections);
        let ack = Arc::clone(&acknowledge);
        let task = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.expect("accept connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("websocket handshake");
                let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let index = {
                    let mut log = log.lock().expect("connection log");
                    let index = log.len();
                    log.push(RotationConnection {
                        requests: Vec::new(),
                        events,
                        closed: false,
                    });
                    index
                };
                let log = Arc::clone(&log);
                let ack = Arc::clone(&ack);
                tasks.spawn(async move {
                    loop {
                        let event = tokio::select! {
                            event = rx.recv() => event,
                            message = socket.next() => {
                                let text = match message {
                                    Some(Ok(Message::Text(text))) => text,
                                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                                        if socket.flush().await.is_err() { break; }
                                        continue;
                                    }
                                    _ => break,
                                };
                                let body: serde_json::Value = serde_json::from_str(&text).expect("JSON request");
                                log.lock().expect("connection log")[index].requests.push(body.clone());
                                match body["type"].as_str() {
                                    Some("session.update") => Some(json!({"type":"session.updated", "session":{"id":format!("sess_{index}"), "instructions":"ready"}})),
                                    Some("conversation.item.create") if index == 0 || ack.load(std::sync::atomic::Ordering::Relaxed) => {
                                        let mut item = body["item"].clone();
                                        item["status"] = json!("completed");
                                        Some(json!({"type":"conversation.item.created", "item":item}))
                                    }
                                    _ => None,
                                }
                            }
                        };
                        if let Some(event) = event
                            && socket.send(Message::Text(event.to_string().into())).await.is_err() { break; }
                    }
                    log.lock().expect("connection log")[index].closed = true;
                });
            }
        });
        Self {
            url,
            connections,
            acknowledge,
            task,
        }
    }
    async fn wait(&self, predicate: impl Fn(&[RotationConnection]) -> bool) {
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                if predicate(&self.connections.lock().expect("connection log")) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rotation condition in time");
    }
    fn high_usage(&self, index: usize) {
        let log = self.connections.lock().expect("connection log");
        let tx = &log[index].events;
        tx.send(json!({"type":"response.created", "response":{"id":"high"}}))
            .expect("send provider event");
        tx.send(json!({"type":"response.done", "response":{"id":"high", "status":"completed", "usage":{"total_tokens":190_000}}})).expect("send provider event");
    }
    /// A reply that used `total` tokens of connection `index`'s context; Qwen never lowers it.
    fn usage(&self, index: usize, total: u64) {
        let log = self.connections.lock().expect("connection log");
        let tx = &log[index].events;
        tx.send(json!({"type":"response.created", "response":{"id":"used"}}))
            .expect("send provider event");
        tx.send(json!({"type":"response.done", "response":{"id":"used", "status":"completed", "usage":{"total_tokens":total}}})).expect("send provider event");
    }
    /// Connection `index`'s session now ends in a minute, inside JT's replacement margin.
    fn ends_soon(&self, index: usize) {
        let ends = std::time::SystemTime::now() + Duration::from_secs(60);
        let ends = ends
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time after the epoch")
            .as_secs();
        self.connections.lock().expect("connection log")[index]
            .events
            .send(json!({"type":"session.updated", "session":{"id":format!("sess_{index}"), "instructions":"ready", "expires_at":ends}}))
            .expect("send provider event");
    }
}

/// A Qwen session that has used more than 20k tokens, but not enough to fill its context, is
/// still replaced before Qwen ends it: its unsummarised turns are summarised first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_qwen_session_is_replaced_before_qwen_ends_it() -> Result<()> {
    use core_test_support::responses;
    skip_if_no_network!(Ok(()));
    let api = responses::start_mock_server().await;
    let summary = responses::mount_sse_once(
        &api,
        responses::sse(vec![
            responses::ev_assistant_message("summary", "The old fact is violet and copper."),
            responses::ev_completed("summary_response"),
        ]),
    )
    .await;
    let ws = RotationServer::start().await;
    let mut builder = test_codex().with_home(qwen_home()?).with_config({
        let url = ws.url.clone();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_qwen_realtime_ws_base_url = Some(url);
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| {
        matches!(
            msg,
            EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                payload: RealtimeEvent::SessionUpdated { .. },
                ..
            })
        )
        .then_some(())
    })
    .await;
    for text in [
        "Remember violet.",
        "Remember copper.",
        "Keep this recent.",
        "Keep this too.",
    ] {
        test.codex
            .submit(Op::RealtimeConversationText(
                codex_protocol::protocol::ConversationTextParams {
                    text: text.to_string(),
                    role: codex_protocol::protocol::ConversationTextRole::User,
                    request_response: false,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
            ))
            .await?;
    }
    ws.wait(|log| {
        log[0]
            .requests
            .iter()
            .filter(|r| r["type"] == "conversation.item.create")
            .count()
            == 4
    })
    .await;
    // Past 20k tokens, well under the context's limit, and Qwen's end is near.
    ws.usage(0, 50_000);
    ws.ends_soon(0);

    ws.wait(|log| log.len() == 2 && log[0].closed).await;
    summary.single_request();
    let texts = ws.connections.lock().expect("connection log")[1]
        .requests
        .iter()
        .filter(|r| r["type"] == "conversation.item.create")
        .map(|r| {
            r["item"]["content"][0]["text"]
                .as_str()
                .expect("context text")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 3);
    assert!(texts[0].contains("The old fact is violet and copper."));
    assert_eq!(
        &texts[1..],
        &["[USER] Keep this recent.", "[USER] Keep this too."]
    );
    Ok(())
}

#[test_case::test_case("success"; "summary_and_recent_turns")]
#[test_case::test_case("summary_failure"; "failed_summary_keeps_working_transport")]
#[test_case::test_case("unauthorized"; "unauthorized_summary_is_not_retried")]
#[test_case::test_case("forbidden"; "forbidden_summary_is_not_retried")]
#[test_case::test_case("unauthorized_before_expiry"; "expiry_does_not_retry_a_stopped_summary")]
#[test_case::test_case("context_window_before_expiry"; "expiry_does_not_retry_a_summary_context_error")]
#[test_case::test_case("context_timeout"; "failed_replay_keeps_working_transport")]
#[test_case::test_case("activity"; "activity_during_preparation_defers_rotation")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_on_qwen_rotates_without_losing_context(scenario: &str) -> Result<()> {
    use core_test_support::responses;
    skip_if_no_network!(Ok(()));
    let refusal_status = match scenario {
        "unauthorized" | "unauthorized_before_expiry" => Some(401),
        "forbidden" => Some(403),
        _ => None,
    };
    let context_error = scenario == "context_window_before_expiry";
    let summary_fails = scenario == "summary_failure" || refusal_status.is_some() || context_error;
    let api = responses::start_mock_server().await;
    let summary = responses::mount_response_once(
        &api,
        refusal_status.map_or_else(
            || {
                if context_error {
                    return responses::sse_response(responses::sse_failed(
                        "summary_response",
                        "context_length_exceeded",
                        "Summary input exceeds the context window",
                    ));
                }
                responses::sse_response(responses::sse(vec![
                    responses::ev_assistant_message(
                        "summary",
                        if summary_fails {
                            ""
                        } else {
                            "The old fact is violet and copper."
                        },
                    ),
                    responses::ev_completed("summary_response"),
                ]))
            },
            wiremock::ResponseTemplate::new,
        ),
    )
    .await;
    let ws = RotationServer::start().await;
    let mut builder = test_codex().with_home(qwen_home()?).with_config({
        let url = ws.url.clone();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_qwen_realtime_ws_base_url = Some(url);
            if refusal_status.is_some() {
                // Leave a retry available so the test detects resending a refused summary.
                config.model_provider.stream_max_retries = Some(1);
            }
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| {
        matches!(
            msg,
            EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                payload: RealtimeEvent::SessionUpdated { .. },
                ..
            })
        )
        .then_some(())
    })
    .await;
    for text in [
        "Remember violet.",
        "Remember copper.",
        "Keep this recent.",
        "Keep this too.",
    ] {
        test.codex
            .submit(Op::RealtimeConversationText(
                codex_protocol::protocol::ConversationTextParams {
                    text: text.to_string(),
                    role: codex_protocol::protocol::ConversationTextRole::User,
                    request_response: false,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
            ))
            .await?;
    }
    ws.wait(|log| {
        log[0]
            .requests
            .iter()
            .filter(|r| r["type"] == "conversation.item.create")
            .count()
            == 4
    })
    .await;
    let defers = matches!(scenario, "context_timeout" | "activity");
    ws.acknowledge
        .store(!defers, std::sync::atomic::Ordering::Relaxed);
    ws.high_usage(0);
    if summary_fails {
        tokio::time::sleep(Duration::from_secs(6)).await;
        summary.single_request();
        if refusal_status.is_some() || context_error {
            if matches!(
                scenario,
                "unauthorized_before_expiry" | "context_window_before_expiry"
            ) {
                // The independent expiry worker must respect the rotation worker's stop.
                ws.ends_soon(0);
                tokio::time::sleep(Duration::from_secs(6)).await;
            }
            let requests = api.received_requests().await.expect("received requests");
            assert_eq!(
                requests
                    .iter()
                    .filter(|request| request.url.path().ends_with("/responses"))
                    .count(),
                1,
                "a refused summary must not resend the conversation"
            );
        }
        let log = ws.connections.lock().expect("connection log");
        assert_eq!(log.len(), 1);
        assert!(!log[0].closed);
        return Ok(());
    }
    if defers {
        ws.wait(|log| log.len() == 2 && log[1].requests.len() >= 4)
            .await;
        assert!(
            !ws.connections.lock().expect("connection log")[0].closed,
            "old voice survives preparation"
        );
        if scenario == "activity" {
            test.codex
                .submit(Op::RealtimeConversationInputMode(
                    RealtimeInputMode::PushToTalk,
                ))
                .await?;
            ws.wait(|log| {
                log[0]
                    .requests
                    .iter()
                    .filter(|r| r["type"] == "session.update")
                    .count()
                    == 2
            })
            .await;
            let log = ws.connections.lock().expect("connection log");
            for request in &log[1].requests {
                if request["type"] == "conversation.item.create" {
                    let mut item = request["item"].clone();
                    item["status"] = json!("completed");
                    log[1]
                        .events
                        .send(json!({"type":"conversation.item.created", "item":item}))?;
                }
            }
        }
        ws.wait(|log| log[1].closed).await;
        assert!(
            !ws.connections.lock().expect("connection log")[0].closed,
            "failed or stale replacement must leave voice running"
        );
        ws.acknowledge
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let active = if defers { 2 } else { 1 };
    ws.wait(|log| log.len() == active + 1 && log[0].closed)
        .await;
    summary.single_request();
    let replay = ws.connections.lock().expect("connection log")[active]
        .requests
        .clone();
    if scenario == "activity" {
        assert_eq!(
            replay[0]["session"]["turn_detection"]["create_response"],
            json!(false)
        );
    }
    let texts = replay
        .iter()
        .filter(|r| r["type"] == "conversation.item.create")
        .map(|r| {
            r["item"]["content"][0]["text"]
                .as_str()
                .expect("context text or connection log")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 3);
    assert!(texts[0].contains("The old fact is violet and copper."));
    assert_eq!(
        &texts[1..],
        &["[USER] Keep this recent.", "[USER] Keep this too."]
    );
    // The next full transport rotates too, retaining the rolling summary.
    ws.high_usage(active);
    ws.wait(|log| log.len() == active + 2 && log[active].closed)
        .await;
    for _ in 0..2 {
        loop {
            let event =
                tokio::time::timeout(Duration::from_secs(5), test.codex.next_event()).await??;
            match event.msg {
                EventMsg::RealtimeConversationClosed(_) => panic!("rotation ended voice"),
                EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                    payload: RealtimeEvent::SessionUpdated { .. },
                    ..
                }) => break,
                _ => {}
            }
        }
    }
    Ok(())
}

/// Background work's news, which answers no call of Qwen's, reaches Qwen as a labelled data
/// message, never as a function output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_news_reaches_qwen_as_a_labelled_data_message() -> Result<()> {
    use core_test_support::responses::ev_completed;
    use core_test_support::responses::ev_function_call;
    use core_test_support::responses::ev_response_created;
    use core_test_support::responses::mount_sse_sequence;
    use core_test_support::responses::on_request;
    use core_test_support::responses::sse;
    use core_test_support::responses::start_mock_server;

    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let delegate = json!({ "instruction": "Wait for signal" }).to_string();
    mount_sse_sequence(
        &api,
        vec![sse(vec![
            ev_response_created("reasoning-1"),
            ev_function_call("call_kcD4mTHm5oWuFf9XRUs2BWzh", "delegate", &delegate),
            ev_completed("reasoning-1"),
        ])],
    )
    .await;
    let call = json!({"id": "item_deeper", "type": "function_call", "status": "completed",
        "call_id": "call_deeper", "name": "think_deeper", "arguments": "{}"});
    let mut connection = vec![vec![
        json!({"type": "session.updated", "session": {"id": "sess_qwen", "instructions": "x"}}),
    ]];
    connection.extend(vec![Vec::new(); 64]);
    // The reply to the user's words hands them over.
    connection[1] = on_request(
        json!({"type": "response.create"}),
        vec![
            json!({"type": "response.created", "response": {"id": "resp_deeper", "status": "in_progress"}}),
            json!({"type": "response.function_call_arguments.done", "response_id": "resp_deeper",
                "item_id": "item_deeper", "call_id": "call_deeper", "name": "think_deeper", "arguments": "{}"}),
            json!({"type": "response.output_item.done", "response_id": "resp_deeper", "item": call}),
            json!({"type": "response.done", "response": {"id": "resp_deeper", "status": "completed", "output": [call]}}),
        ],
    );
    let realtime_server = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let home = qwen_home()?;
    let mut builder = test_codex().with_home(home).with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_qwen_realtime_ws_base_url = Some(realtime_base_url);
            config.executor_adapters_dir = Some(adapters);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| {
        matches!(msg, EventMsg::RealtimeConversationStarted(_)).then_some(())
    })
    .await;
    test.codex
        .submit(Op::RealtimeConversationText(
            codex_protocol::protocol::ConversationTextParams {
                text: "Have Codex wait for my signal.".to_string(),
                role: codex_protocol::protocol::ConversationTextRole::User,
                request_response: true,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            },
        ))
        .await?;

    let manager = codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !manager
        .list()?
        .iter()
        .any(|record| record.last_message.as_deref() == Some("Working on: Wait for signal"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the work never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    let news = super::realtime_conversation::wait_for_matching_websocket_request(
        &realtime_server,
        "the news",
        |request| {
            request.body_json()["item"]
                .to_string()
                .contains("Background work's news")
        },
    )
    .await
    .body_json();
    let text = news["item"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        (
            news["item"]["type"].as_str(),
            news["item"]["role"].as_str(),
            news["item"].get("call_id"),
        ),
        (Some("message"), Some("user"), None),
        "{news}"
    );
    assert!(text.starts_with("[BACKEND] "), "{text}");
    assert!(
        text.contains("Codex finished \\\"Wait for signal\\\""),
        "{text}"
    );
    realtime_server.shutdown().await;
    Ok(())
}

/// The override for OpenAI's voice does not redirect Qwen's: Qwen's voice goes where its own
/// override says, and the Qwen key is never sent to OpenAI's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openais_override_does_not_redirect_qwen_voice() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // The conversation's own server, and the one OpenAI's voice override names.
    let startup_server = start_websocket_server(vec![vec![]]).await;
    let openais = start_websocket_server(vec![vec![]]).await;
    let qwens = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated", "session": {"id": "sess_qwen", "instructions": "x"}
    })]]])
    .await;
    let mut builder = test_codex().with_home(qwen_home()?).with_config({
        let openais = openais.uri().to_string();
        let qwens = qwens.uri().to_string();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_realtime_ws_base_url = Some(openais);
            config.experimental_qwen_realtime_ws_base_url = Some(qwens);
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| {
        matches!(
            msg,
            EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                payload: RealtimeEvent::SessionUpdated { .. },
                ..
            })
        )
        .then_some(())
    })
    .await;

    assert!(
        qwens
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    assert_eq!(
        qwens.single_handshake().header("authorization").as_deref(),
        Some("Bearer qwen-standard-key")
    );
    assert_eq!(
        openais.handshakes().len(),
        0,
        "nothing of Qwen's reached OpenAI's override"
    );

    startup_server.shutdown().await;
    openais.shutdown().await;
    qwens.shutdown().await;
    Ok(())
}
