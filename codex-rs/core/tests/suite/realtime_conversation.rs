use anyhow::Context;
use anyhow::Result;
use chrono::Utc;
use codex_app_server_protocol::ThreadTimelineEntry;
use codex_app_server_protocol::ThreadVoiceItemContent;
use codex_app_server_protocol::ThreadVoiceSessionOutcome;
use codex_app_server_protocol::ThreadVoiceTranscriptRole;
use codex_config::config_toml::RealtimeWsMode;
use codex_core::StartThreadOptions;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_history::RolloutItem;
use codex_login::CodexAuth;
use codex_login::OPENAI_API_KEY_ENV_VAR;
use codex_protocol::ThreadId;
use codex_protocol::config_types::Personality;
use codex_protocol::protocol::CodexErrorInfo;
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
use codex_protocol::protocol::RealtimeNoopRequested;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::user_input::UserInput;
use codex_thread_store::ListTimelineParams;
use core_test_support::responses;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::fs;
use std::process::Command;
use std::time::Duration;
use test_case::test_case;
use tokio::time::timeout;

const STARTUP_CONTEXT_HEADER: &str = "Startup context from Codex.";
const REALTIME_BACKEND_PROMPT: &str = codex_prompts::BACKEND_PROMPT;
const REALTIME_CONVERSATION_TEST_SUBPROCESS_ENV_VAR: &str =
    "CODEX_REALTIME_CONVERSATION_TEST_SUBPROCESS";

fn websocket_request_instructions(
    request: &core_test_support::responses::WebSocketRequest,
) -> Option<String> {
    request.body_json()["session"]["instructions"]
        .as_str()
        .map(str::to_owned)
}

fn expected_realtime_backend_prompt(personality: Personality) -> String {
    REALTIME_BACKEND_PROMPT
        .trim_end()
        .replace("{{ identity }}", codex_prompts::IDENTITY_PROMPT.trim_end())
        .replace(
            "{{ personality }}",
            codex_prompts::personality_prompt(personality),
        )
        .replace(
            "{{ shared }}",
            &codex_prompts::steps::fast_session_sections(),
        )
}

/// Exposes `tools` to voice, which gets only its own tools and the time unless the settings
/// expose more.
pub(super) fn expose_to_voice(config: &mut codex_core::config::Config, tools: &[&str]) {
    for tool in tools {
        config
            .realtime
            .tool_exposure
            .insert((*tool).to_string(), true);
    }
}

pub(super) async fn wait_for_matching_websocket_request<F>(
    server: &core_test_support::responses::WebSocketTestServer,
    description: &str,
    predicate: F,
) -> core_test_support::responses::WebSocketRequest
where
    F: Fn(&core_test_support::responses::WebSocketRequest) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(request) = server
            .connections()
            .iter()
            .flat_map(|connection| connection.iter())
            .find(|request| predicate(request))
            .cloned()
        {
            return request;
        }

        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn run_realtime_conversation_test_in_subprocess(
    test_name: &str,
    openai_api_key: Option<&str>,
) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--exact")
        .arg(test_name)
        .env(REALTIME_CONVERSATION_TEST_SUBPROCESS_ENV_VAR, "1");
    // The child talks to a loopback websocket server; parent proxy settings can
    // route that connection away from the test server in Bazel environments.
    for &key in codex_network_proxy::PROXY_ENV_KEYS {
        command.env_remove(key);
    }
    match openai_api_key {
        Some(openai_api_key) => {
            command.env(OPENAI_API_KEY_ENV_VAR, openai_api_key);
        }
        None => {
            command.env_remove(OPENAI_API_KEY_ENV_VAR);
        }
    }
    let output = command.output()?;
    assert!(
        output.status.success(),
        "subprocess test `{test_name}` failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    Ok(())
}
async fn seed_recent_thread(
    test: &TestCodex,
    title: &str,
    first_user_message: &str,
    slug: &str,
) -> Result<()> {
    let db = test.codex.state_db().context("state db enabled")?;
    let thread_id = ThreadId::new();
    let updated_at = Utc::now();
    let rollout_path = test
        .codex_home_path()
        .join(format!("rollout-{thread_id}.jsonl"));
    // This helper seeds SQLite metadata directly. Local listing drops stale metadata rows whose
    // rollout path no longer exists, so create the placeholder path that the test metadata points
    // at without exercising rollout writing in this realtime-context test.
    std::fs::write(&rollout_path, "")?;
    let mut metadata_builder = codex_state::ThreadMetadataBuilder::new(
        thread_id,
        rollout_path,
        updated_at,
        SessionSource::Cli,
    );
    metadata_builder.cwd = test.workspace_path(format!("workspace-{slug}"));
    metadata_builder.model_provider = Some("test-provider".to_string());
    metadata_builder.git_branch = Some(format!("branch-{slug}"));
    let mut metadata = metadata_builder.build("test-provider");
    metadata.title = title.to_string();
    metadata.first_user_message = Some(first_user_message.to_string());
    db.upsert_thread(&metadata).await?;

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_start_audio_text_close_round_trip() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![json!({
                "type": "session.updated",
                "session": { "id": "sess_1", "instructions": "backend prompt" }
            })],
            vec![],
            vec![
                json!({
                    "type": "response.output_audio.delta",
                    "delta": "AQID",
                    "sample_rate": 24000,
                    "channels": 1
                }),
                json!({
                    "type": "conversation.item.added",
                    "item": {
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "hi"}]
                    }
                }),
            ],
        ],
    ])
    .await;

    let mut builder = test_codex();
    let test = builder.build_with_websocket_server(&server).await?;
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
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let started = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationStarted(started) => Some(Ok(started.clone())),
        EventMsg::Error(err) => Some(Err(err.clone())),
        _ => None,
    })
    .await
    .expect("conversation start failed");
    assert!(started.realtime_session_id.is_some());

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(Some(session_updated), started.realtime_session_id.clone());

    test.codex
        .submit(Op::RealtimeConversationAudio(ConversationAudioParams {
            frame: RealtimeAudioFrame {
                position: None,
                data: "AQID".to_string(),
                sample_rate: 24000,
                num_channels: 1,
                samples_per_channel: Some(480),
                item_id: None,
            },
        }))
        .await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            request_response: false,
            text: "hello".to_string(),
            role: ConversationTextRole::User,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;

    let audio_out = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::AudioOut(frame),
        }) => Some(frame.clone()),
        _ => None,
    })
    .await;
    assert_eq!(audio_out.data, "AQID");

    let connections = server.connections();
    assert_eq!(connections.len(), 2);
    let connection = &connections[1];
    assert_eq!(connection.len(), 3);
    assert_eq!(
        connection[0].body_json()["type"].as_str(),
        Some("session.update")
    );
    assert_eq!(
        connection[0].body_json()["session"]["audio"]["output"]["voice"],
        "marin"
    );
    let initial_instructions = websocket_request_instructions(&connection[0])
        .expect("initial session update instructions");
    assert!(initial_instructions.starts_with("backend prompt"));
    assert_eq!(
        server.handshakes()[1]
            .header("x-session-id")
            .expect("session.update x-session-id header"),
        started
            .realtime_session_id
            .as_deref()
            .expect("started session id should be present")
    );
    assert_eq!(
        server.handshakes()[1].header("authorization").as_deref(),
        Some("Bearer dummy")
    );
    assert_eq!(
        server.handshakes()[1].uri(),
        "/v1/realtime?model=realtime-test-model"
    );
    let mut request_types = [
        connection[1].body_json()["type"]
            .as_str()
            .expect("request type")
            .to_string(),
        connection[2].body_json()["type"]
            .as_str()
            .expect("request type")
            .to_string(),
    ];
    request_types.sort();
    assert_eq!(
        request_types,
        [
            "conversation.item.create".to_string(),
            "input_audio_buffer.append".to_string(),
        ]
    );

    test.codex.submit(Op::RealtimeConversationClose).await?;
    let closed = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationClosed(closed) => Some(closed.clone()),
        _ => None,
    })
    .await;
    assert!(matches!(
        closed.reason.as_deref(),
        Some("requested" | "transport_closed")
    ));

    test.codex.ensure_rollout_materialized().await;
    let history = test.codex.load_history(/*include_archived*/ false).await?;
    assert!(
        history
            .items
            .iter()
            .any(|item| matches!(item, RolloutItem::RealtimeItem(_)))
    );

    server.shutdown().await;
    Ok(())
}

// No host consumes realtime events in this test. The injected store must receive
// canonical history even when the host has no realtime notification adapter.
#[test_case(ThreadVoiceSessionOutcome::Ended; "transport_close")]
#[test_case(ThreadVoiceSessionOutcome::Failed; "error_close")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_records_history_without_an_event_observer(
    outcome: ThreadVoiceSessionOutcome,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api_server = start_mock_server().await;
    let mut events = vec![
        json!({ "type": "session.updated", "session": { "id": "voice-1" } }),
        json!({ "type": "response.output_text.delta", "delta": "assistant first" }),
        json!({ "type": "conversation.item.input_audio_transcription.delta", "delta": "user second" }),
    ];
    if outcome == ThreadVoiceSessionOutcome::Failed {
        events.push(json!({ "type": "error", "error": { "message": "fixture failure" } }));
    }
    // The second session restores two recorded transcript items after session.update.
    let realtime_server =
        start_websocket_server(vec![vec![events.clone()], vec![vec![], vec![], events]]).await;
    let mut builder = test_codex()
        .with_history_mode(ThreadHistoryMode::Paginated)
        .with_config({
            let url = realtime_server.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api_server).await?;
    test.codex.ensure_rollout_materialized().await;
    let mut expected = Vec::new();
    for session_count in 1..=2 {
        test.codex
            .submit(Op::RealtimeConversationStart(ConversationStartParams {
                model: None,
                output_modality: RealtimeOutputModality::Audio,
                include_startup_context: false,
                prompt: Some(Some("fixture".to_string())),
                realtime_session_id: Some("voice-1".to_string()),
                voice: None,
                input_mode: RealtimeInputMode::AlwaysListening,
            }))
            .await?;
        let items = timeout(Duration::from_secs(10), async {
            loop {
                test.thread_store
                    .flush_thread(test.session_configured.thread_id)
                    .await?;
                let history = test
                    .thread_store
                    .list_timeline(ListTimelineParams {
                        thread_id: test.session_configured.thread_id,
                        cursor: None,
                        page_size: 100,
                    })
                    .await?;
                let items = history
                    .items
                    .into_iter()
                    .filter_map(|item| match item {
                        ThreadTimelineEntry::Realtime { item, .. } => Some(item),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                if items
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.content,
                            ThreadVoiceItemContent::VoiceSessionClosed { .. }
                        )
                    })
                    .count()
                    == session_count
                {
                    break Ok::<_, anyhow::Error>(items);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("Core should persist history without a host observer")??;
        expected.extend([
            ThreadVoiceItemContent::VoiceSessionStarted,
            ThreadVoiceItemContent::TranscriptSegment {
                role: ThreadVoiceTranscriptRole::Assistant,
                text: "assistant first".to_string(),
            },
            ThreadVoiceItemContent::TranscriptSegment {
                role: ThreadVoiceTranscriptRole::User,
                text: "user second".to_string(),
            },
            ThreadVoiceItemContent::VoiceSessionClosed { outcome },
        ]);
        assert_eq!(
            items
                .iter()
                .map(|item| item.content.clone())
                .collect::<Vec<_>>(),
            expected
        );
        let ids = items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), items.len());
        assert!(items.iter().all(|item| item.voice_session_id == "voice-1"));
    }
    test.codex.submit(Op::Shutdown).await?;
    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_start_defaults_to_the_adapters_model_and_voice() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let api_server = start_mock_server().await;
    let realtime_server = start_websocket_server(vec![vec![vec![]]]).await;
    let realtime_base_url = realtime_server.uri().to_string();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(realtime_base_url);
        config.experimental_realtime_ws_startup_context = Some(String::new());
    });
    let test = builder.build(&api_server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationStarted(started) => Some(Ok(started.clone())),
        EventMsg::Error(err) => Some(Err(err.clone())),
        _ => None,
    })
    .await
    .expect("conversation start failed");

    assert!(
        realtime_server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );

    let session_update = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 0)
        .await;
    let body = session_update.body_json();
    assert_eq!(
        json!({
            "handshakeUri": realtime_server.single_handshake().uri(),
            "voice": body["session"]["audio"]["output"]["voice"],
        }),
        json!({
            "handshakeUri": "/v1/realtime?model=gpt-realtime-2.1-mini",
            "voice": "marin",
        })
    );
    let instructions = body["session"]["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("backend prompt\n\n"));
    assert!(instructions.contains("<permissions instructions>"));
    assert!(instructions.contains("<environment_context>"));

    realtime_server.shutdown().await;
    Ok(())
}

#[test_case(None; "without source")]
#[test_case(Some(ThreadSource::User); "with source")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_websocket_transports_send_voice_auth_and_codex_headers_without_creating_a_call(
    thread_source: Option<ThreadSource>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let realtime_server = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated",
        "session": { "id": "rtc_existing", "instructions": "backend prompt" }
    })]]])
    .await;
    let realtime_ws_base_url = realtime_server.uri().to_string();
    let mut builder = test_codex()
        .with_auth(CodexAuth::from_api_key("voice-api-key"))
        .with_provider_auth(core_test_support::test_codex::model_catalog_auth())
        .with_config(move |config| {
            config.experimental_realtime_ws_backend_prompt = Some("backend prompt".to_string());
            config.experimental_realtime_ws_base_url = Some(realtime_ws_base_url);
            config.realtime.session_type = RealtimeWsMode::Transcription;
        });
    let test = builder.build_with_auto_env(&server).await?;
    let conversation = test
        .thread_manager
        .start_thread(StartThreadOptions {
            thread_source: thread_source.clone(),
            environments: Some(test.codex.config_snapshot().await.environments.environments),
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    let codex = &conversation.thread;

    codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let started = wait_for_event_match(codex, |msg| match msg {
        EventMsg::RealtimeConversationStarted(started) => Some(Ok(started.clone())),
        EventMsg::Error(err) => Some(Err(err.clone())),
        _ => None,
    })
    .await
    .expect("realtime websocket connection failed");
    let expected_uri = "/v1/realtime?model=gpt-realtime-2.1-mini";
    let expected_realtime_session_id = Some(conversation.thread_id.to_string());
    assert_eq!(
        started.realtime_session_id,
        expected_realtime_session_id.clone()
    );

    let handshake = realtime_server.single_handshake();
    assert_eq!(handshake.uri(), expected_uri);
    assert_eq!(
        handshake.header("authorization").as_deref(),
        Some("Bearer voice-api-key")
    );
    assert_eq!(
        handshake.header("x-session-id"),
        expected_realtime_session_id
    );
    assert_eq!(
        (
            handshake.header("session-id"),
            handshake.header("thread-id")
        ),
        (
            Some(conversation.session_configured.session_id.to_string()),
            Some(conversation.thread_id.to_string()),
        )
    );
    assert_eq!(
        handshake
            .header("x-codex-turn-metadata")
            .map(|value| serde_json::from_str::<Value>(&value))
            .transpose()?,
        thread_source.map(|source| json!({ "thread_source": source }))
    );
    assert!(
        server
            .received_requests()
            .await
            .context("mock server should record requests")?
            .iter()
            .all(|request| !request.url.path().ends_with("/realtime/calls")),
        "websocket transports must not create another realtime call over HTTP"
    );

    codex.submit(Op::RealtimeConversationClose).await?;
    let _closed = wait_for_event_match(codex, |msg| match msg {
        EventMsg::RealtimeConversationClosed(closed) => Some(closed.clone()),
        _ => None,
    })
    .await;
    codex.shutdown_and_wait().await?;
    test.codex.shutdown_and_wait().await?;
    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_audio_before_start_emits_error() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![]).await;
    let mut builder = test_codex();
    let test = builder.build_with_websocket_server(&server).await?;

    test.codex
        .submit(Op::RealtimeConversationAudio(ConversationAudioParams {
            frame: RealtimeAudioFrame {
                position: None,
                data: "AQID".to_string(),
                sample_rate: 24000,
                num_channels: 1,
                samples_per_channel: Some(480),
                item_id: None,
            },
        }))
        .await?;

    let err = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::Error(err) => Some(err.clone()),
        _ => None,
    })
    .await;
    assert_eq!(err.codex_error_info, Some(CodexErrorInfo::BadRequest));
    assert_eq!(err.message, "conversation is not running");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_start_preflight_failure_emits_realtime_error_only() -> Result<()> {
    if std::env::var_os(REALTIME_CONVERSATION_TEST_SUBPROCESS_ENV_VAR).is_none() {
        return run_realtime_conversation_test_in_subprocess(
            "suite::realtime_conversation::conversation_start_preflight_failure_emits_realtime_error_only",
            /*openai_api_key*/ None,
        );
    }

    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![]).await;
    // Voice's provider here has no credential: no profile of its own and no OpenAI key.
    let mut builder = test_codex()
        .with_auth(CodexAuth::from_api_key("test-access-token"))
        .with_config(|config| {
            let mut bare = config.model_provider.clone();
            bare.name = "Bare".to_string();
            bare.id = "bare".to_string();
            bare.requires_openai_auth = false;
            bare.env_key = None;
            config.model_providers.insert("bare".to_string(), bare);
            config.service_providers.voice = Some("bare".to_string());
        });
    let test = builder.build_with_websocket_server(&server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let err = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::Error(message) | RealtimeEvent::PermanentError(message),
        }) => Some(message.clone()),
        _ => None,
    })
    .await;
    assert_eq!(err, "voice requires an API key for Bare");

    let closed = timeout(Duration::from_millis(200), async {
        wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::RealtimeConversationClosed(closed) => Some(closed.clone()),
            _ => None,
        })
        .await
    })
    .await;
    assert!(closed.is_err(), "preflight failure should not emit closed");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_start_connect_failure_emits_realtime_error_only() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![]).await;
    let mut builder = test_codex().with_config(|config| {
        config.experimental_realtime_ws_base_url = Some("http://127.0.0.1:1".to_string());
    });
    let test = builder.build_with_websocket_server(&server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let err = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::Error(message) | RealtimeEvent::PermanentError(message),
        }) => Some(message.clone()),
        _ => None,
    })
    .await;
    assert!(!err.is_empty());

    let closed = timeout(Duration::from_millis(200), async {
        wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::RealtimeConversationClosed(closed) => Some(closed.clone()),
            _ => None,
        })
        .await
    })
    .await;
    assert!(closed.is_err(), "connect failure should not emit closed");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_text_before_start_emits_error() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![]).await;
    let mut builder = test_codex();
    let test = builder.build_with_websocket_server(&server).await?;

    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            request_response: false,
            text: "hello".to_string(),
            role: ConversationTextRole::User,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;

    let err = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::Error(err) => Some(err.clone()),
        _ => None,
    })
    .await;
    assert_eq!(err.codex_error_info, Some(CodexErrorInfo::BadRequest));
    assert_eq!(err.message, "conversation is not running");

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_second_start_replaces_runtime() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_old", "instructions": "old" }
        })]],
        vec![
            vec![json!({
                "type": "session.updated",
                "session": { "id": "sess_new", "instructions": "new" }
            })],
            vec![json!({
                "type": "response.output_audio.delta",
                "delta": "AQID",
                "sample_rate": 24000,
                "channels": 1
            })],
        ],
    ])
    .await;
    let mut builder = test_codex();
    let test = builder.build_with_websocket_server(&server).await?;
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
            prompt: Some(Some("old".to_string())),
            realtime_session_id: Some("conv_old".to_string()),
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) if session_id == "conv_old" => Some(Ok(())),
        EventMsg::Error(err) => Some(Err(err.clone())),
        _ => None,
    })
    .await
    .expect("first conversation start failed");

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("new".to_string())),
            realtime_session_id: Some("conv_new".to_string()),
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;
    wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) if session_id == "conv_new" => Some(Ok(())),
        EventMsg::Error(err) => Some(Err(err.clone())),
        _ => None,
    })
    .await
    .expect("second conversation start failed");

    test.codex
        .submit(Op::RealtimeConversationAudio(ConversationAudioParams {
            frame: RealtimeAudioFrame {
                position: None,
                data: "AQID".to_string(),
                sample_rate: 24000,
                num_channels: 1,
                samples_per_channel: Some(480),
                item_id: None,
            },
        }))
        .await?;
    let _ = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::AudioOut(frame),
        }) if frame.data == "AQID" => Some(()),
        _ => None,
    })
    .await;

    let connections = server.connections();
    assert_eq!(connections.len(), 3);
    assert_eq!(connections[1].len(), 1);
    let old_instructions =
        websocket_request_instructions(&connections[1][0]).expect("old session instructions");
    assert!(old_instructions.starts_with("old"));
    assert_eq!(
        server.handshakes()[1].header("x-session-id").as_deref(),
        Some("conv_old")
    );
    assert_eq!(connections[2].len(), 2);
    let new_instructions =
        websocket_request_instructions(&connections[2][0]).expect("new session instructions");
    assert!(new_instructions.starts_with("new"));
    assert_eq!(
        server.handshakes()[2].header("x-session-id").as_deref(),
        Some("conv_new")
    );
    assert_eq!(
        connections[2][1].body_json()["type"].as_str(),
        Some("input_audio_buffer.append")
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_experimental_realtime_ws_base_url_override() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated",
        "session": { "id": "sess_override", "instructions": "backend prompt" }
    })]]])
    .await;

    let mut builder = test_codex().with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(realtime_base_url);
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    assert!(
        startup_server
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
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    let startup_connections = startup_server.connections();
    assert_eq!(startup_connections.len(), 1);

    let realtime_connections = realtime_server.connections();
    assert_eq!(realtime_connections.len(), 1);
    assert_eq!(
        realtime_connections[0][0].body_json()["type"].as_str(),
        Some("session.update")
    );

    startup_server.shutdown().await;
    realtime_server.shutdown().await;
    Ok(())
}

#[test_case(None, None, true, Personality::Default; "jts personality")]
#[test_case(Some(Personality::Friendly), None, true, Personality::Friendly; "configured personality")]
#[test_case(None, Some(Personality::Pragmatic), true, Personality::Pragmatic; "personality chosen in the conversation")]
#[test_case(Some(Personality::Friendly), None, false, Personality::Default; "personality feature off")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_default_realtime_backend_prompt(
    configured: Option<Personality>,
    chosen: Option<Personality>,
    personality_enabled: bool,
    expected: Personality,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_default", "instructions": "default" }
        })]],
    ])
    .await;

    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_startup_context =
            Some("controlled startup context".to_string());
        config
            .features
            .set_enabled(Feature::Personality, personality_enabled)
            .expect("test config should allow feature update");
        config.personality = configured;
    });
    let test = builder.build_with_websocket_server(&server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    if chosen.is_some() {
        core_test_support::submit_thread_settings(
            &test.codex,
            ThreadSettingsOverrides {
                personality: chosen,
                ..Default::default()
            },
        )
        .await?;
    }

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    let connections = server.connections();
    assert_eq!(connections.len(), 2);
    let instructions =
        websocket_request_instructions(&connections[1][0]).expect("default session instructions");
    assert!(instructions.starts_with(&format!(
        "{}\n\ncontrolled startup context",
        expected_realtime_backend_prompt(expected)
    )));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_empty_instructions_for_null_or_empty_prompt() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_null", "instructions": "" }
        })]],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_empty", "instructions": "" }
        })]],
    ])
    .await;

    let mut builder = test_codex().with_config(|config| {
        config.experimental_realtime_ws_startup_context = Some(String::new());
    });
    let test = builder.build_with_websocket_server(&server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );

    for prompt in [Some(None), Some(Some(String::new()))] {
        test.codex
            .submit(Op::RealtimeConversationStart(ConversationStartParams {
                model: None,
                output_modality: RealtimeOutputModality::Audio,
                include_startup_context: true,
                prompt,
                realtime_session_id: None,
                voice: None,
                input_mode: RealtimeInputMode::AlwaysListening,
            }))
            .await?;

        let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                realtime_session_id: _,
                payload:
                    RealtimeEvent::SessionUpdated {
                        realtime_session_id: session_id,
                        ..
                    },
            }) => Some(session_id.clone()),
            _ => None,
        })
        .await;
        assert_eq!(
            session_updated,
            test.session_configured.thread_id.to_string()
        );

        test.codex.submit(Op::RealtimeConversationClose).await?;
        let _closed = wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::RealtimeConversationClosed(closed) => Some(closed.clone()),
            _ => None,
        })
        .await;
    }

    let connections = server.connections();
    assert_eq!(connections.len(), 3);
    let null_instructions =
        websocket_request_instructions(&connections[1][0]).expect("null prompt instructions");
    let empty_instructions =
        websocket_request_instructions(&connections[2][0]).expect("empty prompt instructions");
    assert_eq!(null_instructions, empty_instructions);
    assert!(null_instructions.contains("<permissions instructions>"));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_explicit_start_voice() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_voice", "instructions": "backend prompt" }
        })]],
    ])
    .await;
    let test = test_codex().build_with_websocket_server(&server).await?;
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
            voice: Some("cedar".to_string()),
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    let connections = server.connections();
    assert_eq!(
        connections[1][0].body_json()["session"]["audio"]["output"]["voice"],
        "cedar"
    );

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_configured_realtime_voice() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_config_voice", "instructions": "backend prompt" }
        })]],
    ])
    .await;
    let mut builder = test_codex().with_config(|config| {
        config.realtime.voice = Some("marin".to_string());
    });
    let test = builder.build_with_websocket_server(&server).await?;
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
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    let connections = server.connections();
    assert_eq!(
        connections[1][0].body_json()["session"]["audio"]["output"]["voice"],
        "marin"
    );

    server.shutdown().await;
    Ok(())
}

#[test_case(false; "initial start")]
#[test_case(true; "replacement start")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_rejects_unsupported_voice(preserve_active: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![
            vec![json!({"type": "session.updated", "session": {"id": "active"}})],
            vec![],
        ],
    ])
    .await;
    let test = test_codex().build_with_websocket_server(&server).await?;
    assert!(
        server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    if preserve_active {
        test.codex
            .submit(Op::RealtimeConversationStart(ConversationStartParams {
                model: None,
                output_modality: RealtimeOutputModality::Audio,
                include_startup_context: false,
                prompt: None,
                realtime_session_id: Some("active".to_string()),
                voice: None,
                input_mode: RealtimeInputMode::AlwaysListening,
            }))
            .await?;
        wait_for_event(&test.codex, |msg| {
            matches!(msg, EventMsg::RealtimeConversationStarted(_))
        })
        .await;
    }

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: Some("cove".to_string()),
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let error = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::Error(message) | RealtimeEvent::PermanentError(message),
        }) => Some(message.clone()),
        _ => None,
    })
    .await;
    assert!(error.contains("voice `cove` is not supported"), "{error}");
    if preserve_active {
        test.codex
            .submit(Op::RealtimeConversationText(ConversationTextParams {
                request_response: false,
                text: "Still connected".to_string(),
                role: ConversationTextRole::User,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            }))
            .await?;
        wait_for_matching_websocket_request(&server, "text on the preserved session", |request| {
            let body = request.body_json();
            body["type"] == "conversation.item.create"
                && body["item"]["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Still connected"))
        })
        .await;
    }
    assert_eq!(
        server.connections().len(),
        if preserve_active { 2 } else { 1 }
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_experimental_realtime_ws_backend_prompt_override() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_websocket_server(vec![
        vec![],
        vec![vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_override", "instructions": "prompt from config" }
        })]],
    ])
    .await;

    let mut builder = test_codex().with_config(|config| {
        config.experimental_realtime_ws_backend_prompt = Some("prompt from config".to_string());
    });
    let test = builder.build_with_websocket_server(&server).await?;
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
            prompt: Some(Some("prompt from op".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    let connections = server.connections();
    assert_eq!(connections.len(), 2);
    let overridden_instructions = websocket_request_instructions(&connections[1][0])
        .expect("overridden session instructions");
    assert!(overridden_instructions.starts_with("prompt from config"));

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_uses_experimental_realtime_ws_startup_context_override() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated",
        "session": { "id": "sess_custom_context", "instructions": "prompt from config" }
    })]]])
    .await;

    let mut builder = test_codex().with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(realtime_base_url);
            config.experimental_realtime_ws_backend_prompt = Some("prompt from config".to_string());
            config.experimental_realtime_ws_startup_context =
                Some("custom startup context".to_string());
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    assert!(
        startup_server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    seed_recent_thread(
        &test,
        "Recent work: cleaned up startup flows and reviewed websocket routing.",
        "Investigate realtime startup context",
        "custom-context",
    )
    .await?;
    fs::create_dir_all(test.workspace_path("docs"))?;
    fs::write(test.workspace_path("README.md"), "workspace marker")?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("prompt from op".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let startup_context_request = wait_for_matching_websocket_request(
        &realtime_server,
        "startup context request with instructions",
        |request| websocket_request_instructions(request).is_some(),
    )
    .await;
    let instructions = websocket_request_instructions(&startup_context_request)
        .expect("custom startup context request should contain instructions");

    assert!(instructions.starts_with("prompt from config\n\ncustom startup context"));
    assert!(!instructions.contains(STARTUP_CONTEXT_HEADER));
    assert!(!instructions.contains("## Machine / Workspace Map"));

    startup_server.shutdown().await;
    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_disables_realtime_startup_context_with_empty_override() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated",
        "session": { "id": "sess_no_context", "instructions": "prompt from config" }
    })]]])
    .await;

    let mut builder = test_codex().with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(realtime_base_url);
            config.experimental_realtime_ws_backend_prompt = Some("prompt from config".to_string());
            config.experimental_realtime_ws_startup_context = Some(String::new());
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    assert!(
        startup_server
            .wait_for_handshakes(/*expected*/ 1, Duration::from_secs(2))
            .await
    );
    seed_recent_thread(
        &test,
        "Recent work: cleaned up startup flows and reviewed websocket routing.",
        "Investigate realtime startup context",
        "no-context",
    )
    .await?;
    fs::create_dir_all(test.workspace_path("docs"))?;
    fs::write(test.workspace_path("README.md"), "workspace marker")?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("prompt from op".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let startup_context_request = wait_for_matching_websocket_request(
        &realtime_server,
        "startup context disable request with instructions",
        |request| websocket_request_instructions(request).is_some(),
    )
    .await;
    let instructions = websocket_request_instructions(&startup_context_request)
        .expect("startup context disable request should contain instructions");

    assert!(instructions.starts_with("prompt from config\n\n<permissions instructions>"));
    assert!(!instructions.contains(STARTUP_CONTEXT_HEADER));
    assert!(!instructions.contains("## Machine / Workspace Map"));

    startup_server.shutdown().await;
    realtime_server.shutdown().await;
    Ok(())
}

#[test_case(false; "durable")]
#[test_case(true; "ephemeral")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_user_text_turn_is_not_sent_to_realtime(ephemeral: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let api_server = start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &api_server,
        responses::sse(vec![
            responses::ev_response_created("resp_user_text"),
            responses::ev_completed("resp_user_text"),
        ]),
    )
    .await;

    let realtime_server = start_websocket_server(vec![vec![
        vec![
            json!({
                "type": "session.updated",
                "session": { "id": "sess_user_text", "instructions": "backend prompt" }
            }),
            json!({
                "type": "response.output_text.delta",
                "delta": "spoken before typed input"
            }),
        ],
        vec![],
    ]])
    .await;

    let mut builder = test_codex()
        .with_history_mode(ThreadHistoryMode::Paginated)
        .with_config({
            let realtime_base_url = realtime_server.uri().to_string();
            move |config| {
                config.ephemeral = ephemeral;
                config.experimental_realtime_ws_base_url = Some(realtime_base_url);
                config.experimental_realtime_ws_startup_context = Some(String::new());
            }
        });
    let test = builder.build_with_auto_env(&api_server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let session_updated = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) => Some(session_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        session_updated,
        test.session_configured.thread_id.to_string()
    );

    wait_for_event(&test.codex, |event| {
        if let EventMsg::RealtimeConversationRealtime(event) = event {
            match event.payload {
                RealtimeEvent::HistoryItemStarted(_)
                | RealtimeEvent::HistoryTranscriptDelta { .. }
                | RealtimeEvent::HistoryItemCompleted(_) => {}
                RealtimeEvent::OutputTranscriptDelta(_) => return true,
                _ => {}
            }
        }
        false
    })
    .await;

    let user_text = "typed follow-up for realtime";
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: user_text.to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;

    let turn_complete = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnComplete(turn_complete) => Some(turn_complete.clone()),
        _ => None,
    })
    .await;
    assert_eq!(turn_complete.last_agent_message, None);

    let model_user_texts = response_mock.single_request().message_input_texts("user");
    assert!(model_user_texts.iter().any(|text| text == user_text));

    if !ephemeral {
        test.thread_store
            .flush_thread(test.session_configured.thread_id)
            .await?;
        let timeline = test
            .thread_store
            .list_timeline(ListTimelineParams {
                thread_id: test.session_configured.thread_id,
                cursor: None,
                page_size: 100,
            })
            .await?;
        assert_eq!(
            timeline.items.iter().filter_map(|entry| match entry {
                ThreadTimelineEntry::Realtime { item, .. }
                    if matches!(&item.content, ThreadVoiceItemContent::TranscriptSegment { text, .. } if text == "spoken before typed input") => Some("speech"),
                ThreadTimelineEntry::Item { item, .. }
                    if matches!(item.as_ref(), codex_app_server_protocol::ThreadItem::UserMessage { .. }) => Some("typed input"),
                _ => None,
            }).collect::<Vec<_>>(),
            vec!["speech", "typed input"]
        );
    }

    let realtime_connections = realtime_server.connections();
    assert_eq!(realtime_connections.len(), 1);
    assert_eq!(realtime_connections[0].len(), 1);
    assert_eq!(
        realtime_connections[0][0].body_json()["type"].as_str(),
        Some("session.update")
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn realtime_v2_noop_tool_call_returns_empty_function_output_without_response() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let api_server = start_mock_server().await;
    let realtime_server = start_websocket_server(vec![vec![
        vec![
            json!({
                "type": "session.updated",
                "session": { "id": "sess_silent", "instructions": "backend prompt" }
            }),
            json!({
                "type": "conversation.item.done",
                "item": {
                    "id": "item_silent",
                    "type": "function_call",
                    "name": "remain_silent",
                    "call_id": "call_silent",
                    "arguments": "{}"
                }
            }),
        ],
        vec![],
    ]])
    .await;

    let mut builder = test_codex().with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(realtime_base_url);
        }
    });
    let test = builder.build(&api_server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let _ = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload: RealtimeEvent::NoopRequested(RealtimeNoopRequested { call_id, .. }),
        }) if call_id == "call_silent" => Some(()),
        _ => None,
    })
    .await;

    let function_output = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 1)
        .await;
    let mut function_output = function_output.body_json();
    // JT names every item it creates.
    assert!(function_output["item"]["id"].is_string());
    function_output["item"]
        .as_object_mut()
        .expect("item")
        .remove("id");
    assert_eq!(
        function_output,
        json!({
            "type": "conversation.item.create",
            "event_id": "jt_context_0",
            "item": {
                "type": "function_call_output",
                "call_id": "call_silent",
                "output": ""
            }
        })
    );

    let realtime_response_create = timeout(Duration::from_millis(200), async {
        wait_for_matching_websocket_request(
            &realtime_server,
            "unexpected realtime response request for noop tool call",
            |request| request.body_json()["type"].as_str() == Some("response.create"),
        )
        .await
    })
    .await;
    assert!(
        realtime_response_create.is_err(),
        "noop tool calls should not request a realtime response"
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbound_conversation_item_does_not_start_turn_and_still_forwards_audio() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let api_server = start_mock_server().await;

    let realtime_server = start_websocket_server(vec![vec![vec![
        json!({
            "type": "session.updated",
            "session": { "id": "sess_ignore_item", "instructions": "backend prompt" }
        }),
        json!({
            "type": "conversation.item.added",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "text", "text": "echoed local text"}]
            }
        }),
        json!({
            "type": "response.output_audio.delta",
            "delta": "AQID",
            "sample_rate": 24000,
            "channels": 1
        }),
    ]]])
    .await;

    let mut builder = test_codex().with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(realtime_base_url);
        }
    });
    let test = builder.build(&api_server).await?;

    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: true,
            prompt: Some(Some("backend prompt".to_string())),
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let _ = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            realtime_session_id: _,
            payload:
                RealtimeEvent::SessionUpdated {
                    realtime_session_id: session_id,
                    ..
                },
        }) if *session_id == test.session_configured.thread_id.to_string() => Some(()),
        _ => None,
    })
    .await;

    let audio_out = tokio::time::timeout(
        Duration::from_millis(500),
        wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                realtime_session_id: _,
                payload: RealtimeEvent::AudioOut(frame),
            }) => Some(frame.clone()),
            _ => None,
        }),
    )
    .await
    .expect("timed out waiting for realtime audio after conversation item");
    assert_eq!(audio_out.data, "AQID");

    let unexpected_turn_started = tokio::time::timeout(
        Duration::from_millis(200),
        wait_for_event_match(&test.codex, |msg| match msg {
            EventMsg::TurnStarted(_) => Some(()),
            _ => None,
        }),
    )
    .await;
    assert!(unexpected_turn_started.is_err());

    realtime_server.shutdown().await;
    Ok(())
}
