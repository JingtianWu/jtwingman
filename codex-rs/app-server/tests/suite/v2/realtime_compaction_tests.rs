use super::*;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use test_case::test_case;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

async fn summary_responses(script: Vec<String>) -> MockServer {
    let server = MockServer::start().await;
    let count = std::sync::atomic::AtomicUsize::new(0);
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            let index = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match script.get(index) {
                Some(body) if body == "DELAY" => core_test_support::responses::sse_response(create_final_assistant_message_sse_response("A late summary.").expect("serialize delayed summary fixture")).set_delay(Duration::from_secs(4)),
                Some(body) if !body.is_empty() => core_test_support::responses::sse_response(body.clone()),
                _ => wiremock::ResponseTemplate::new(400).set_body_json(json!({"error":{"message":"summary temporarily unavailable", "type":"invalid_request_error"}})),
            }
        }).mount(&server).await;
    server
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    Create,
    Summary,
    Delete,
    Oversized,
    LateCreate,
    LateDelete,
}

#[derive(Clone, Copy)]
enum StartupFault {
    None,
    Error,
    Timeout,
}

struct VoiceFixture {
    uri: String,
    requests: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for VoiceFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn utterance(id: &str, previous: Option<&str>, role: &str, text: &str) -> Vec<Value> {
    let mut events = vec![
        json!({"type":"conversation.item.added", "previous_item_id":previous, "item":{"id":id, "type":"message", "role":role, "content":[{"type":if role == "user" { "input_audio" } else { "output_audio" }}]}}),
    ];
    events.push(if role == "user" {
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":id, "transcript":text})
    } else {
        json!({"type":"response.output_audio_transcript.done", "item_id":id, "transcript":text})
    });
    events
}

impl VoiceFixture {
    async fn new(initial: Vec<Value>, fault: Fault) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let uri = format!("ws://{}/realtime", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            let mut first_connection = true;
            let mut rejections = usize::from(matches!(fault, Fault::Create));
            let mut reject_delete = matches!(fault, Fault::Delete);
            let mut delay_delete = matches!(fault, Fault::LateDelete);
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                let mut sent_initial = false;
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value =
                        serde_json::from_str(&text).expect("Realtime request must be JSON");
                    log.lock().await.push(request.clone());
                    let mut replies = Vec::new();
                    match request["type"].as_str() {
                        Some("session.update") => {
                            replies.push(session_updated("sess_compaction"));
                            if first_connection && !sent_initial { replies.extend(initial.clone()); sent_initial = true; }
                        }
                        Some("conversation.item.create") if request["previous_item_id"] == "root" => {
                            if rejections > 0 {
                                rejections -= 1;
                                replies.push(json!({"type":"error", "error":{"event_id":request["event_id"], "code":"invalid_request_error", "message":"maintenance rejected"}}));
                            } else {
                                if matches!(fault, Fault::LateCreate) {
                                    tokio::time::sleep(Duration::from_secs(6)).await;
                                }
                                // This arrives after summary generation and before its checkpoint.
                                replies.extend(utterance("concurrent", Some("a3"), "user", "New fact during installation: lantern."));
                                replies.push(json!({"type":"conversation.item.created", "item":request["item"]}));
                            }
                        }
                        Some("conversation.item.create") => {
                            replies.push(json!({"type":"conversation.item.created", "item":request["item"]}));
                            if request["item"]["content"].to_string().contains("cache check") {
                                replies.push(json!({"type":"response.output_item.done", "item":{"type":"function_call", "id":"fc_cache", "call_id":"cache", "name":"missing", "arguments":"{}", "status":"completed"}}));
                            }
                        }
                        Some("conversation.item.delete") => {
                            if delay_delete && request["item_id"] == "a1" {
                                delay_delete = false;
                                tokio::time::sleep(Duration::from_secs(6)).await;
                            }
                            if reject_delete && request["item_id"] == "a1" {
                                reject_delete = false;
                                replies.push(json!({"type":"error", "error":{"event_id":request["event_id"], "message":"temporary deletion failure"}}));
                            } else { replies.push(json!({"type":"conversation.item.deleted", "item_id":request["item_id"]})); }
                        }
                        Some("conversation.item.retrieve") => replies.push(json!({"type":"conversation.item.retrieved", "item":{"id":request["item_id"], "status":"completed", "content":[{"type":"input_audio", "transcript":"Old fact: the sailboat is Copper Finch."}]}})),
                        Some("response.create") => replies.push(json!({"type":"response.done", "response":{"id":"still_live", "usage":{"total_tokens":100}}})),
                        _ => {}
                    }
                    for reply in replies {
                        if ws
                            .send(Message::Text(reply.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                first_connection = false;
            }
        });
        Ok(Self {
            uri,
            requests,
            task,
        })
    }

    async fn wait_for(&self, predicate: impl Fn(&Value) -> bool) -> Result<Value> {
        self.wait_for_since(/*start*/ 0, predicate).await
    }

    async fn wait_for_since(
        &self,
        start: usize,
        predicate: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        timeout(Duration::from_secs(25), async {
            loop {
                if let Some(request) = self
                    .requests
                    .lock()
                    .await
                    .iter()
                    .skip(start)
                    .find(|request| predicate(request))
                    .cloned()
                {
                    return request;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .context("expected Realtime request")
    }
}

async fn client(
    home: &Path,
    responses: &MockServer,
    voice: &VoiceFixture,
) -> Result<(TestAppServer, String)> {
    create_config_toml(
        home,
        &responses.uri(),
        &voice.uri,
        StartupContextConfig::Generated,
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home)
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;
    let request = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            ..Default::default()
        })
        .await?;
    let thread: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    Ok((mcp, thread.thread.id))
}

async fn start(mcp: &mut TestAppServer, thread: &str) -> Result<()> {
    let request = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread.into(),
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
    read_voice_event(mcp, "ready").await?;
    Ok(())
}

#[test_case(Fault::None; "successful installation")]
#[test_case(Fault::Create; "creation failure recovers without closing voice")]
#[test_case(Fault::Summary; "summary failure survives lower server usage")]
#[test_case(Fault::Delete; "deletion failure retries without closing voice")]
#[test_case(Fault::Oversized; "oversized summary is reduced before installation")]
#[test_case(Fault::LateCreate; "late creation acknowledgement retains the original summary")]
#[test_case(Fault::LateDelete; "late deletion acknowledgement does not replay the mutation")]
#[tokio::test]
async fn live_compaction_retrieves_pending_transcript_and_preserves_timeline(
    fault: Fault,
) -> Result<()> {
    let mut events = utterance(
        "u1",
        None,
        "user",
        "Old fact: the sailboat is Copper Finch.",
    );
    events.pop(); // Force retrieval of the missing input transcript.
    events.extend(utterance(
        "a1",
        Some("u1"),
        "assistant",
        "I will remember the boat.",
    ));
    events.extend(utterance("u2", Some("a1"), "user", "Another request."));
    events.extend(utterance("a2", Some("u2"), "assistant", "Another answer."));
    events.extend(utterance("u3", Some("a2"), "user", "Recent request."));
    events.extend(utterance("a3", Some("u3"), "assistant", "Recent answer."));
    events.push(
        json!({"type":"response.done", "response":{"id":"r", "usage":{"total_tokens":20_000}}}),
    );
    let voice = VoiceFixture::new(events, fault).await?;
    let response =
        create_final_assistant_message_sse_response("The user's sailboat is Copper Finch.")?;
    let script = match fault {
        Fault::Create => vec![response.clone(), response],
        Fault::Summary => vec![String::new(), response],
        Fault::Oversized => vec![
            create_final_assistant_message_sse_response(&"Detailed summary. ".repeat(350))?,
            response,
        ],
        Fault::None | Fault::Delete | Fault::LateCreate | Fault::LateDelete => vec![response],
    };
    let responses = summary_responses(script).await;
    let home = TempDir::new()?;
    let (mut mcp, thread) = client(home.path(), &responses, &voice).await?;
    start(&mut mcp, &thread).await?;
    if matches!(fault, Fault::Summary) {
        timeout(DEFAULT_TIMEOUT, async {
            while responses
                .received_requests()
                .await
                .unwrap_or_default()
                .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        assert!(
            !voice
                .requests
                .lock()
                .await
                .iter()
                .any(|r| r["type"] == "conversation.item.delete")
        );
        let request = mcp
            .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
                thread_id: thread.clone(),
                text: "continue after summary failure".into(),
                request_response: true,
                clicked: false,
                role: ConversationTextRole::User,
                client_user_message_id: None,
                attachments: None,
            })
            .await?;
        let _: ThreadVoiceAppendTextResponse =
            timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
        voice.wait_for(|r| r["type"] == "response.create").await?;
    }
    voice
        .wait_for(|r| r["type"] == "conversation.item.delete" && r["item_id"] == "a1")
        .await?;
    if matches!(fault, Fault::Delete) {
        timeout(DEFAULT_TIMEOUT, async {
            while voice
                .requests
                .lock()
                .await
                .iter()
                .filter(|r| r["type"] == "conversation.item.delete" && r["item_id"] == "a1")
                .count()
                < 2
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
    }
    let requests = voice.requests.lock().await.clone();
    assert!(requests[0]["session"].get("truncation").is_none());
    let summary = requests
        .iter()
        .position(|r| r["previous_item_id"] == "root")
        .context("summary")?;
    let deletion = requests
        .iter()
        .position(|r| r["type"] == "conversation.item.delete")
        .context("delete")?;
    assert!(summary < deletion);
    assert_eq!(requests[summary]["item"]["role"], "system");
    assert!(
        requests
            .iter()
            .any(|r| r["type"] == "conversation.item.retrieve" && r["item_id"] == "u1")
    );
    assert!(
        !requests
            .iter()
            .any(|r| r["type"] == "conversation.item.delete" && r["item_id"] == "concurrent")
    );
    let summaries = responses
        .received_requests()
        .await
        .context("Responses requests")?;
    if matches!(fault, Fault::LateCreate) {
        assert_eq!(
            summaries.len(),
            1,
            "an uncertain creation must retain its generated summary"
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["previous_item_id"] == "root")
                .count(),
            1,
            "do not create another summary while the first is unacknowledged"
        );
    }
    assert!(summaries.iter().any(|r| {
        r.body_json::<Value>()
            .expect("Responses request must be JSON")["input"]
            .to_string()
            .contains("Copper Finch")
    }));
    // The conversation runs on gpt-5.6-terra; voice summaries use their own cheaper model.
    assert!(summaries.iter().all(|r| {
        r.body_json::<Value>()
            .expect("Responses request must be JSON")["model"]
            == "gpt-6-luna"
    }));
    let append = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            thread_id: thread.clone(),
            text: "keep talking".into(),
            request_response: true,
            clicked: false,
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(append)).await??;
    voice.wait_for(|r| r["type"] == "response.create").await?;
    if matches!(fault, Fault::LateDelete) {
        // response.create is served after the delayed delete reply. Observe past
        // the worker's retry interval: a completed deletion must not be resent.
        let duplicate = timeout(Duration::from_secs(4), async {
            loop {
                if voice
                    .requests
                    .lock()
                    .await
                    .iter()
                    .filter(|r| r["type"] == "conversation.item.delete" && r["item_id"] == "a1")
                    .count()
                    > 1
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        assert!(
            duplicate.is_err(),
            "a late successful delete was sent again"
        );
    }
    let timeline = mcp
        .send_thread_timeline_list_request(ThreadTimelineListParams {
            thread_id: thread.clone(),
            cursor: None,
            limit: Some(100),
        })
        .await?;
    let page: ThreadTimelineListResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(timeline)).await??;
    let text = serde_json::to_string(&page)?;
    assert!(text.contains("Copper Finch"));
    assert!(text.contains("lantern"));
    assert!(!text.contains("Detailed summary."));
    timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;
    let before_restart = voice.requests.lock().await.len();
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let resume = mcp
        .send_thread_resume_request(ThreadResumeParams {
            thread_id: thread.clone(),
            ..Default::default()
        })
        .await?;
    let _: ThreadResumeResponse = timeout(DEFAULT_TIMEOUT, mcp.read_response(resume)).await??;
    start(&mut mcp, &thread).await?;
    // The started notification follows socket writes; wait for the mock peer to
    // receive the final replay item before inspecting its asynchronous log.
    voice
        .wait_for_since(before_restart, |r| {
            r["item"]["content"].to_string().contains("keep talking")
        })
        .await?;
    let requests = voice.requests.lock().await.clone();
    let replay = requests[before_restart..]
        .iter()
        .filter(|r| r["type"] == "conversation.item.create")
        .cloned()
        .collect::<Vec<_>>();
    let replay_text = serde_json::to_string(&replay)?;
    assert!(replay_text.contains("Copper Finch"));
    assert!(replay_text.contains("lantern"));
    assert!(!replay_text.contains("Old fact:"));
    assert_eq!(replay_text.matches("lantern").count(), 1);
    timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;

    // Spoken transcripts are stored under the voice session; voice's summary under the model
    // that wrote it.
    let mut lines = Vec::new();
    let mut folders = vec![home.path().join("sessions")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                for line in std::fs::read_to_string(&path)?.lines() {
                    lines.push(serde_json::from_str::<Value>(line)?);
                }
            }
        }
    }
    let segment_origins = lines
        .iter()
        .filter(|line| line["payload"]["type"] == "transcript_segment")
        .map(|line| {
            let origin = &line["payload"]["origin"];
            format!(
                "{} {} {} session recorded: {}",
                origin["runtime"],
                origin["provider"],
                origin["api"],
                origin["session_hash"].is_string()
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        segment_origins,
        std::collections::BTreeSet::from([
            r#""voice" "openai" "openai-realtime" session recorded: true"#.to_string()
        ])
    );
    let summary_origins = lines
        .iter()
        .filter(|line| line["type"] == "voice_checkpoint")
        .map(|line| {
            let origin = &line["payload"]["summary"]["origin"];
            (origin["runtime"].clone(), origin["model"].clone())
        })
        .collect::<Vec<_>>();
    assert!(!summary_origins.is_empty());
    assert!(
        summary_origins
            .iter()
            .all(|origin| *origin == (json!("reasoning"), json!("gpt-6-luna"))),
        "{summary_origins:?}"
    );
    Ok(())
}

#[test_case(StartupFault::None; "summary startup success")]
#[test_case(StartupFault::Error; "failed startup summary still opens voice")]
#[test_case(StartupFault::Timeout; "slow startup summary opens voice then recovers")]
#[tokio::test]
async fn startup_compaction_uses_normal_model_and_falls_back_on_failure(
    fault: StartupFault,
) -> Result<()> {
    let voice = VoiceFixture::new(Vec::new(), Fault::None).await?;
    let mut script = vec![
        create_final_assistant_message_sse_response("Earlier answer.")?,
        create_final_assistant_message_sse_response("Earlier answer.")?,
        create_final_assistant_message_sse_response("Recent assistant response.")?,
    ];
    if matches!(fault, StartupFault::Timeout) {
        script.push("DELAY".into());
    }
    if !matches!(fault, StartupFault::Error) {
        script.push(create_final_assistant_message_sse_response(
            "The old conversation established the Copper Finch sailboat.",
        )?);
    }
    let responses = summary_responses(script).await;
    let home = TempDir::new()?;
    let (mut mcp, thread) = client(home.path(), &responses, &voice).await?;
    // Three turns of about 7,000 tokens exceed the voice history window; each stays under the
    // per-item limit a summary accepts, and the first, oldest one is summarised.
    for text in [
        format!(
            "The sailboat is Copper Finch. {}",
            "ordinary conversation. ".repeat(1200)
        ),
        "ordinary conversation. ".repeat(1200),
        "ordinary conversation. ".repeat(1200),
    ] {
        timeout(
            DEFAULT_TIMEOUT,
            mcp.start_turn_and_wait_for_completion(TurnStartParams {
                thread_id: thread.clone(),
                input: vec![V2UserInput::Text {
                    text,
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            }),
        )
        .await??;
    }
    start(&mut mcp, &thread).await?;
    let recent = voice
        .wait_for(|r| {
            r["item"]["content"]
                .to_string()
                .contains("Recent assistant response.")
        })
        .await?;
    assert_eq!(recent["type"], "conversation.item.create");
    if !matches!(fault, StartupFault::Error) {
        let summary = voice
            .wait_for(|r| {
                r["item"]["role"] == "system"
                    && r["item"]["content"].to_string().contains("Copper Finch")
            })
            .await?;
        assert!(summary.to_string().len() < 4500);
        assert!(
            !voice
                .requests
                .lock()
                .await
                .iter()
                .any(|r| r["type"] == "conversation.item.retrieve"),
            "already-recorded text must not be retrieved as missing speech"
        );
    }
    timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;
    Ok(())
}

#[test_case(true; "enabled memory cache and restart")]
#[test_case(false; "memory off by default stays absent")]
#[tokio::test]
async fn realtime_memory_context_is_cached_for_updates_and_refreshed_on_restart(
    enabled: bool,
) -> Result<()> {
    let voice = VoiceFixture::new(Vec::new(), Fault::None).await?;
    let responses = summary_responses(Vec::new()).await;
    let home = TempDir::new()?;
    create_config_toml(
        home.path(),
        &responses.uri(),
        &voice.uri,
        StartupContextConfig::Generated,
    )?;
    let config = home.path().join("config.toml");
    if enabled {
        let text = std::fs::read_to_string(&config)?;
        std::fs::write(&config, format!("{text}\n[features]\nmemories = true\n"))?;
    }
    std::fs::create_dir_all(home.path().join("memories"))?;
    let index = home.path().join("memories/memory_summary.md");
    std::fs::write(&index, "Copper Finch sailboat")?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    login_with_api_key(&mut mcp, "sk-test-key").await?;
    let request = mcp
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let thread: ThreadStartResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    let thread = thread.thread.id;
    start(&mut mcp, &thread).await?;
    let initial = voice.wait_for(|r| r["type"] == "session.update").await?;
    assert_eq!(
        initial["session"]["instructions"]
            .as_str()
            .context("instructions")?
            .contains("Copper Finch"),
        enabled
    );
    if !enabled {
        timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;
        return Ok(());
    }
    std::fs::write(&index, "Silver Lantern sailboat")?;
    let request = mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            thread_id: thread.clone(),
            text: "cache check".into(),
            request_response: false,
            clicked: false,
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: None,
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request)).await??;
    voice.wait_for(|r| r["type"] == "response.create").await?;
    let requests = voice.requests.lock().await.clone();
    let updates = requests
        .iter()
        .filter(|r| r["type"] == "session.update")
        .collect::<Vec<_>>();
    assert!(updates.len() >= 2);
    assert!(updates.iter().all(|r| {
        r["session"]["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("Copper Finch") && !s.contains("Silver Lantern"))
    }));
    let stop = mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: thread.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse = timeout(DEFAULT_TIMEOUT, mcp.read_response(stop)).await??;
    read_voice_event(&mut mcp, "close").await?;
    start(&mut mcp, &thread).await?;
    voice
        .wait_for(|r| {
            r["session"]["instructions"].as_str().is_some_and(|text| {
                text.contains("Silver Lantern") && !text.contains("Copper Finch")
            })
        })
        .await?;
    timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;
    Ok(())
}

#[tokio::test]
async fn stop_during_startup_summary_does_not_open_a_voice_connection() -> Result<()> {
    let voice = VoiceFixture::new(Vec::new(), Fault::None).await?;
    let responses = summary_responses(vec![
        create_final_assistant_message_sse_response("Earlier answer.")?,
        create_final_assistant_message_sse_response("Earlier answer.")?,
        create_final_assistant_message_sse_response("Recent answer.")?,
        "DELAY".into(),
    ])
    .await;
    let home = TempDir::new()?;
    let (mut mcp, thread) = client(home.path(), &responses, &voice).await?;
    // Three turns exceed the voice history window, so the voice start waits on a summary.
    for _ in 0..3 {
        timeout(
            DEFAULT_TIMEOUT,
            mcp.start_turn_and_wait_for_completion(TurnStartParams {
                thread_id: thread.clone(),
                input: vec![V2UserInput::Text {
                    text: "old conversation. ".repeat(1500),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            }),
        )
        .await??;
    }
    let start_request = mcp
        .send_thread_realtime_start_request(LocalThreadVoiceStartParams {
            thread_id: thread.clone(),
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
        timeout(DEFAULT_TIMEOUT, mcp.read_response(start_request)).await??;
    timeout(DEFAULT_TIMEOUT, async {
        while responses
            .received_requests()
            .await
            .unwrap_or_default()
            .len()
            < 4
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let stop = mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams { thread_id: thread })
        .await?;
    let _: ThreadVoiceStopResponse = timeout(DEFAULT_TIMEOUT, mcp.read_response(stop)).await??;
    read_voice_event(&mut mcp, "close").await?;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(voice.requests.lock().await.is_empty());
    timeout(DEFAULT_TIMEOUT, mcp.shutdown_gracefully()).await??;
    Ok(())
}
