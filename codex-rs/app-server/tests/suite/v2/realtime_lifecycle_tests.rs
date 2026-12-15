use super::*;
use codex_app_server_protocol::ThreadVoiceSessionOutcome;
use codex_app_server_protocol::ThreadVoiceTranscriptRole;
use pretty_assertions::assert_eq;
use test_case::test_case;

#[derive(Clone, Copy)]
enum End {
    ServerClose,
    ServerError,
    Requested,
}

#[test_case(End::ServerClose; "server close")]
#[test_case(End::ServerError; "fatal server error")]
#[test_case(End::Requested; "explicit stop")]
#[tokio::test]
async fn realtime_termination_drains_events_and_allows_restart(end: End) -> Result<()> {
    let mut events = vec![
        session_updated("first-session"),
        json!({"type":"conversation.item.added", "previous_item_id":null,
            "item":{"id":"final-speech", "type":"message", "role":"assistant",
                "content":[{"type":"output_audio"}]}}),
        json!({"type":"response.output_audio_transcript.done", "item_id":"final-speech",
            "transcript":"The final spoken fact."}),
    ];
    let (reason, outcome) = match end {
        End::ServerClose => ("transport_closed", ThreadVoiceSessionOutcome::Ended),
        End::ServerError => {
            events.push(
                json!({"type":"error", "error":{"type":"server_error", "message":"upstream boom"}}),
            );
            ("error", ThreadVoiceSessionOutcome::Failed)
        }
        End::Requested => ("requested", ThreadVoiceSessionOutcome::Ended),
    };
    let first = match end {
        End::ServerClose | End::ServerError => realtime_sideband_connection(vec![events]),
        // Keep accepting until Stop drops the client connection, then allow the
        // next handshake. The open-connection fixture only ends at server shutdown.
        End::Requested => realtime_sideband_connection(vec![events, Vec::new()]),
    };
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![
            first,
            open_realtime_sideband_connection(vec![vec![session_updated("second-session")]]),
        ]),
    )
    .await?;
    harness.start_websocket_realtime().await?;
    let transcript = harness.read_voice_event("transcriptDone").await?;
    assert_eq!(voice_transcript(&transcript).1, "The final spoken fact.");
    if matches!(end, End::ServerError) {
        let error = harness.read_voice_event("error").await?;
        assert_eq!(voice_error(&error).1, "upstream boom");
    }
    if matches!(end, End::Requested) {
        let request = harness
            .mcp
            .send_thread_realtime_stop_request(ThreadVoiceStopParams {
                thread_id: harness.thread_id.clone(),
            })
            .await?;
        let _: ThreadVoiceStopResponse =
            timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request)).await??;
    }
    let closed = harness.read_voice_event("close").await?;
    assert_eq!(
        closed,
        ThreadVoiceEventNotification {
            voice_session_id: Some(harness.thread_id.clone()),
            thread_id: harness.thread_id.clone(),
            event: ThreadVoiceEvent::Close {
                reason: Some(reason.to_string()),
            },
        }
    );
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
    let contents = page
        .data
        .into_iter()
        .filter_map(|entry| match entry {
            ThreadTimelineEntry::Realtime { item, .. } => Some(item.content),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        contents,
        vec![
            ThreadVoiceItemContent::VoiceSessionStarted,
            ThreadVoiceItemContent::TranscriptSegment {
                role: ThreadVoiceTranscriptRole::Assistant,
                text: "The final spoken fact.".into(),
            },
            ThreadVoiceItemContent::VoiceSessionClosed { outcome },
        ]
    );

    // Reopen through the same public API path used by the HUD after a close.
    harness.start_websocket_realtime().await?;
    let request = harness
        .mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: harness.thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request)).await??;
    let closed = harness.read_voice_event("close").await?;
    assert_eq!(
        closed,
        ThreadVoiceEventNotification {
            voice_session_id: Some(harness.thread_id.clone()),
            thread_id: harness.thread_id.clone(),
            event: ThreadVoiceEvent::Close {
                reason: Some("requested".into()),
            },
        }
    );
    timeout(DEFAULT_TIMEOUT, harness.mcp.shutdown_gracefully()).await??;
    harness.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy)]
enum DisconnectingVoiceOwner {
    Original,
    NewOwnerAfterEnd,
}

/// A voice session belongs to the connection that started it: when that connection goes, the
/// backend ends the session and keeps serving its other clients. A subscriber that started no
/// voice can leave without ending it. The other clients join the thread as a reloaded page does,
/// with `thread/resume`, which needs a thread that has had a turn.
#[test_case(DisconnectingVoiceOwner::Original; "original owner")]
#[test_case(DisconnectingVoiceOwner::NewOwnerAfterEnd; "new owner after end")]
#[tokio::test]
async fn closing_the_connection_ends_its_voice_session(
    disconnecting_owner: DisconnectingVoiceOwner,
) -> Result<()> {
    use super::super::connection_handling_websocket::WsClient;
    use super::super::connection_handling_websocket::connect_websocket;
    use super::super::connection_handling_websocket::read_jsonrpc_message;
    use super::super::connection_handling_websocket::send_request;
    use super::super::connection_handling_websocket::spawn_websocket_server_with_args;
    use app_test_support::to_response;
    use codex_app_server_protocol::ClientInfo;
    use codex_app_server_protocol::JSONRPCMessage;
    use codex_app_server_protocol::JSONRPCResponse;
    use codex_app_server_protocol::LocalInitializeCapabilities as InitializeCapabilities;
    use codex_app_server_protocol::LocalInitializeParams as InitializeParams;
    use codex_app_server_protocol::LocalThreadResumeParams as ThreadResumeParams;
    use codex_app_server_protocol::RequestId;
    use tokio::time::Instant;

    async fn initialize(ws: &mut WsClient, id: i64, name: &str) -> Result<()> {
        let params = InitializeParams {
            client_info: ClientInfo {
                name: name.to_string(),
                title: None,
                version: "0.1.0".to_string(),
            },
            capabilities: Some(InitializeCapabilities {
                experimental_api: true,
                ..Default::default()
            }),
        };
        send_request(ws, "initialize", id, Some(serde_json::to_value(params)?)).await?;
        response(ws, id).await?;
        Ok(())
    }

    /// The response to request `id`; an error answer fails at once instead of being skipped.
    async fn response(ws: &mut WsClient, id: i64) -> Result<JSONRPCResponse> {
        let id = RequestId::Integer(id);
        loop {
            match timeout(DEFAULT_TIMEOUT, read_jsonrpc_message(ws)).await?? {
                JSONRPCMessage::Response(response) if response.id == id => return Ok(response),
                JSONRPCMessage::Error(error) if error.id == id => {
                    anyhow::bail!("request {id:?} failed: {:?}", error.error)
                }
                _ => {}
            }
        }
    }

    async fn subscribe(ws: &mut WsClient, id: i64, thread_id: &str) -> Result<()> {
        let params = ThreadResumeParams {
            thread_id: thread_id.to_string(),
            ..Default::default()
        };
        send_request(ws, "thread/resume", id, Some(serde_json::to_value(params)?)).await?;
        let resumed: ThreadResumeResponse = to_response(response(ws, id).await?)?;
        assert_eq!(resumed.thread.id, thread_id);
        Ok(())
    }

    fn voice_event_of_type(message: &JSONRPCMessage, event_type: &str) -> bool {
        matches!(message, JSONRPCMessage::Notification(notification)
            if notification.method == "thread/voice/event"
                && notification
                    .params
                    .as_ref()
                    .and_then(|params| params.get("type"))
                    .and_then(Value::as_str)
                    == Some(event_type))
    }

    async fn read_voice_event_of_type(
        ws: &mut WsClient,
        event_type: &str,
    ) -> Result<ThreadVoiceEventNotification> {
        loop {
            let message = timeout(DEFAULT_TIMEOUT, read_jsonrpc_message(ws)).await??;
            if voice_event_of_type(&message, event_type)
                && let JSONRPCMessage::Notification(notification) = message
            {
                return Ok(serde_json::from_value(
                    notification.params.context("voice event without params")?,
                )?);
            }
        }
    }

    let responses_server = create_mock_responses_server_sequence_unchecked(vec![
        create_final_assistant_message_sse_response("Done")?,
    ])
    .await;
    let connections = match disconnecting_owner {
        DisconnectingVoiceOwner::Original => vec![open_realtime_sideband_connection(vec![vec![
            session_updated("voice-1"),
        ]])],
        // The first session fails on the provider's error. The mock keeps reading (and
        // acknowledging the thread's context items) until the backend drops the socket: closing
        // first would leave those items unread, and the peer's reset would race the close.
        DisconnectingVoiceOwner::NewOwnerAfterEnd => vec![
            realtime_sideband_connection(
                std::iter::once(vec![
                    session_updated("voice-1"),
                    json!({"type":"error", "error":{"type":"server_error", "message":"upstream boom"}}),
                ])
                .chain(std::iter::repeat_n(Vec::new(), 16))
                .collect(),
            ),
            open_realtime_sideband_connection(vec![vec![session_updated("voice-2")]]),
        ],
    };
    let realtime_server = start_websocket_server_with_headers(connections).await;
    let codex_home = TempDir::new()?;
    create_config_toml_with_sandbox(
        codex_home.path(),
        &responses_server.uri(),
        realtime_server.uri(),
        StartupContextConfig::Override("startup context"),
        RealtimeTestSandbox::ReadOnly,
    )?;
    let (mut process, bind_addr) = spawn_websocket_server_with_args(
        codex_home.path(),
        "ws://127.0.0.1:0",
        &["-c".to_string(), "features.full_tool_set=true".to_string()],
    )
    .await?;

    let result = async {
        // The HUD that starts voice, a reloaded page that stays, and a client that only watches.
        let mut owner = connect_websocket(bind_addr).await?;
        let mut stays = connect_websocket(bind_addr).await?;
        let mut watcher = connect_websocket(bind_addr).await?;
        initialize(&mut owner, /*id*/ 1, "voice_owner").await?;
        initialize(&mut stays, /*id*/ 1, "stays_attached").await?;
        initialize(&mut watcher, /*id*/ 1, "watches_only").await?;

        send_request(
            &mut owner,
            "account/login/start",
            /*id*/ 2,
            Some(json!({ "type": "apiKey", "provider": "openai", "apiKey": "sk-test-key" })),
        )
        .await?;
        let login: LoginAccountResponse = to_response(response(&mut owner, /*id*/ 2).await?)?;
        assert_eq!(login, LoginAccountResponse::ApiKey {});

        send_request(
            &mut owner,
            "thread/start",
            /*id*/ 3,
            Some(serde_json::to_value(ThreadStartParams::default())?),
        )
        .await?;
        let started: ThreadStartResponse = to_response(response(&mut owner, /*id*/ 3).await?)?;
        let thread_id = started.thread.id;

        // The first turn stores the thread, so other clients can resume it.
        send_request(
            &mut owner,
            "turn/start",
            /*id*/ 4,
            Some(serde_json::to_value(TurnStartParams {
                thread_id: thread_id.clone(),
                client_user_message_id: None,
                input: vec![V2UserInput::Text {
                    text: "Hello".to_string(),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            })?),
        )
        .await?;
        response(&mut owner, /*id*/ 4).await?;
        loop {
            let message = timeout(DEFAULT_TIMEOUT, read_jsonrpc_message(&mut owner)).await??;
            if matches!(&message, JSONRPCMessage::Notification(notification)
                if notification.method == "turn/completed")
            {
                break;
            }
        }
        subscribe(&mut stays, /*id*/ 2, &thread_id).await?;
        subscribe(&mut watcher, /*id*/ 2, &thread_id).await?;

        let start_params = LocalThreadVoiceStartParams {
            thread_id: thread_id.clone(),
            model: None,
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: None,
            prompt: Some(Some("backend prompt".to_string())),
            voice_session_id: None,
            voice: None,
            input_mode: None,
        };
        send_request(
            &mut owner,
            "thread/voice/start",
            /*id*/ 5,
            Some(serde_json::to_value(&start_params)?),
        )
        .await?;
        let _: ThreadVoiceStartResponse = to_response(response(&mut owner, /*id*/ 5).await?)?;
        // Both other clients hear the thread's voice, so both are subscribed to it.
        read_voice_event_of_type(&mut stays, "ready").await?;
        read_voice_event_of_type(&mut watcher, "ready").await?;

        let voice_session_id = match disconnecting_owner {
            DisconnectingVoiceOwner::Original => thread_id.clone(),
            DisconnectingVoiceOwner::NewOwnerAfterEnd => {
                // The prior session ended on its own, but its client is still connected.
                let ended = read_voice_event_of_type(&mut stays, "close").await?;
                assert_eq!(
                    ended.event,
                    ThreadVoiceEvent::Close {
                        reason: Some("error".to_string()),
                    }
                );
                let voice_session_id = "replacement-voice".to_string();
                send_request(
                    &mut watcher,
                    "thread/voice/start",
                    /*id*/ 3,
                    Some(serde_json::to_value(LocalThreadVoiceStartParams {
                        voice_session_id: Some(voice_session_id.clone()),
                        ..start_params
                    })?),
                )
                .await?;
                let _: ThreadVoiceStartResponse =
                    to_response(response(&mut watcher, /*id*/ 3).await?)?;
                let ready = read_voice_event_of_type(&mut stays, "ready").await?;
                assert_eq!(ready.voice_session_id, Some(voice_session_id.clone()));
                std::mem::swap(&mut owner, &mut watcher);
                voice_session_id
            }
        };

        // A non-owner (including a replaced owner) leaves: the current session goes on.
        watcher
            .close(None)
            .await
            .context("failed to close the watcher")?;
        drop(watcher);
        let quiet_until = Instant::now() + Duration::from_secs(1);
        loop {
            match timeout(
                quiet_until.saturating_duration_since(Instant::now()),
                read_jsonrpc_message(&mut stays),
            )
            .await
            {
                Err(_elapsed) => break,
                Ok(message) => {
                    let message = message?;
                    assert!(
                        !voice_event_of_type(&message, "close"),
                        "voice ended when a non-owner left: {message:?}"
                    );
                }
            }
        }

        // The client that started voice leaves: its session ends, and the backend keeps serving.
        owner
            .close(None)
            .await
            .context("failed to close the owner")?;
        drop(owner);
        let closed = read_voice_event_of_type(&mut stays, "close").await?;
        assert_eq!(
            closed,
            ThreadVoiceEventNotification {
                voice_session_id: Some(voice_session_id),
                thread_id: thread_id.clone(),
                event: ThreadVoiceEvent::Close {
                    reason: Some("requested".to_string()),
                },
            }
        );

        send_request(
            &mut stays,
            "thread/timeline/list",
            /*id*/ 3,
            Some(serde_json::to_value(ThreadTimelineListParams {
                thread_id: thread_id.clone(),
                cursor: None,
                limit: Some(100),
            })?),
        )
        .await?;
        let page: ThreadTimelineListResponse = to_response(response(&mut stays, /*id*/ 3).await?)?;
        let contents = page
            .data
            .into_iter()
            .filter_map(|entry| match entry {
                ThreadTimelineEntry::Realtime { item, .. } => Some(item.content),
                _ => None,
            })
            .collect::<Vec<_>>();
        let expected = match disconnecting_owner {
            DisconnectingVoiceOwner::Original => vec![
                ThreadVoiceItemContent::VoiceSessionStarted,
                ThreadVoiceItemContent::VoiceSessionClosed {
                    outcome: ThreadVoiceSessionOutcome::Ended,
                },
            ],
            DisconnectingVoiceOwner::NewOwnerAfterEnd => vec![
                ThreadVoiceItemContent::VoiceSessionStarted,
                ThreadVoiceItemContent::VoiceSessionClosed {
                    outcome: ThreadVoiceSessionOutcome::Failed,
                },
                ThreadVoiceItemContent::VoiceSessionStarted,
                ThreadVoiceItemContent::VoiceSessionClosed {
                    outcome: ThreadVoiceSessionOutcome::Ended,
                },
            ],
        };
        assert_eq!(contents, expected);
        Ok(())
    }
    .await;

    process
        .kill()
        .await
        .context("failed to stop websocket app-server process")?;
    result
}

/// Text sent to a voice session that has ended, without starting it again, is refused as a
/// request: the thread is left as it was, not put in a system error. The HUD starts voice first.
#[tokio::test]
async fn text_for_an_ended_voice_session_is_refused_and_leaves_the_thread_alone() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // The provider ends the session on its own, as Qwen's idle end does.
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![vec![
            session_updated("ended-session"),
        ]])]),
    )
    .await?;
    harness.start_websocket_realtime().await?;
    harness.read_voice_event("close").await?;

    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: true,
            clicked: false,
            thread_id: harness.thread_id.clone(),
            text: "Are you there?".to_string(),
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let error =
        timeout(
            DEFAULT_TIMEOUT,
            harness.mcp.read_stream_until_error_message(
                codex_app_server_protocol::RequestId::Integer(request_id),
            ),
        )
        .await??;
    let read = harness
        .mcp
        .send_thread_read_request(codex_app_server_protocol::ThreadReadParams {
            thread_id: harness.thread_id.clone(),
            include_turns: false,
        })
        .await?;
    let codex_app_server_protocol::ThreadReadResponse { thread, .. } =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(read)).await??;

    assert_eq!(
        (error.error.code, error.error.message, thread.status),
        (
            codex_app_server::INVALID_PARAMS_ERROR_CODE,
            "realtime conversation is not running".to_string(),
            codex_app_server_protocol::ThreadStatus::Idle,
        )
    );
    harness.shutdown().await;
    Ok(())
}
