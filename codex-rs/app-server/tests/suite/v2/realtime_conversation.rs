use anyhow::Context;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_mock_responses_server_sequence_unchecked;
use codex_app_server_protocol::DynamicToolCallOutputContentItem;
use codex_app_server_protocol::DynamicToolCallResponse;
use codex_app_server_protocol::DynamicToolFunctionSpec;
use codex_app_server_protocol::DynamicToolSpec;
use codex_app_server_protocol::ItemCompletedNotification;
use codex_app_server_protocol::ItemStartedNotification;
use codex_app_server_protocol::LocalServerRequest as ServerRequest;
use codex_app_server_protocol::LocalThreadResumeParams as ThreadResumeParams;
use codex_app_server_protocol::LocalThreadResumeResponse as ThreadResumeResponse;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalThreadVoiceStartParams;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadListParams;
use codex_app_server_protocol::ThreadListResponse;
use codex_app_server_protocol::ThreadTimelineEntry;
use codex_app_server_protocol::ThreadTimelineListParams;
use codex_app_server_protocol::ThreadTimelineListResponse;
use codex_app_server_protocol::ThreadVoiceAppendAudioParams;
use codex_app_server_protocol::ThreadVoiceAppendAudioResponse;
use codex_app_server_protocol::ThreadVoiceAppendSpeechParams;
use codex_app_server_protocol::ThreadVoiceAppendSpeechResponse;
use codex_app_server_protocol::ThreadVoiceAppendTextParams;
use codex_app_server_protocol::ThreadVoiceAppendTextResponse;
use codex_app_server_protocol::ThreadVoiceAudioChunk;
use codex_app_server_protocol::ThreadVoiceErrorKind;
use codex_app_server_protocol::ThreadVoiceEvent;
use codex_app_server_protocol::ThreadVoiceEventNotification;
use codex_app_server_protocol::ThreadVoiceInputModeParams;
use codex_app_server_protocol::ThreadVoiceInputModeResponse;
use codex_app_server_protocol::ThreadVoiceItem;
use codex_app_server_protocol::ThreadVoiceItemCompletedNotification;
use codex_app_server_protocol::ThreadVoiceItemContent;
use codex_app_server_protocol::ThreadVoiceItemStartedNotification;
use codex_app_server_protocol::ThreadVoiceItemTranscriptDeltaNotification;
use codex_app_server_protocol::ThreadVoiceListVoicesParams;
use codex_app_server_protocol::ThreadVoiceListVoicesResponse;
use codex_app_server_protocol::ThreadVoiceStartResponse;
use codex_app_server_protocol::ThreadVoiceStopParams;
use codex_app_server_protocol::ThreadVoiceStopResponse;
use codex_app_server_protocol::ThreadVoiceVoiceTurnParams;
use codex_app_server_protocol::ThreadVoiceVoiceTurnResponse;
use codex_app_server_protocol::ToolCallStatus;
use codex_app_server_protocol::UserInput as V2UserInput;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use core_test_support::responses::WebSocketConnectionConfig;
use core_test_support::responses::WebSocketRequest;
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::start_websocket_server;
use core_test_support::responses::start_websocket_server_with_headers;
use core_test_support::responses::without_realtime_event_id;
use core_test_support::responses::without_realtime_item_id;
use core_test_support::skip_if_no_network;
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use test_case::test_case;
use tokio::time::timeout;
use uuid::Uuid;
use wiremock::MockServer;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const STARTUP_CONTEXT_HEADER: &str = "Startup context from Codex.";

#[derive(Debug, Clone, Copy)]
enum StartupContextConfig<'a> {
    Generated,
    Override(&'a str),
}

#[derive(Debug, Clone, Copy)]
enum RealtimeTestSandbox {
    ReadOnly,
}

impl RealtimeTestSandbox {
    fn config_value(self) -> &'static str {
        match self {
            RealtimeTestSandbox::ReadOnly => "read-only",
        }
    }
}

// Scripted SSE responses for normal turns used to prepare thread history.
struct MainLoopResponsesScript {
    responses: Vec<String>,
}

// Scripted server events for the direct realtime sideband WebSocket. This mock is the realtime
// session app-server joins after call creation.
struct RealtimeSidebandScript {
    connections: Vec<WebSocketConnectionConfig>,
}

struct RealtimeE2eHarness {
    mcp: TestAppServer,
    codex_home: TempDir,
    _main_loop_responses_server: MockServer,
    realtime_server: WebSocketTestServer,
    thread_id: String,
}

impl RealtimeE2eHarness {
    // Owns the full mocked app-server realtime route: MCP client, Responses mocks, WebRTC call
    // creation capture, sideband WebSocket server, login, config, and a started thread.
    async fn new(
        main_loop: MainLoopResponsesScript,
        realtime_sideband: RealtimeSidebandScript,
    ) -> Result<Self> {
        let main_loop_responses_server =
            create_mock_responses_server_sequence_unchecked(main_loop.responses).await;
        Self::new_with_main_loop_responses_server_and_sandbox(
            main_loop_responses_server,
            realtime_sideband,
            RealtimeTestSandbox::ReadOnly,
        )
        .await
    }

    async fn new_with_main_loop_responses_server_and_sandbox(
        main_loop_responses_server: MockServer,
        realtime_sideband: RealtimeSidebandScript,
        sandbox: RealtimeTestSandbox,
    ) -> Result<Self> {
        let realtime_server =
            start_websocket_server_with_headers(realtime_sideband.connections).await;
        let codex_home = TempDir::new()?;
        create_config_toml_with_sandbox(
            codex_home.path(),
            &main_loop_responses_server.uri(),
            realtime_server.uri(),
            StartupContextConfig::Override("startup context"),
            sandbox,
        )?;

        let mut mcp = TestAppServer::builder()
            .with_codex_home(codex_home.path())
            .build_initialized_with_timeout(DEFAULT_TIMEOUT)
            .await?;
        login_with_api_key(&mut mcp, "sk-test-key").await?;

        let thread_start_request_id = mcp
            .send_thread_start_request_with_auto_env(ThreadStartParams::default())
            .await?;
        let thread_start: ThreadStartResponse =
            timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

        Ok(Self {
            mcp,
            codex_home,
            _main_loop_responses_server: main_loop_responses_server,
            realtime_server,
            thread_id: thread_start.thread.id,
        })
    }

    async fn start_websocket_realtime(&mut self) -> Result<ThreadVoiceEventNotification> {
        self.start_websocket_realtime_in(/*input_mode*/ None).await
    }

    async fn start_websocket_realtime_in(
        &mut self,
        input_mode: Option<RealtimeInputMode>,
    ) -> Result<ThreadVoiceEventNotification> {
        let start_request_id = self
            .mcp
            .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
                thread_id: self.thread_id.clone(),
                model: None,
                output_modality: RealtimeOutputModality::Audio,
                include_startup_context: None,
                prompt: Some(Some("backend prompt".to_string())),
                voice_session_id: None,
                voice: None,
                input_mode,
            })
            .await?;
        let _: ThreadVoiceStartResponse =
            timeout(DEFAULT_TIMEOUT, self.mcp.read_response(start_request_id)).await??;

        self.read_voice_event("ready").await
    }

    async fn voice_turn(
        &mut self,
        thread_id: String,
        action: RealtimeVoiceTurnAction,
    ) -> Result<()> {
        let request_id = self
            .mcp
            .send_thread_realtime_voice_turn_request(ThreadVoiceVoiceTurnParams {
                thread_id,
                action,
            })
            .await?;
        let _: ThreadVoiceVoiceTurnResponse =
            timeout(DEFAULT_TIMEOUT, self.mcp.read_response(request_id)).await??;
        Ok(())
    }

    async fn read_notification<T: DeserializeOwned>(&mut self, method: &str) -> Result<T> {
        read_notification(&mut self.mcp, method).await
    }

    async fn read_voice_event(&mut self, event_type: &str) -> Result<ThreadVoiceEventNotification> {
        read_voice_event(&mut self.mcp, event_type).await
    }

    /// Returns the nth JSON message app-server wrote to the fake Realtime API
    /// sideband websocket.
    async fn sideband_outbound_request(&self, request_index: usize) -> Value {
        timeout(
            DEFAULT_TIMEOUT,
            self.realtime_server
                .wait_for_request(/*connection_index*/ 0, request_index),
        )
        .await
        .expect("realtime sideband request should arrive before timeout")
        .body_json()
    }

    async fn append_audio(&mut self, thread_id: String) -> Result<()> {
        let request_id = self
            .mcp
            .send_thread_realtime_append_audio_request(ThreadVoiceAppendAudioParams {
                thread_id,
                audio: ThreadVoiceAudioChunk {
                    position: None,
                    data: "BQYH".to_string(),
                    sample_rate: 24_000,
                    num_channels: 1,
                    samples_per_channel: Some(480),
                    item_id: None,
                },
            })
            .await?;
        let _: ThreadVoiceAppendAudioResponse =
            timeout(DEFAULT_TIMEOUT, self.mcp.read_response(request_id)).await??;
        Ok(())
    }

    async fn append_text(
        &mut self,
        thread_id: String,
        text: &str,
        request_response: bool,
    ) -> Result<()> {
        let request_id = self
            .mcp
            .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
                request_response,
                clicked: false,
                thread_id,
                text: text.to_string(),
                role: ConversationTextRole::User,
                client_user_message_id: None,
                attachments: None,
            })
            .await?;
        let _: ThreadVoiceAppendTextResponse =
            timeout(DEFAULT_TIMEOUT, self.mcp.read_response(request_id)).await??;
        Ok(())
    }

    async fn append_speech(&mut self, thread_id: String, text: &str) -> Result<()> {
        let request_id = self
            .mcp
            .send_thread_realtime_append_speech_request(ThreadVoiceAppendSpeechParams {
                thread_id,
                text: text.to_string(),
            })
            .await?;
        let _: ThreadVoiceAppendSpeechResponse =
            timeout(DEFAULT_TIMEOUT, self.mcp.read_response(request_id)).await??;
        Ok(())
    }

    /// Polls `thread/list` until the harness thread appears with a preview.
    async fn wait_for_listed_preview(&mut self) -> Result<String> {
        let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
        loop {
            let request_id = self
                .mcp
                .send_thread_list_request(ThreadListParams {
                    originators: None,
                    cursor: None,
                    limit: None,
                    sort_key: None,
                    sort_direction: None,
                    model_providers: None,
                    source_kinds: None,
                    archived: None,
                    section_id: None,
                    project_id: None,
                    cwd: None,
                    use_state_db_only: false,
                    search_term: None,
                    parent_thread_id: None,
                    ancestor_thread_id: None,
                })
                .await?;
            let listed: ThreadListResponse =
                timeout(DEFAULT_TIMEOUT, self.mcp.read_response(request_id)).await??;
            if let Some(thread) = listed
                .data
                .into_iter()
                .find(|thread| thread.id == self.thread_id)
            {
                return Ok(thread.preview);
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "realtime thread was never listed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    async fn shutdown(self) {
        self.realtime_server.shutdown().await;
    }
}

fn main_loop_responses(responses: Vec<String>) -> MainLoopResponsesScript {
    MainLoopResponsesScript { responses }
}

fn no_main_loop_responses() -> MainLoopResponsesScript {
    main_loop_responses(Vec::new())
}

fn realtime_sideband(connections: Vec<WebSocketConnectionConfig>) -> RealtimeSidebandScript {
    RealtimeSidebandScript { connections }
}

fn realtime_sideband_connection(
    realtime_server_events: Vec<Vec<Value>>,
) -> WebSocketConnectionConfig {
    WebSocketConnectionConfig {
        requests: realtime_server_events,
        response_headers: Vec::new(),
        accept_delay: None,
        close_after_requests: true,
    }
}

fn open_realtime_sideband_connection(
    realtime_server_events: Vec<Vec<Value>>,
) -> WebSocketConnectionConfig {
    WebSocketConnectionConfig {
        close_after_requests: false,
        ..realtime_sideband_connection(realtime_server_events)
    }
}

fn session_updated(realtime_session_id: &str) -> Value {
    json!({
        "type": "session.updated",
        "session": { "id": realtime_session_id, "instructions": "backend prompt" }
    })
}

#[tokio::test]
async fn realtime_conversation_streams_timeline_items() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let realtime_server = start_websocket_server(vec![vec![vec![
        session_updated("voice-1"),
        json!({ "type": "response.output_text.delta", "delta": "hello" }),
        json!({
            "type": "response.output_text.done",
            "text": "a substantially different final revision"
        }),
    ]]])
    .await;
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build()
        .await?;
    mcp.initialize().await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_request = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            ..Default::default()
        })
        .await?;
    let thread: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_request)).await??;
    let request = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread.thread.id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: None,
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;

    let session_started = read_notification::<ThreadVoiceItemStartedNotification>(
        &mut mcp,
        "thread/voice/item/started",
    )
    .await?;
    let session_completed = read_notification::<ThreadVoiceItemCompletedNotification>(
        &mut mcp,
        "thread/voice/item/completed",
    )
    .await?;
    assert_eq!(session_started.item, session_completed.item);
    assert_eq!(
        Uuid::parse_str(&session_started.item.id)?.get_version_num(),
        7
    );
    assert!(matches!(
        session_completed.item.content,
        ThreadVoiceItemContent::VoiceSessionStarted
    ));

    let started = read_notification::<ThreadVoiceItemStartedNotification>(
        &mut mcp,
        "thread/voice/item/started",
    )
    .await?;
    let delta = read_notification::<ThreadVoiceItemTranscriptDeltaNotification>(
        &mut mcp,
        "thread/voice/item/transcript/delta",
    )
    .await?;
    let completed = read_notification::<ThreadVoiceItemCompletedNotification>(
        &mut mcp,
        "thread/voice/item/completed",
    )
    .await?;
    assert_eq!(Uuid::parse_str(&started.item.id)?.get_version_num(), 7);
    assert_ne!(started.item.id, session_started.item.id);
    assert_eq!(delta.item_id, started.item.id);
    assert_eq!(completed.item.id, started.item.id);
    assert_eq!(delta.delta, "hello");
    assert!(matches!(
        &completed.item.content,
        ThreadVoiceItemContent::TranscriptSegment { text, .. } if text == "hello"
    ));

    let closed = read_notification::<ThreadVoiceItemCompletedNotification>(
        &mut mcp,
        "thread/voice/item/completed",
    )
    .await?;
    let _ = read_voice_event(&mut mcp, "close").await?;
    let request = mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id: thread.thread.id,
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let page: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    let persisted = page
        .data
        .into_iter()
        .filter_map(|entry| match entry {
            ThreadTimelineEntry::Realtime { item, .. } => Some(item),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        persisted,
        vec![session_completed.item, completed.item, closed.item]
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_conversation_streams_v2_notifications() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(vec![]).await;
    let realtime_server = start_websocket_server(vec![vec![
        vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_backend", "instructions": "backend prompt" }
        })],
        vec![],
        vec![],
        vec![
            json!({
                "type": "response.output_audio.delta",
                "delta": "AQID",
                "sample_rate": 24_000,
                "channels": 1,
                "samples_per_channel": 512
            }),
            json!({
                "type": "conversation.item.added",
                "item": {
                    "id": "item_hi",
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "hi" }]
                }
            }),
            json!({
                "type": "conversation.item.input_audio_transcription.delta",
                "delta": "delegate now"
            }),
            json!({
                "type": "response.output_text.delta",
                "delta": "working"
            }),
            json!({
                "type": "response.output_text.done",
                "text": "working on it"
            }),
            json!({
                "type": "conversation.item.done",
                "item": {
                    "id": "item_assistant_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "working on it" }]
                }
            }),
            json!({
                "type": "error",
                "message": "upstream boom"
            }),
        ],
    ]])
    .await;

    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_start_request_id = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            ..Default::default()
        })
        .await?;
    let thread_start: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

    let start_request_id = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_start.thread.id.clone(),
            model: Some("realtime-treatment-model".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: None,
            voice_session_id: None,
            voice: Some("cedar".to_string()),
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request_id)).await??;

    let started = read_voice_event(&mut mcp, "ready").await?;
    assert_eq!(started.thread_id, thread_start.thread.id);
    assert!(started.voice_session_id.is_some());

    let startup_context_request = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 0)
        .await;
    assert_eq!(
        startup_context_request.body_json()["type"].as_str(),
        Some("session.update")
    );
    assert_eq!(
        startup_context_request.body_json()["session"]["audio"]["output"]["voice"],
        "cedar"
    );
    assert_eq!(
        realtime_server.single_handshake().uri(),
        "/v1/realtime?model=realtime-treatment-model"
    );
    assert_eq!(
        startup_context_request.body_json()["session"]["output_modalities"],
        json!(["audio"])
    );
    let startup_context_instructions =
        startup_context_request.body_json()["session"]["instructions"]
            .as_str()
            .context("expected startup context instructions")?
            .to_string();
    assert!(startup_context_instructions.starts_with("backend prompt"));
    assert!(startup_context_instructions.contains("<permissions instructions>"));
    assert!(startup_context_instructions.contains("<environment_context>"));

    let audio_append_request_id = mcp
        .send_thread_realtime_append_audio_request(ThreadVoiceAppendAudioParams {
            thread_id: started.thread_id.clone(),
            audio: ThreadVoiceAudioChunk {
                position: None,
                data: "BQYH".to_string(),
                sample_rate: 24_000,
                num_channels: 1,
                samples_per_channel: Some(480),
                item_id: None,
            },
        })
        .await?;
    let _: ThreadVoiceAppendAudioResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(audio_append_request_id)).await??;

    let text_append_request_id = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: started.thread_id.clone(),
            text: "hello".to_string(),
            role: ConversationTextRole::Developer,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(text_append_request_id)).await??;

    let assistant_append_request_id = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: started.thread_id.clone(),
            text: "welcome back".to_string(),
            role: ConversationTextRole::Assistant,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse = timeout(
        DEFAULT_TIMEOUT,
        mcp.read_response(assistant_append_request_id),
    )
    .await??;

    let output_audio = read_voice_event(&mut mcp, "audio").await?;
    assert_eq!(voice_audio(&output_audio).data, "AQID");
    assert_eq!(voice_audio(&output_audio).sample_rate, 24_000);
    assert_eq!(voice_audio(&output_audio).num_channels, 1);
    assert_eq!(voice_audio(&output_audio).samples_per_channel, Some(512));

    let item_added = read_voice_event(&mut mcp, "itemAdded").await?;
    assert_eq!(item_added.thread_id, output_audio.thread_id);
    assert_eq!(
        item_added.event,
        ThreadVoiceEvent::ItemAdded {
            item_id: "item_hi".to_string(),
            kind: codex_protocol::protocol::RealtimeItemKind::AssistantMessage,
        }
    );

    let first_transcript_delta = read_voice_event(&mut mcp, "transcriptDelta").await?;
    assert_eq!(first_transcript_delta.thread_id, output_audio.thread_id);
    assert_eq!(voice_transcript(&first_transcript_delta).0, "user");
    assert_eq!(voice_transcript(&first_transcript_delta).1, "delegate now");

    let second_transcript_delta = read_voice_event(&mut mcp, "transcriptDelta").await?;
    assert_eq!(second_transcript_delta.thread_id, output_audio.thread_id);
    assert_eq!(voice_transcript(&second_transcript_delta).0, "assistant");
    assert_eq!(voice_transcript(&second_transcript_delta).1, "working");

    let final_transcript_done = read_voice_event(&mut mcp, "transcriptDone").await?;
    assert_eq!(final_transcript_done.thread_id, output_audio.thread_id);
    assert_eq!(voice_transcript(&final_transcript_done).0, "assistant");
    assert_eq!(voice_transcript(&final_transcript_done).1, "working on it");

    let realtime_error = read_voice_event(&mut mcp, "error").await?;
    assert_eq!(realtime_error.thread_id, output_audio.thread_id);
    assert_eq!(voice_error(&realtime_error).1, "upstream boom");

    let closed = read_voice_event(&mut mcp, "close").await?;
    assert_eq!(closed.thread_id, output_audio.thread_id);
    assert_eq!(voice_close_reason(&closed), Some("error"));

    let history_request = mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id: thread_start.thread.id.clone(),
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let history: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(history_request)).await??;
    assert!(matches!(
        history.data.first(),
        Some(ThreadTimelineEntry::Realtime {
            item: ThreadVoiceItem {
                content: ThreadVoiceItemContent::VoiceSessionStarted,
                ..
            },
            ..
        })
    ));
    assert!(history.data.iter().any(|entry| matches!(
        entry,
        ThreadTimelineEntry::Realtime {
            item: ThreadVoiceItem {
                content: ThreadVoiceItemContent::TranscriptSegment { .. },
                created_at_ms: _,
                ..
            },
            ..
        }
    )));
    assert!(history.data.iter().any(|entry| matches!(
        entry,
        ThreadTimelineEntry::Realtime {
            item: ThreadVoiceItem {
                content: ThreadVoiceItemContent::VoiceSessionClosed { .. },
                ..
            },
            ..
        }
    )));

    let connections = realtime_server.connections();
    assert_eq!(connections.len(), 1);
    let connection = &connections[0];
    assert_eq!(connection.len(), 4);
    assert_eq!(
        connection[0].body_json()["type"].as_str(),
        Some("session.update")
    );
    assert_eq!(
        connection[0].body_json()["session"]["instructions"].as_str(),
        Some(startup_context_instructions.as_str()),
    );
    let text_requests = connection
        .iter()
        .map(WebSocketRequest::body_json)
        .filter(|request| request["type"] == "conversation.item.create")
        .map(|request| {
            let mut request = without_realtime_event_id(&request);
            request["item"] = without_realtime_item_id(&request["item"]);
            request
        })
        .collect::<Vec<_>>();
    assert_eq!(text_requests.len(), 2);
    assert_eq!(
        text_requests[0],
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "system",
                "content": [{
                    "type": "input_text",
                    "text": "hello",
                }],
            },
        })
    );
    assert_eq!(
        text_requests[1],
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "assistant",
                "content": [{
                    "type": "output_text",
                    "text": "welcome back",
                }],
            },
        })
    );
    let mut request_types = [
        connection[1].body_json()["type"]
            .as_str()
            .context("expected websocket request type")?
            .to_string(),
        connection[2].body_json()["type"]
            .as_str()
            .context("expected websocket request type")?
            .to_string(),
        connection[3].body_json()["type"]
            .as_str()
            .context("expected websocket request type")?
            .to_string(),
    ];
    request_types.sort();
    assert_eq!(
        request_types,
        [
            "conversation.item.create".to_string(),
            "conversation.item.create".to_string(),
            "input_audio_buffer.append".to_string(),
        ]
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_start_can_skip_startup_context() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let realtime_server = start_websocket_server(vec![vec![vec![json!({
        "type": "session.updated",
        "session": { "id": "sess_backend", "instructions": "backend prompt" }
    })]]])
    .await;

    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_start_request_id = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread_start: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

    let start_request_id = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_start.thread.id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: Some(false),
            prompt: None,
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request_id)).await??;

    read_voice_event(&mut mcp, "ready").await?;

    let startup_context_request = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 0)
        .await;
    let startup_context_body = startup_context_request.body_json();
    let instructions = startup_context_body["session"]["instructions"]
        .as_str()
        .context("expected realtime instructions")?;
    assert!(instructions.starts_with("backend prompt\n\n"));
    assert!(instructions.contains("<permissions instructions>"));
    assert!(!instructions.contains(STARTUP_CONTEXT_HEADER));

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_text_output_modality_requests_text_output_and_final_transcript() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let realtime_server = start_websocket_server(vec![vec![vec![
        json!({
            "type": "session.updated",
            "session": { "id": "sess_text", "instructions": "backend prompt" }
        }),
        json!({
            "type": "response.output_text.delta",
            "delta": "hello "
        }),
        json!({
            "type": "response.output_text.delta",
            "delta": "world"
        }),
        json!({
            "type": "response.output_audio_transcript.done",
            "transcript": "hello world"
        }),
        json!({
            "type": "conversation.item.done",
            "item": {
                "id": "item_output_1",
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "hello world"}]
            }
        }),
    ]]])
    .await;

    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_start_request_id = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread_start: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

    let start_request_id = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_start.thread.id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: None,
            prompt: None,
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request_id)).await??;

    let session_update = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 0)
        .await;
    assert_eq!(
        session_update.body_json()["session"]["output_modalities"],
        json!(["text"])
    );

    let first_delta = read_voice_event(&mut mcp, "transcriptDelta").await?;
    let second_delta = read_voice_event(&mut mcp, "transcriptDelta").await?;
    let done = read_voice_event(&mut mcp, "transcriptDone").await?;
    assert_eq!(
        vec![first_delta, second_delta],
        vec![
            assistant_transcript(&thread_start.thread.id, "hello ", false),
            assistant_transcript(&thread_start.thread.id, "world", false),
        ]
    );
    assert_eq!(
        done,
        assistant_transcript(&thread_start.thread.id, "hello world", true)
    );
    assert!(
        timeout(
            Duration::from_millis(200),
            mcp.read_voice_event("transcriptDone"),
        )
        .await
        .is_err(),
        "should not emit duplicate transcript done from audio transcript done"
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_list_voices_returns_supported_names() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        "http://127.0.0.1:1",
        "ws://127.0.0.1:1",
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;

    let request_id = mcp
        .send_thread_realtime_list_voices_request(ThreadVoiceListVoicesParams {})
        .await?;
    let response: ThreadVoiceListVoicesResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request_id)).await??;

    assert_eq!(
        response,
        ThreadVoiceListVoicesResponse {
            voices: [
                "marin", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse",
                "cedar",
            ]
            .map(str::to_string)
            .to_vec(),
        }
    );

    Ok(())
}

#[tokio::test]
async fn realtime_conversation_stop_emits_closed_notification() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let realtime_server = start_websocket_server(vec![vec![
        vec![json!({
            "type": "session.updated",
            "session": { "id": "sess_backend", "instructions": "backend prompt" }
        })],
        vec![],
    ]])
    .await;

    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_start_request_id = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread_start: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

    let start_request_id = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_start.thread.id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: Some(Some("backend prompt".to_string())),
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request_id)).await??;

    let started = read_voice_event(&mut mcp, "ready").await?;

    let stop_request_id = mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: started.thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(stop_request_id)).await??;

    let closed = read_voice_event(&mut mcp, "close").await?;
    assert_eq!(closed.thread_id, started.thread_id);
    assert!(matches!(
        voice_close_reason(&closed),
        Some("requested" | "transport_closed")
    ));

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_typed_input_gives_the_thread_a_preview() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_typed_preview")],
            vec![],
        ])]),
    )
    .await?;
    harness.start_websocket_realtime().await?;

    harness
        .append_text(
            harness.thread_id.clone(),
            "Plan the cobalt launch",
            /*request_response*/ false,
        )
        .await?;

    assert_eq!(
        harness.wait_for_listed_preview().await?,
        "Plan the cobalt launch"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_spoken_input_gives_the_thread_a_preview() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![vec![
            session_updated("sess_spoken_preview"),
            json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "voice_1",
                "transcript": "Remind me about the violet notebook"
            }),
        ]])]),
    )
    .await?;
    harness.start_websocket_realtime().await?;

    assert_eq!(
        harness.wait_for_listed_preview().await?,
        "Remind me about the violet notebook"
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_conversation_reads_back_through_the_timeline() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let mut script = vec![vec![
        session_updated("sess_read_back"),
        json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "item_id": "voice_1",
            "transcript": "Look up violet"
        }),
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_audio_transcript.delta", "delta":"Checking."}),
        json!({"type":"response.output_audio_transcript.done", "transcript":"Checking."}),
        json!({"type":"response.output_item.done", "item":{
            "type":"function_call", "status":"completed", "id":"item_lookup_1",
            "call_id":"lookup_1", "name":"lookup",
            "arguments": json!({"value":"violet"}).to_string()
        }}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ]];
    script.extend(vec![Vec::new(); 64]);
    let realtime_server =
        start_websocket_server_with_headers(vec![open_realtime_sideband_connection(script)]).await;
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Override("startup context"),
    )?;
    // Voice calls the conversation's own tool, which its settings expose to it.
    let config_path = codex_home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?;
    std::fs::write(
        &config_path,
        config.replace(
            "[realtime]\ntype = \"conversational\"",
            "[realtime]\ntype = \"conversational\"\ntool_exposure = { lookup = true }",
        ),
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_request = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams {
            dynamic_tools: Some(vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })]),
            ..Default::default()
        })
        .await?;
    let thread: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_request)).await??;
    let thread_id = thread.thread.id;

    let request = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: Some(Some("backend prompt".to_string())),
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;

    let tool_request = timeout(DEFAULT_TIMEOUT, mcp.read_stream_until_request_message()).await??;
    let ServerRequest::DynamicToolCall { request_id, .. } = tool_request else {
        panic!("expected DynamicToolCall request, got {tool_request:?}");
    };
    mcp.send_response(
        request_id,
        serde_json::to_value(DynamicToolCallResponse {
            content_items: vec![DynamicToolCallOutputContentItem::InputText {
                text: "Violet result.".to_string(),
            }],
            success: true,
        })?,
    )
    .await?;
    let _: ItemCompletedNotification = read_notification(&mut mcp, "item/completed").await?;

    let request = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: thread_id.clone(),
            text: "Now amber".to_string(),
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;

    let request = mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse = timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    let _ = read_voice_event(&mut mcp, "close").await?;

    let request = mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id,
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let page: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    // The Voice view shows Realtime records, and an item only where a promotion points at it.
    let promoted = |item_id: &str| {
        page.data.iter().find_map(|entry| match entry {
            ThreadTimelineEntry::Item { item, .. } if item.id() == item_id => {
                Some(match item.as_ref() {
                    ThreadItem::UserMessage { content, .. } => match content.as_slice() {
                        [V2UserInput::Text { text, .. }] => format!("typed: {text}"),
                        other => format!("{other:?}"),
                    },
                    ThreadItem::DynamicToolCall {
                        tool,
                        content_items,
                        ..
                    } => format!("tool {tool}: {content_items:?}"),
                    other => format!("{other:?}"),
                })
            }
            _ => None,
        })
    };
    let read_back = page
        .data
        .iter()
        .filter_map(|entry| match entry {
            ThreadTimelineEntry::Realtime { item, .. } => match &item.content {
                ThreadVoiceItemContent::TranscriptSegment { role, text } => {
                    Some(format!("{role:?} said: {text}"))
                }
                ThreadVoiceItemContent::BemItemPromoted { item_id, .. } => promoted(item_id),
                other => Some(format!("{other:?}")),
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        read_back,
        vec![
            "VoiceSessionStarted",
            "User said: Look up violet",
            "Assistant said: Checking.",
            "tool lookup: Some([InputText { text: \"Violet result.\" }])",
            "typed: Now amber",
            "VoiceSessionClosed { outcome: Ended }",
        ]
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_tool_jt_calls_reads_back_as_it_showed_live() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let mut script = vec![vec![
        session_updated("sess_tool_rows"),
        json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "item_id": "voice_1",
            "transcript": "Never mind"
        }),
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_audio_transcript.delta", "delta":"Okay."}),
        json!({"type":"response.output_audio_transcript.done", "transcript":"Okay."}),
        json!({"type":"response.output_item.done", "item":{
            "type":"function_call", "status":"completed", "id":"item_wait_1",
            "call_id":"wait_1", "name":"manage_delegation",
            "arguments": json!({"action":"status"}).to_string()
        }}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ]];
    script.extend(vec![Vec::new(); 64]);
    let realtime_server =
        start_websocket_server_with_headers(vec![open_realtime_sideband_connection(script)]).await;
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Override("startup context"),
    )?;
    let config_path = codex_home.path().join("config.toml");
    let config = std::fs::read_to_string(&config_path)?;
    std::fs::write(
        &config_path,
        config.replace(
            "[realtime]\ntype = \"conversational\"",
            "[realtime]\ntype = \"conversational\"\ntool_exposure = { manage_delegation = true }",
        ),
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;

    let thread_request = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_request)).await??;
    let thread_id = thread.thread.id;
    let request = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: Some(Some("backend prompt".to_string())),
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;

    // Live: the call shows from its start and ends with its outcome.
    let started: ItemStartedNotification = read_notification(&mut mcp, "item/started").await?;
    assert!(
        matches!(&started.item, ThreadItem::ToolCall { id, status: ToolCallStatus::InProgress, .. } if id == "wait_1"),
        "{started:?}"
    );
    let completed: ItemCompletedNotification =
        read_notification(&mut mcp, "item/completed").await?;
    let ThreadItem::ToolCall { id, tool, .. } = &completed.item else {
        panic!("expected the call's item, got {completed:?}");
    };
    assert_eq!(
        (id.as_str(), tool.as_str()),
        ("wait_1", "manage_delegation")
    );

    let request = mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse = timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    let _ = read_voice_event(&mut mcp, "close").await?;

    let request = mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id,
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let page: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    // History places the same item, as it ended, where it showed live.
    let read_back = page
        .data
        .iter()
        .filter_map(|entry| match entry {
            ThreadTimelineEntry::Realtime { item, .. } => match &item.content {
                ThreadVoiceItemContent::TranscriptSegment { role, text } => {
                    Some(format!("{role:?} said: {text}"))
                }
                ThreadVoiceItemContent::BemItemPromoted { item_id, .. } => {
                    page.data.iter().find_map(|entry| match entry {
                        ThreadTimelineEntry::Item { item, .. } if item.id() == item_id => {
                            assert_eq!(item.as_ref(), &completed.item);
                            Some(format!("call {item_id}"))
                        }
                        _ => None,
                    })
                }
                other => Some(format!("{other:?}")),
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        read_back,
        vec![
            "VoiceSessionStarted",
            "User said: Never mind",
            "Assistant said: Okay.",
            "call wait_1",
            "VoiceSessionClosed { outcome: Ended }",
        ]
    );

    realtime_server.shutdown().await;
    Ok(())
}

#[test_case(true; "memory enabled")]
#[test_case(false; "memory off by default")]
#[tokio::test]
async fn realtime_start_begins_the_memory_pipeline_without_a_turn(enabled: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let responses_server = create_mock_responses_server_sequence_unchecked(Vec::new()).await;
    let realtime_server =
        start_websocket_server(vec![vec![vec![session_updated("sess_memory")]]]).await;
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Generated,
    )?;
    let config_path = codex_home.path().join("config.toml");
    if enabled {
        let config = std::fs::read_to_string(&config_path)?;
        std::fs::write(
            &config_path,
            format!("{config}\n[features]\nmemories = true\n"),
        )?;
    }
    std::fs::create_dir_all(codex_home.path().join("memories"))?;
    std::fs::write(
        codex_home.path().join("memories/memory_summary.md"),
        "The user named their sailboat Copper Finch.",
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;
    let thread_start_request_id = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread_start: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(thread_start_request_id)).await??;

    let start_request_id = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread_start.thread.id,
            model: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: None,
            prompt: None,
            voice_session_id: None,
            voice: None,
            input_mode: None,
        })
        .await?;
    let _: ThreadVoiceStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request_id)).await??;

    let request = realtime_server
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 0)
        .await;
    let request = request.body_json();
    let instructions = request["session"]["instructions"]
        .as_str()
        .context("instructions")?;
    assert_eq!(instructions.contains("Copper Finch"), enabled);
    if !enabled {
        realtime_server.shutdown().await;
        return Ok(());
    }
    // Voice gets the memories in its instructions; searching them is reasoning's.
    assert!(
        !request["session"]["tools"]
            .as_array()
            .context("tools")?
            .iter()
            .any(|tool| {
                tool["name"]
                    .as_str()
                    .is_some_and(|name| name.contains("memories") && name.contains("search"))
            })
    );

    // The pipeline prepares the memory root before it looks for threads to extract.
    let seeded = codex_home
        .path()
        .join("memories/extensions/ad_hoc/instructions.md");
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    while !seeded.exists() {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "memory pipeline never started"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    realtime_server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn realtime_standalone_append_speaks() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_standalone_speech")],
            vec![],
        ])]),
    )
    .await?;

    harness.start_websocket_realtime().await?;
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 0).await["type"].as_str(),
        Some("session.update")
    );

    harness
        .append_speech(harness.thread_id.clone(), "manual voice update")
        .await?;
    // Speech is a reply of its own, with no tool calls.
    assert_v2_progress_update(
        &harness.sideband_outbound_request(/*request_index*/ 1).await,
        "manual voice update",
        "jt-0",
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn websocket_v2_forwards_audio_and_text_between_client_and_sideband() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Phase 1: create a v2 websocket conversation whose sideband sends transcript + output audio
    // after the client has had a chance to append input.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_stream")],
            vec![],
            vec![
                json!({
                    "type": "conversation.item.input_audio_transcription.delta",
                    "delta": "transcribed audio"
                }),
                json!({
                    "type": "response.output_audio.delta",
                    "delta": "AQID",
                    "sample_rate": 24_000,
                    "channels": 1,
                    "samples_per_channel": 512
                }),
            ],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    // Phase 2: drive app-server as the client would: append audio, append text, then receive
    // transcript/audio notifications that came from the sideband socket.
    let thread_id = started.thread_id.clone();
    harness.append_audio(thread_id.clone()).await?;
    harness
        .append_text(thread_id, "hello", /*request_response*/ false)
        .await?;

    let transcript = harness.read_voice_event("transcriptDelta").await?;
    assert_eq!(voice_transcript(&transcript).1, "transcribed audio");
    let output_audio = harness.read_voice_event("audio").await?;
    assert_eq!(voice_audio(&output_audio).data, "AQID");

    // Phase 3: prove the client inputs were translated into the v2 realtime sideband events.
    let requests = [
        harness.sideband_outbound_request(/*request_index*/ 1).await,
        harness.sideband_outbound_request(/*request_index*/ 2).await,
    ];
    assert!(
        requests
            .iter()
            .any(|request| request["type"] == "input_audio_buffer.append"
                && request["audio"] == "BQYH"),
        "sideband requests should include audio append: {requests:?}"
    );
    assert!(
        requests.iter().any(|request| {
            request["type"] == "conversation.item.create"
                && request["item"]["type"] == "message"
                && request["item"]["role"] == "user"
                && request["item"]["content"][0]["type"] == "input_text"
                && request["item"]["content"][0]["text"] == "[USER] hello"
        }),
        "sideband requests should include user text item: {requests:?}"
    );

    harness.shutdown().await;
    Ok(())
}

/// Regression coverage for Realtime V2 text input while a response is active.
///
/// Text input is append-only, so app-server should send the user message without
/// requesting a new realtime response.
#[tokio::test]
async fn websocket_v2_text_input_is_append_only_while_response_is_active() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Phase 1: script a server-side response that becomes active after the first
    // user text turn, then finishes only after a later audio input.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_response_queue")],
            vec![
                json!({
                    "type": "response.created",
                    "response": { "id": "resp_active" }
                }),
                json!({
                    "type": "response.output_text.delta",
                    "delta": "active response started"
                }),
            ],
            vec![],
            vec![json!({
                "type": "response.done",
                "response": { "id": "resp_active" }
            })],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;

    // From here on, `sideband_outbound_request(n)` reads outbound messages to
    // the fake Realtime API sideband websocket. These are not client-facing
    // notifications; they are the protocol frames app-server sends upstream.
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    // Phase 2: send the first text turn. Text input is append-only, so this
    // sends only the user text item.
    let thread_id = started.thread_id.clone();
    harness
        .append_text(thread_id.clone(), "first", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 1).await,
        "first",
    );
    let transcript = harness.read_voice_event("transcriptDelta").await?;
    assert_eq!(voice_transcript(&transcript).1, "active response started");

    // Phase 3: send a second text turn while `resp_active` is still open. The
    // user message must reach realtime without requesting another response.
    harness
        .append_text(thread_id.clone(), "second", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 2).await,
        "second",
    );

    // Phase 4: audio still forwards normally after text input.
    harness.append_audio(thread_id).await?;

    let audio = harness.sideband_outbound_request(/*request_index*/ 3).await;
    assert_eq!(audio["type"], "input_audio_buffer.append");
    assert_eq!(audio["audio"], "BQYH");

    harness.shutdown().await;
    Ok(())
}

/// Regression coverage for append-only Realtime V2 text input when the active
/// response is cancelled instead of completed.
#[tokio::test]
async fn websocket_v2_text_input_is_append_only_when_response_is_cancelled() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Phase 1: script a server-side response that becomes active after the first
    // text turn, then is cancelled only after a later audio input.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_response_cancel_queue")],
            vec![json!({
                "type": "response.created",
                "response": { "id": "resp_cancelled" }
            })],
            vec![],
            vec![json!({
                "type": "response.cancelled",
                "response": { "id": "resp_cancelled" }
            })],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    // Phase 2: send the first text turn. Text input is append-only, so this
    // sends only the user text item.
    let thread_id = started.thread_id.clone();
    harness
        .append_text(thread_id.clone(), "first", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 1).await,
        "first",
    );

    // Phase 3: send a second text turn while `resp_cancelled` is still open.
    // The user message must reach realtime without requesting another response.
    harness
        .append_text(thread_id.clone(), "second", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 2).await,
        "second",
    );

    // Phase 4: audio still forwards normally after text input.
    harness.append_audio(thread_id).await?;

    let audio = harness.sideband_outbound_request(/*request_index*/ 3).await;
    assert_eq!(audio["type"], "input_audio_buffer.append");
    assert_eq!(audio["audio"], "BQYH");

    harness.shutdown().await;
    Ok(())
}

/// A typed message that wants a reply interrupts the reply in progress: the response is
/// cancelled, the text is added, and the new reply is requested once the cancel is confirmed.
/// The reply's record is cut only by the native player's playback report.
#[tokio::test]
async fn websocket_v2_text_input_interrupts_active_response() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Phase 1: script a response whose audio starts after the first text turn and whose
    // cancel is confirmed once the second text is added.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_text_interrupt")],
            vec![
                json!({
                    "type": "response.created",
                    "response": { "id": "resp_active" }
                }),
                json!({
                    "type": "response.output_audio.delta",
                    "item_id": "item_reply",
                    "delta": "AQID",
                    "sample_rate": 24_000,
                    "channels": 1,
                    "samples_per_channel": 240_000
                }),
            ],
            vec![],
            vec![json!({
                "type": "response.cancelled",
                "response": { "id": "resp_active" }
            })],
            vec![],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    // Phase 2: the first text turn starts the reply; wait until its audio has been seen.
    let thread_id = started.thread_id.clone();
    harness
        .append_text(thread_id.clone(), "first", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 1).await,
        "first",
    );
    let audio = harness.read_voice_event("audio").await?;
    assert_eq!(voice_audio(&audio).item_id.as_deref(), Some("item_reply"));

    // Phase 3: a second text turn that wants a reply interrupts the one playing.
    harness
        .append_text(thread_id, "second", /*request_response*/ true)
        .await?;
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 2).await,
        json!({ "type": "response.cancel" })
    );
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 3).await,
        "second",
    );

    // Phase 4: the reply to the typed text is requested once the cancel is confirmed.
    assert_v2_response_create(
        &harness.sideband_outbound_request(/*request_index*/ 4).await,
        "jt-1",
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn websocket_v2_speech_boundaries_are_forwarded() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // The start and the end of the user's speech both reach the client, so it can show
    // listening and what follows it.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_speech_boundaries")],
            vec![
                json!({
                    "type": "input_audio_buffer.speech_started",
                    "item_id": "item_user"
                }),
                json!({
                    "type": "input_audio_buffer.speech_stopped",
                    "item_id": "item_user"
                }),
            ],
            vec![],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    harness
        .append_text(
            started.thread_id.clone(),
            "hello",
            /*request_response*/ false,
        )
        .await?;

    let speech_started = harness.read_voice_event("speechStarted").await?;
    assert_eq!(speech_started.thread_id, started.thread_id);
    assert_eq!(
        speech_started.event,
        ThreadVoiceEvent::SpeechStarted {
            item_id: Some("item_user".to_string()),
        }
    );

    let speech_stopped = harness.read_voice_event("speechStopped").await?;
    assert_eq!(speech_stopped.thread_id, started.thread_id);
    assert_eq!(
        speech_stopped.event,
        ThreadVoiceEvent::SpeechStopped {
            item_id: Some("item_user".to_string()),
        }
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn websocket_v2_push_to_talk_turn_reports_its_end_and_mode_changes_live() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_push_to_talk")],
            vec![
                json!({"type": "input_audio_buffer.speech_started", "item_id": "item_user"}),
                json!({"type": "input_audio_buffer.committed", "item_id": "item_user", "previous_item_id": null}),
            ],
            vec![],
            vec![json!({"type": "input_audio_buffer.cleared"})],
            vec![
                json!({"type": "response.created", "response": {"id": "resp_turn"}}),
                json!({"type": "response.done", "response": {"id": "resp_turn", "status": "completed",
                       "output": [{"type": "message", "role": "assistant", "content": []}]}}),
            ],
            vec![],
            vec![],
        ])]),
    )
    .await?;

    let started = harness
        .start_websocket_realtime_in(Some(RealtimeInputMode::PushToTalk))
        .await?;
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 0).await["session"]["audio"]["input"]["turn_detection"]
            ["create_response"],
        json!(false)
    );

    harness
        .voice_turn(started.thread_id.clone(), RealtimeVoiceTurnAction::Begin)
        .await?;
    harness.append_audio(started.thread_id.clone()).await?;
    harness
        .voice_turn(started.thread_id.clone(), RealtimeVoiceTurnAction::End)
        .await?;

    let ended = harness.read_voice_event("turnEnded").await?;
    assert_eq!(ended.thread_id, started.thread_id);
    assert_eq!(
        ended.event,
        ThreadVoiceEvent::TurnEnded {
            reply_requested: true,
            discarded: false,
        }
    );
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 3).await["type"],
        "input_audio_buffer.clear"
    );
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 4).await["type"],
        "response.create"
    );
    // A finished reply reaches the client, saying whether a tool call's continuation follows.
    let done = harness.read_voice_event("replyDone").await?;
    assert_eq!(
        done.event,
        ThreadVoiceEvent::ReplyDone {
            reply_id: Some("resp_turn".to_string()),
            awaits_tool_result: false,
        }
    );

    let request_id = harness
        .mcp
        .send_thread_realtime_input_mode_request(ThreadVoiceInputModeParams {
            thread_id: started.thread_id.clone(),
            input_mode: RealtimeInputMode::AlwaysListening,
        })
        .await?;
    let _: ThreadVoiceInputModeResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 5).await["session"]["audio"]["input"]["turn_detection"]
            ["create_response"],
        json!(true)
    );

    harness.shutdown().await;
    Ok(())
}

/// A cancel that finds no active response is answered with an error; it is not a fault and
/// the conversation goes on with the reply the text asked for.
#[tokio::test]
async fn websocket_v2_rejected_cancel_keeps_the_conversation() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Phase 1: script a response that becomes active after the first text turn, and a
    // server that rejects the cancel sent for the second.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_v2_cancel_rejected")],
            vec![
                json!({
                    "type": "response.created",
                    "response": { "id": "resp_finished" }
                }),
                json!({
                    "type": "response.output_text.delta",
                    "delta": "reply started"
                }),
            ],
            vec![json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "code": "response_cancel_not_active",
                    "message": "Cancellation failed: no active response found"
                }
            })],
            vec![],
            vec![],
            vec![],
        ])]),
    )
    .await?;

    let started = harness.start_websocket_realtime().await?;
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;

    // Phase 2: the first text turn starts the reply.
    let thread_id = started.thread_id.clone();
    harness
        .append_text(thread_id.clone(), "first", /*request_response*/ false)
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 1).await,
        "first",
    );
    let transcript = harness.read_voice_event("transcriptDelta").await?;
    assert_eq!(voice_transcript(&transcript).1, "reply started");

    // Phase 3: the second text turn cancels, the server rejects the cancel, and the reply
    // for the text is requested anyway.
    harness
        .append_text(thread_id.clone(), "second", /*request_response*/ true)
        .await?;
    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 2).await,
        json!({ "type": "response.cancel" })
    );
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 3).await,
        "second",
    );
    assert_v2_response_create(
        &harness.sideband_outbound_request(/*request_index*/ 4).await,
        "jt-1",
    );

    // Phase 4: the rejection reaches no client, and the conversation still forwards audio.
    let error =
        read_voice_event_with_timeout(&mut harness.mcp, "error", Duration::from_millis(500)).await;
    assert!(
        error.is_err(),
        "a rejected cancel is not an error: {error:?}"
    );
    harness.append_audio(thread_id).await?;
    let audio = harness.sideband_outbound_request(/*request_index*/ 5).await;
    assert_eq!(audio["type"], "input_audio_buffer.append");
    assert_eq!(audio["audio"], "BQYH");

    harness.shutdown().await;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum RealtimeThreadLoad {
    Active,
    ColdResume,
}

#[test_case(RealtimeThreadLoad::Active; "active")]
#[test_case(RealtimeThreadLoad::ColdResume; "cold resume")]
#[tokio::test]
async fn realtime_starts_on_active_and_resumed_threads(load: RealtimeThreadLoad) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        main_loop_responses(vec![create_final_assistant_message_sse_response("Done")?]),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![vec![
            session_updated("sess_fork"),
        ]])]),
    )
    .await?;

    // Persist ordinary text history before starting or resuming Realtime.
    timeout(
        DEFAULT_TIMEOUT,
        harness
            .mcp
            .start_turn_and_wait_for_completion(TurnStartParams {
                thread_id: harness.thread_id.clone(),
                input: vec![V2UserInput::Text {
                    text: "hello".to_string(),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            }),
    )
    .await??;

    if let RealtimeThreadLoad::ColdResume = load {
        timeout(DEFAULT_TIMEOUT, harness.mcp.shutdown_gracefully()).await??;
        harness.mcp = TestAppServer::builder()
            .with_codex_home(harness.codex_home.path())
            .build_initialized_with_timeout(DEFAULT_TIMEOUT)
            .await?;
        let resume_id = harness
            .mcp
            .send_thread_resume_request(ThreadResumeParams {
                thread_id: harness.thread_id.clone(),
                ..Default::default()
            })
            .await?;
        let resumed: ThreadResumeResponse =
            timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(resume_id)).await??;
        assert_eq!(resumed.thread.id, harness.thread_id);
    }

    let started = harness.start_websocket_realtime().await?;
    assert_eq!(started.thread_id, harness.thread_id);
    assert_eq!(started.voice_session_id, Some(harness.thread_id.clone()));
    // The HUD learns the session's provider, what it can do and its audio, in JT's terms.
    let ready = serde_json::to_value(&started)?;
    let mut fields = ready
        .as_object()
        .map(|fields| fields.keys().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "capabilities",
            "inputAudio",
            "model",
            "outputAudio",
            "provider",
            "threadId",
            "type",
            "voiceSessionId"
        ]
    );
    let ThreadVoiceEvent::Ready {
        provider,
        capabilities,
        input_audio,
        output_audio,
        ..
    } = &started.event
    else {
        panic!("expected voice ready, got {:?}", started.event);
    };
    assert_eq!(provider.as_deref(), Some("openai-realtime"));
    assert!(
        capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.audio_output)
    );
    let shell_audio = codex_protocol::voice_capabilities::AudioFormat {
        encoding: codex_protocol::voice_capabilities::AudioEncoding::Pcm16,
        sample_rate_hz: 24_000,
        channels: 1,
    };
    assert_eq!(*input_audio, Some(shell_audio));
    assert_eq!(*output_audio, Some(shell_audio));
    assert_v2_session_update(&harness.sideband_outbound_request(/*request_index*/ 0).await)?;
    harness.shutdown().await;
    Ok(())
}

fn assistant_transcript(
    thread_id: &str,
    text: &str,
    r#final: bool,
) -> ThreadVoiceEventNotification {
    ThreadVoiceEventNotification {
        thread_id: thread_id.to_string(),
        voice_session_id: Some(thread_id.to_string()),
        event: ThreadVoiceEvent::Transcript {
            role: codex_app_server_protocol::ThreadVoiceTranscriptRole::Assistant,
            text: text.to_string(),
            r#final,
        },
    }
}

fn voice_audio(event: &ThreadVoiceEventNotification) -> &ThreadVoiceAudioChunk {
    match &event.event {
        ThreadVoiceEvent::Audio { audio } => audio,
        other => panic!("expected voice audio, got {other:?}"),
    }
}

/// A transcript event's role, text and whether it is final.
fn voice_transcript(event: &ThreadVoiceEventNotification) -> (&str, &str, bool) {
    match &event.event {
        ThreadVoiceEvent::Transcript {
            role,
            text,
            r#final,
        } => (
            match role {
                codex_app_server_protocol::ThreadVoiceTranscriptRole::User => "user",
                codex_app_server_protocol::ThreadVoiceTranscriptRole::Assistant => "assistant",
            },
            text,
            *r#final,
        ),
        other => panic!("expected a voice transcript, got {other:?}"),
    }
}

fn voice_error(event: &ThreadVoiceEventNotification) -> (ThreadVoiceErrorKind, &str) {
    match &event.event {
        ThreadVoiceEvent::Error { kind, message } => (*kind, message),
        other => panic!("expected a voice error, got {other:?}"),
    }
}

fn voice_close_reason(event: &ThreadVoiceEventNotification) -> Option<&str> {
    match &event.event {
        ThreadVoiceEvent::Close { reason } => reason.as_deref(),
        other => panic!("expected a voice close, got {other:?}"),
    }
}

async fn read_voice_event(
    mcp: &mut TestAppServer,
    event_type: &str,
) -> Result<ThreadVoiceEventNotification> {
    read_voice_event_with_timeout(mcp, event_type, DEFAULT_TIMEOUT).await
}

async fn read_voice_event_with_timeout(
    mcp: &mut TestAppServer,
    event_type: &str,
    timeout_duration: Duration,
) -> Result<ThreadVoiceEventNotification> {
    timeout(timeout_duration, mcp.read_voice_event(event_type)).await?
}

async fn read_notification<T: DeserializeOwned>(
    mcp: &mut TestAppServer,
    method: &str,
) -> Result<T> {
    read_notification_with_timeout(mcp, method, DEFAULT_TIMEOUT).await
}

async fn read_notification_with_timeout<T: DeserializeOwned>(
    mcp: &mut TestAppServer,
    method: &str,
    timeout_duration: Duration,
) -> Result<T> {
    timeout(timeout_duration, mcp.read_notification(method)).await?
}

async fn login_with_api_key(mcp: &mut TestAppServer, api_key: &str) -> Result<()> {
    let request_id = mcp.send_login_account_api_key_request(api_key).await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request_id)).await??;
    assert_eq!(login, LoginAccountResponse::ApiKey {});

    Ok(())
}

/// Speech goes to voice as a reply with no context: these words and no others.
fn assert_v2_progress_update(request: &Value, expected_text: &str, request_id: &str) {
    assert_eq!(
        request,
        &json!({
            "type": "response.create",
            "response": {
                "metadata": {"request_id": request_id},
                "input": [],
                "instructions": format!("Say exactly the following:\n{expected_text}"),
                "tool_choice": "none",
            }
        })
    );
}

fn assert_v2_user_text_item(request: &Value, expected_text: &str) {
    let mut request = without_realtime_event_id(request);
    request["item"] = without_realtime_item_id(&request["item"]);
    assert_eq!(
        request,
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": format!("[USER] {expected_text}")
                }]
            }
        })
    );
}

/// A reply request, naming the input it is for; backend speech is for none.
fn assert_v2_response_create(request: &Value, request_id: &str) {
    assert_eq!(
        request,
        &json!({
            "type": "response.create",
            "response": {"metadata": {"request_id": request_id}}
        })
    );
}

fn assert_v2_session_update(request: &Value) -> Result<()> {
    assert_eq!(request["type"].as_str(), Some("session.update"));
    assert_eq!(request["session"]["type"].as_str(), Some("realtime"));
    assert!(
        request["session"]["instructions"]
            .as_str()
            .context("v2 session.update instructions")?
            .contains("startup context")
    );
    assert_eq!(
        request["session"]["tools"][0]["name"].as_str(),
        Some("remain_silent")
    );
    assert_eq!(
        request["session"]["audio"]["input"]["transcription"]["model"].as_str(),
        Some("gpt-transcribe")
    );
    Ok(())
}

fn create_config_toml(
    codex_home: &Path,
    responses_server_uri: &str,
    realtime_server_uri: &str,
    startup_context: StartupContextConfig<'_>,
) -> std::io::Result<()> {
    create_config_toml_with_sandbox(
        codex_home,
        responses_server_uri,
        realtime_server_uri,
        startup_context,
        RealtimeTestSandbox::ReadOnly,
    )
}

fn create_config_toml_with_sandbox(
    codex_home: &Path,
    responses_server_uri: &str,
    realtime_server_uri: &str,
    startup_context: StartupContextConfig<'_>,
    sandbox: RealtimeTestSandbox,
) -> std::io::Result<()> {
    let mut config = MockResponsesConfig::new(responses_server_uri)
        .with_sandbox_mode(sandbox.config_value())
        .with_root_config(&format!(
            "experimental_realtime_ws_base_url = {realtime_server_uri:?}\nexperimental_realtime_ws_backend_prompt = \"backend prompt\""
        ))
        .with_extra_config("[realtime]\ntype = \"conversational\"");
    if let StartupContextConfig::Override(context) = startup_context {
        config = config.with_root_config(&format!(
            "experimental_realtime_ws_startup_context = {context:?}"
        ));
    }
    config.write(codex_home)
}

#[path = "realtime_attachments_tests.rs"]
mod attachments_tests;

#[path = "realtime_click_tests.rs"]
mod click_tests;

#[path = "realtime_compaction_tests.rs"]
mod compaction_tests;

#[path = "realtime_lifecycle_tests.rs"]
mod lifecycle_tests;

#[path = "realtime_playback_tests.rs"]
mod playback_tests;

#[tokio::test]
async fn realtime_append_text_rejects_oversized_text_like_turn_input() -> Result<()> {
    use codex_protocol::user_input::MAX_USER_INPUT_TEXT_CHARS;

    let tmp = TempDir::new()?;
    let codex_home = tmp.path().join("codex_home");
    std::fs::create_dir(&codex_home)?;
    let server = create_mock_responses_server_sequence_unchecked(vec![]).await;
    MockResponsesConfig::new(&server.uri()).write(&codex_home)?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(&codex_home)
        .without_managed_config()
        .build_initialized()
        .await?;
    let ThreadStartResponse { thread, .. } = mcp
        .start_thread(ThreadStartParams {
            model: Some("gpt-5.6-terra".to_string()),
            ..Default::default()
        })
        .await?;

    let oversized = "x".repeat(MAX_USER_INPUT_TEXT_CHARS + 1);
    let request_id = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            thread_id: thread.id,
            text: oversized.clone(),
            role: ConversationTextRole::User,
            request_response: true,
            clicked: false,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let error = timeout(
        DEFAULT_TIMEOUT,
        mcp.read_stream_until_error_message(codex_app_server_protocol::RequestId::Integer(
            request_id,
        )),
    )
    .await??;

    assert_eq!(
        error.error.code,
        codex_app_server::INVALID_PARAMS_ERROR_CODE
    );
    let data = error.error.data.context("expected structured error data")?;
    assert_eq!(
        data["input_error_code"],
        codex_app_server::INPUT_TOO_LARGE_ERROR_CODE
    );
    assert_eq!(data["actual_chars"], oversized.chars().count());
    Ok(())
}
