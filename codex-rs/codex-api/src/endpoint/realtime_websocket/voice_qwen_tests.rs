use pretty_assertions::assert_eq;

use super::*;

#[test]
fn a_key_reaches_the_realtime_endpoint_of_its_region() {
    let endpoints: Vec<String> = [
        Some("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        Some("https://coding.dashscope.aliyuncs.com/v1"),
        Some("https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
        Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        Some("https://coding-intl.dashscope.aliyuncs.com/v1"),
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"),
        None,
    ]
    .into_iter()
    .map(qwen_realtime_endpoint)
    .collect();
    assert_eq!(
        endpoints,
        [
            CHINA_ENDPOINT,
            CHINA_ENDPOINT,
            CHINA_ENDPOINT,
            INTERNATIONAL_ENDPOINT,
            INTERNATIONAL_ENDPOINT,
            INTERNATIONAL_ENDPOINT,
            INTERNATIONAL_ENDPOINT,
        ]
    );
}

#[test]
fn an_endpoint_becomes_the_realtime_url_for_the_model() {
    let url = |endpoint: &str| {
        realtime_url(endpoint, QWEN_DEFAULT_REALTIME_MODEL)
            .expect("url")
            .to_string()
    };
    assert_eq!(
        [
            url(INTERNATIONAL_ENDPOINT),
            url("https://example.test"),
            url("http://127.0.0.1:9/api-ws/v1/realtime/?model=old&trace=1"),
        ],
        [
            "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime?model=qwen3.8-omni-flash-realtime"
                .to_string(),
            "wss://example.test/api-ws/v1/realtime?model=qwen3.8-omni-flash-realtime".to_string(),
            "ws://127.0.0.1:9/api-ws/v1/realtime?trace=1&model=qwen3.8-omni-flash-realtime"
                .to_string(),
        ]
    );
}

#[test]
fn dated_models_keep_their_family_s_voices() {
    assert_eq!(
        [
            qwen_voice_names("qwen3.8-omni-flash-realtime-2026-01-15")[..2].to_vec(),
            qwen_voice_names("qwen3-omni-flash-realtime-2025-12-01")[..1].to_vec(),
            qwen_voice_names("qwen3.8-omni-flash-realtime-preview"),
        ],
        [
            vec!["Tina".to_string(), "Cindy".to_string()],
            vec!["Cherry".to_string()],
            vec!["Tina".to_string()],
        ]
    );
}

#[test]
fn the_session_is_configured_as_its_first_update_says() {
    let config = VoiceSessionConfig {
        refused: Default::default(),
        session_id: "s".to_string(),
        model: None,
        instructions: "Be JT.".to_string(),
        tools: vec![codex_voice::remain_silent_tool()],
        voice: "Tina".to_string(),
        mode: SessionMode::Conversation,
        output: OutputModality::Audio,
        turn_detection: TurnDetection::Provider {
            silence_ms: 500,
            replies: true,
            interrupts: true,
        },
        transcription_model: None,
    };
    let tool = tool_definition(&codex_voice::remain_silent_tool());
    let mut expected = json!({"type": "session.update", "session": {
        "modalities": ["text", "audio"],
        "smooth_output": false,
        "audio": {
            "input": {"format": {"type": "pcm", "sample_rate": 16000}},
            "output": {"voice": "Tina", "format": {"type": "pcm", "sample_rate": 24000}},
        },
        "input_audio_transcription": {"model": "qwen3-asr-flash-realtime"},
        "instructions": "Be JT.",
        "turn_detection": {
            "type": "semantic_vad", "create_response": true, "interrupt_response": true,
        },
        "tools": [tool],
        "tool_choice": "auto",
    }});
    assert_eq!(
        session_update(
            &config,
            QWEN_DEFAULT_REALTIME_MODEL,
            /*text_output*/ false
        ),
        expected
    );
    // Earlier models take the voice at the top of the session.
    expected["session"]["voice"] = json!("Tina");
    expected["session"]["audio"]["output"]
        .as_object_mut()
        .expect("output")
        .remove("voice");
    assert_eq!(
        session_update(
            &config,
            "qwen3.5-omni-plus-realtime",
            /*text_output*/ false
        ),
        expected
    );
}

#[test]
fn resampling_is_continuous_across_frames() {
    let input: Vec<i16> = (0..480).map(|n| (n * 60) as i16).collect();
    let whole = Resampler::default().process(24_000, &input);
    let mut split = Resampler::default();
    let mut halves = split.process(24_000, &input[..237]);
    halves.extend(split.process(24_000, &input[237..]));
    assert_eq!(whole.len(), 320);
    assert_eq!(halves, whole);
    // A linear ramp stays a ramp, a third steeper per output sample.
    assert_eq!(whole[..4], [0, 90, 180, 270]);
}

#[test]
fn workspace_endpoints_keep_the_workspace_and_region() {
    assert_eq!(
        qwen_realtime_endpoint(Some(
            "https://workspace123.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"
        )),
        "wss://workspace123.ap-southeast-1.maas.aliyuncs.com/api-ws/v1/realtime"
    );
}

/// A Qwen server whose readout sessions speak whatever they are given, once `release` allows.
async fn readout_server(release: Arc<tokio::sync::Notify>) -> String {
    reporting_readout_server(release).await.0
}

/// The same server, reporting every message any of its sessions receives.
async fn reporting_readout_server(
    release: Arc<tokio::sync::Notify>,
) -> (String, async_channel::Receiver<Value>) {
    scripted_readout_server(
        release, /*misspoken*/ 0, /*refuses_results*/ false,
    )
    .await
}

/// A readout server whose first `misspoken` readouts say other words than they were given, and
/// which refuses the items that tell the voice model of a result when `refuses_results`.
async fn scripted_readout_server(
    release: Arc<tokio::sync::Notify>,
    misspoken: usize,
    refuses_results: bool,
) -> (String, async_channel::Receiver<Value>) {
    use futures::SinkExt;
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    let (received_tx, received) = async_channel::unbounded();
    let readouts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let release = Arc::clone(&release);
            let received_tx = received_tx.clone();
            let readouts = Arc::clone(&readouts);
            tokio::spawn(async move {
                // Each session's opening request is reported first, by its headers.
                let handshake = received_tx.clone();
                let mut ws = tokio_tungstenite::accept_hdr_async(
                    stream,
                    move |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                          response| {
                        let headers: serde_json::Map<String, Value> = request
                            .headers()
                            .iter()
                            .map(|(name, value)| {
                                (
                                    name.as_str().to_string(),
                                    json!(value.to_str().unwrap_or_default()),
                                )
                            })
                            .collect();
                        let _ = handshake.try_send(json!({ "handshake": headers }));
                        Ok(response)
                    },
                )
                .await
                .expect("websocket");
                let mut out = vec![json!({"type": "session.created", "session": {"id": "s"}})];
                loop {
                    for event in out.drain(..) {
                        let _ = ws.send(Message::Text(event.to_string().into())).await;
                    }
                    let Some(Ok(Message::Text(text))) = ws.next().await else {
                        return;
                    };
                    let message: Value = serde_json::from_str(&text).expect("json");
                    let _ = received_tx.try_send(message.clone());
                    match message["type"].as_str().unwrap_or_default() {
                        "session.update" => {
                            out.push(json!({"type": "session.updated", "session": {"id": "s"}}));
                        }
                        "conversation.item.create"
                            if refuses_results
                                && message["item"]["content"][0]["text"]
                                    .as_str()
                                    .is_some_and(|text| text.contains("[RESULT_")) =>
                        {
                            out.push(json!({"type": "error", "error": {
                                "type": "invalid_request_error",
                                "code": "invalid_value",
                                "message": "refused",
                                "event_id": message["event_id"],
                            }}));
                        }
                        "conversation.item.create" => {
                            let mut item = message["item"].clone();
                            item["status"] = json!("completed");
                            out.push(json!({"type": "conversation.item.created", "item": item}));
                        }
                        "response.create" => {
                            release.notified().await;
                            let readout =
                                readouts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let transcript = if readout < misspoken {
                                "It is five o'clock."
                            } else {
                                "It is four o'clock."
                            };
                            out.extend([
                                json!({"type": "response.audio.delta", "delta": "AAA="}),
                                json!({"type": "response.audio_transcript.done",
                                    "transcript": transcript}),
                                json!({"type": "response.done",
                                    "response": {"id": "r", "status": "completed",
                                        "usage": {"input_tokens": 120, "output_tokens": 180,
                                            "total_tokens": 300}}}),
                            ]);
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (format!("ws://{addr}"), received)
}

async fn connect_for_speech(endpoint: &str) -> Arc<dyn VoiceSession> {
    let config = VoiceSessionConfig {
        refused: Default::default(),
        session_id: "s".to_string(),
        model: None,
        instructions: "Be JT.".to_string(),
        tools: Vec::new(),
        voice: "Tina".to_string(),
        mode: SessionMode::Conversation,
        output: OutputModality::Audio,
        turn_detection: TurnDetection::Off,
        transcription_model: None,
    };
    let connection = VoiceConnection {
        base_url: Some(endpoint.to_string()),
        api_key: "test-key".to_string(),
        headers: Vec::new(),
    };
    QwenRealtimeVoice::new(endpoint, /*model*/ None)
        .connect(connection, config, Vec::new())
        .await
        .expect("connect")
}

/// The next event that is part of a reply, skipping the rest.
async fn reply_event(session: &dyn VoiceSession) -> VoiceEvent {
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), session.next_event())
            .await
            .expect("an event in time")
            .expect("event")
            .expect("open session");
        if matches!(
            event,
            VoiceEvent::ReplyStarted { .. }
                | VoiceEvent::AudioOut(_)
                | VoiceEvent::OutputTranscriptDone { .. }
                | VoiceEvent::ReplyDone { .. }
        ) {
            return event;
        }
    }
}

#[tokio::test]
async fn said_words_arrive_as_the_reply_to_the_request() {
    let release = Arc::new(tokio::sync::Notify::new());
    release.notify_one();
    let endpoint = readout_server(release).await;
    let session = connect_for_speech(&endpoint).await;
    session
        .say(
            "It is \"four\" o'clock.".to_string(),
            RequestId("jt-say".to_string()),
        )
        .await
        .expect("say");
    let mut events = Vec::new();
    for _ in 0..4 {
        events.push(reply_event(session.as_ref()).await);
    }
    let item = ItemId("jtsay_1_item".to_string());
    let position = AudioPosition {
        reply: ReplyId("jtsay_1".to_string()),
        item: item.clone(),
        part: 0,
    };
    assert_eq!(
        events,
        vec![
            VoiceEvent::ReplyStarted {
                reply: ReplyId("jtsay_1".to_string()),
                request: Some(RequestId("jt-say".to_string())),
            },
            VoiceEvent::AudioOut(codex_voice::AudioChunk {
                position: Some(position),
                item: Some(item.clone()),
                data: "AAA=".to_string(),
                sample_rate: QWEN_OUTPUT_SAMPLE_RATE,
                channels: 1,
                samples_per_channel: None,
            }),
            VoiceEvent::OutputTranscriptDone {
                item: Some(item),
                text: "It is four o'clock.".to_string(),
            },
            VoiceEvent::ReplyDone {
                reply: Some(ReplyId("jtsay_1".to_string())),
                status: ReplyStatus::Completed,
                awaits_tool_result: false,
                usage: None,
            },
        ]
    );
}

#[tokio::test]
async fn an_interrupt_drops_words_not_yet_spoken() {
    let release = Arc::new(tokio::sync::Notify::new());
    let endpoint = readout_server(Arc::clone(&release)).await;
    let session = connect_for_speech(&endpoint).await;
    session
        .say("Not now.".to_string(), RequestId("jt-say".to_string()))
        .await
        .expect("say");
    assert!(matches!(
        reply_event(session.as_ref()).await,
        VoiceEvent::ReplyStarted { .. }
    ));
    session.interrupt().await.expect("interrupt");
    release.notify_one();
    assert_eq!(
        reply_event(session.as_ref()).await,
        VoiceEvent::ReplyDone {
            reply: Some(ReplyId("jtsay_1".to_string())),
            status: ReplyStatus::Cancelled,
            awaits_tool_result: false,
            usage: None,
        }
    );
}

#[tokio::test]
async fn closing_a_session_ends_its_events_and_readout() {
    let release = Arc::new(tokio::sync::Notify::new());
    let endpoint = readout_server(Arc::clone(&release)).await;
    let session = connect_for_speech(&endpoint).await;
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("one".to_string()),
        )
        .await
        .expect("say");
    assert!(matches!(
        reply_event(session.as_ref()).await,
        VoiceEvent::ReplyStarted { .. }
    ));
    session.close().await.expect("close");
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Some(event) = session.next_event().await.expect("event") {
            assert!(
                !matches!(event, VoiceEvent::AudioOut(_)),
                "audio after close"
            );
        }
    })
    .await
    .expect("closed event stream");
}

#[tokio::test]
async fn overlapping_say_does_not_orphan_the_first_reply() {
    let release = Arc::new(tokio::sync::Notify::new());
    let endpoint = readout_server(Arc::clone(&release)).await;
    let session = connect_for_speech(&endpoint).await;
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("one".to_string()),
        )
        .await
        .expect("say");
    assert!(
        session
            .say("Other words".to_string(), RequestId("two".to_string()))
            .await
            .is_err()
    );
    session.interrupt().await.expect("interrupt");
    assert!(
        matches!(reply_event(session.as_ref()).await, VoiceEvent::ReplyStarted { request: Some(RequestId(id)), .. } if id == "one")
    );
    assert!(matches!(
        reply_event(session.as_ref()).await,
        VoiceEvent::ReplyDone {
            status: ReplyStatus::Cancelled,
            ..
        }
    ));
    session.close().await.expect("close");
}

#[tokio::test]
async fn a_provider_disconnect_ends_the_event_stream() {
    use futures::SinkExt;
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let endpoint = format!("ws://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = tokio_tungstenite::accept_async(stream)
            .await
            .expect("websocket");
        ws.send(Message::Text(
            json!({"type": "session.created"}).to_string().into(),
        ))
        .await
        .expect("created");
        ws.next().await.expect("configuration").expect("frame");
        ws.close(None).await.expect("server close");
    });
    let session = connect_for_speech(&endpoint).await;
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), session.next_event())
            .await
            .expect("ended")
            .expect("event"),
        None
    );
}

#[tokio::test]
async fn a_failed_readout_ends_its_reply_and_allows_the_next_request() {
    let release = Arc::new(tokio::sync::Notify::new());
    let endpoint = readout_server(Arc::clone(&release)).await;
    let session = connect_for_speech(&endpoint).await;
    // A misspoken readout is tried once more, so each readout is released as it comes.
    let releasing = keep_releasing(Arc::clone(&release));
    for (text, expected) in [
        ("Different words", ReplyStatus::Failed),
        ("It is four o'clock.", ReplyStatus::Completed),
    ] {
        session
            .say(text.to_string(), RequestId(text.to_string()))
            .await
            .expect("say");
        loop {
            match reply_event(session.as_ref()).await {
                VoiceEvent::AudioOut(_) => assert_eq!(expected, ReplyStatus::Completed),
                VoiceEvent::ReplyDone { status, .. } => {
                    assert_eq!(status, expected);
                    break;
                }
                _ => {}
            }
        }
    }
    releasing.abort();
    session.close().await.expect("close");
}

/// Whether the voice model was told the readout was delivered before `marker` reached it.
async fn delivered_before(received: &async_channel::Receiver<Value>, marker: &str) -> bool {
    let mut delivered = false;
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(5), received.recv())
            .await
            .expect("a message in time")
            .expect("message");
        let text = message["item"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        delivered |= text.contains("[RESULT_DELIVERY]") && text.contains("It is four o'clock.");
        if message["session"]["instructions"] == marker {
            return delivered;
        }
    }
}

#[tokio::test]
async fn only_a_readout_heard_to_its_end_is_reported_delivered() {
    for heard_to_the_end in [true, false] {
        let release = Arc::new(tokio::sync::Notify::new());
        release.notify_one();
        let (endpoint, received) = reporting_readout_server(release).await;
        let session = connect_for_speech(&endpoint).await;
        session
            .say(
                "It is four o'clock.".to_string(),
                RequestId("jt".to_string()),
            )
            .await
            .expect("say");
        while !matches!(
            reply_event(session.as_ref()).await,
            VoiceEvent::ReplyDone { .. }
        ) {}
        let position = AudioPosition {
            reply: ReplyId("jtsay_1".to_string()),
            item: ItemId("jtsay_1_item".to_string()),
            part: 0,
        };
        if !heard_to_the_end {
            session
                .truncate(position.clone(), /*audio_end_ms*/ 300)
                .await
                .expect("truncate");
        }
        session
            .playback_finished(position)
            .await
            .expect("playback finished");
        session
            .update_session(SessionUpdate {
                instructions: Some("marker".to_string()),
                tools: None,
            })
            .await
            .expect("marker");
        assert_eq!(
            delivered_before(&received, "marker").await,
            heard_to_the_end,
            "heard to the end: {heard_to_the_end}"
        );
    }
}

#[tokio::test]
async fn a_misspoken_readout_is_tried_once_more() {
    let release = Arc::new(tokio::sync::Notify::new());
    let (endpoint, _received) =
        scripted_readout_server(Arc::clone(&release), 1, /*refuses_results*/ false).await;
    let session = connect_for_speech(&endpoint).await;
    let releasing = keep_releasing(Arc::clone(&release));
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("jt-say".to_string()),
        )
        .await
        .expect("say");

    let status = loop {
        if let VoiceEvent::ReplyDone { status, .. } = reply_event(session.as_ref()).await {
            break status;
        }
    };
    releasing.abort();
    assert_eq!(status, ReplyStatus::Completed);
    session.close().await.expect("close");
}

/// A failed attempt is billed before its retry finishes, even if the user interrupts it.
#[tokio::test]
async fn readout_attempt_usage_survives_retry_and_interrupt() {
    for interrupt in [false, true] {
        let release = Arc::new(tokio::sync::Notify::new());
        let (endpoint, _) =
            scripted_readout_server(Arc::clone(&release), 1, /*refuses_results*/ false).await;
        let session = connect_for_speech(&endpoint).await;
        session
            .say(
                "It is four o'clock.".to_string(),
                RequestId("usage".to_string()),
            )
            .await
            .expect("say");
        release.notify_one();

        let first = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let event = session.next_event().await.expect("event").expect("open");
                if let VoiceEvent::ReadoutUsage(usage) = event {
                    break usage;
                }
                assert!(!matches!(
                    event,
                    VoiceEvent::AudioOut(_) | VoiceEvent::ReplyDone { .. }
                ));
            }
        })
        .await
        .expect("first attempt counted while the retry is held");
        let expected = codex_voice::VoiceUsage {
            input_tokens: 120,
            output_tokens: 180,
            total_tokens: 300,
            ..codex_voice::VoiceUsage::default()
        };
        assert_eq!(first, expected);

        if interrupt {
            session.interrupt().await.expect("interrupt");
        } else {
            release.notify_one();
        }
        let (remaining, done) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut remaining = Vec::new();
            loop {
                match session.next_event().await.expect("event").expect("open") {
                    VoiceEvent::ReadoutUsage(usage) => remaining.push(usage),
                    done @ VoiceEvent::ReplyDone { .. } => break (remaining, done),
                    VoiceEvent::AudioOut(_) => assert!(!interrupt),
                    _ => {}
                }
            }
        })
        .await
        .expect("readout ended");
        assert_eq!(remaining, if interrupt { vec![] } else { vec![expected] });
        assert_eq!(
            done,
            VoiceEvent::ReplyDone {
                reply: Some(ReplyId("jtsay_1".to_string())),
                status: if interrupt {
                    ReplyStatus::Cancelled
                } else {
                    ReplyStatus::Completed
                },
                awaits_tool_result: false,
                // An isolated readout does not measure the conversation's context.
                usage: None,
            }
        );
        session.close().await.expect("close");
    }
}

/// Lets every readout the server holds go, as each comes.
fn keep_releasing(release: Arc<tokio::sync::Notify>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            release.notify_one();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
}

#[tokio::test]
async fn codex_s_own_headers_are_not_sent_to_qwen() {
    let release = Arc::new(tokio::sync::Notify::new());
    let (endpoint, received) =
        scripted_readout_server(Arc::clone(&release), 0, /*refuses_results*/ false).await;
    let releasing = keep_releasing(Arc::clone(&release));
    let config = VoiceSessionConfig {
        refused: Default::default(),
        session_id: "s".to_string(),
        model: None,
        instructions: "Be JT.".to_string(),
        tools: Vec::new(),
        voice: "Tina".to_string(),
        mode: SessionMode::Conversation,
        output: OutputModality::Audio,
        turn_detection: TurnDetection::Off,
        transcription_model: None,
    };
    let connection = VoiceConnection {
        base_url: Some(endpoint.clone()),
        api_key: "test-key".to_string(),
        headers: vec![
            ("originator".to_string(), "codex_cli_rs".to_string()),
            ("session_id".to_string(), "session-1".to_string()),
            ("thread_id".to_string(), "thread-1".to_string()),
            (
                "x-codex-turn-metadata".to_string(),
                r#"{"thread_source":"user"}"#.to_string(),
            ),
        ],
    };
    let session = QwenRealtimeVoice::new(&endpoint, /*model*/ None)
        .connect(connection, config, Vec::new())
        .await
        .expect("connect");
    // The readout opens a session of its own, with the same headers.
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("jt-say".to_string()),
        )
        .await
        .expect("say");
    while !matches!(
        reply_event(session.as_ref()).await,
        VoiceEvent::ReplyDone { .. }
    ) {}
    releasing.abort();
    session.close().await.expect("close");

    let mut handshakes = Vec::new();
    while let Ok(message) = received.try_recv() {
        if let Some(headers) = message.get("handshake") {
            handshakes.push(headers.clone());
        }
    }
    assert_eq!(
        handshakes.len(),
        2,
        "the conversation's session and the readout's"
    );
    for headers in handshakes {
        assert_eq!(headers["authorization"], "Bearer test-key");
        for codex_s in [
            "originator",
            "session_id",
            "thread_id",
            "x-codex-turn-metadata",
        ] {
            assert!(
                headers.get(codex_s).is_none(),
                "{codex_s} was sent: {headers}"
            );
        }
    }
}

/// Everything the session tells until a reply ends: its status, where its audio was, and any
/// error, which would end voice.
async fn until_reply_done(
    session: &dyn VoiceSession,
) -> (ReplyStatus, Option<AudioPosition>, Vec<String>) {
    let mut position = None;
    let mut errors = Vec::new();
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), session.next_event())
            .await
            .expect("an event in time");
        match event {
            Err(error) => errors.push(error.to_string()),
            Ok(None) => panic!("the session ended"),
            Ok(Some(VoiceEvent::Error(error))) => errors.push(format!("{error:?}")),
            Ok(Some(VoiceEvent::AudioOut(chunk))) => position = chunk.position,
            Ok(Some(VoiceEvent::ReplyDone { status, .. })) => return (status, position, errors),
            Ok(Some(_)) => {}
        }
    }
}

/// Qwen refusing the items that tell its voice model of a result is logged and dropped: they
/// are best-effort history, and voice goes on.
#[tokio::test]
async fn refused_result_items_do_not_end_voice() {
    let release = Arc::new(tokio::sync::Notify::new());
    let (endpoint, _received) =
        scripted_readout_server(Arc::clone(&release), 0, /*refuses_results*/ true).await;
    let session = connect_for_speech(&endpoint).await;
    let releasing = keep_releasing(Arc::clone(&release));

    // The readout's [RESULT_AVAILABLE] item is refused.
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("first".to_string()),
        )
        .await
        .expect("say");
    let (status, position, mut errors) = until_reply_done(session.as_ref()).await;
    assert_eq!(status, ReplyStatus::Completed);
    // Heard to its end, it is reported with [RESULT_DELIVERY], which is refused too.
    session
        .playback_finished(position.expect("the readout's audio"))
        .await
        .expect("reported");
    session
        .say(
            "It is four o'clock.".to_string(),
            RequestId("second".to_string()),
        )
        .await
        .expect("voice goes on");
    let (status, _, more) = until_reply_done(session.as_ref()).await;
    errors.extend(more);
    releasing.abort();

    assert_eq!(
        (status, errors),
        (ReplyStatus::Completed, Vec::<String>::new())
    );
    session.close().await.expect("close");
}
