use std::collections::HashMap;

use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolResultEntry;
use codex_voice::ContextItem;
use codex_voice::ReplyId;
use codex_voice::ToolReply;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::endpoint::realtime_websocket::protocol_common::NO_ACTIVE_RESPONSE_CANCEL_ERROR;
use crate::provider::RetryConfig;
use codex_voice::ItemKind;

fn entry(id: &str, role: MessageRole, text: &str) -> ConversationEntry {
    ConversationEntry {
        id: Some(id.to_string()),
        origin: EntryOrigin {
            runtime: EntryRuntime::Voice,
            provider: "openai".to_string(),
            api: ADAPTER_ID.to_string(),
            model: OPENAI_DEFAULT_REALTIME_MODEL.to_string(),
            base_url_hash: None,
            session_hash: None,
        },
        metadata: None,
        harness: None,
        body: EntryBody::Message(MessageEntry {
            role,
            content: vec![EntryContent::Text {
                text: text.to_string(),
            }],
            phase: None,
            signature: None,
        }),
    }
}

fn config() -> VoiceSessionConfig {
    VoiceSessionConfig {
        refused: Default::default(),
        session_id: "thread_1".to_string(),
        model: None,
        instructions: "Be JT.".to_string(),
        tools: vec![
            codex_voice::remain_silent_tool(),
            FunctionTool {
                name: "clock".to_string(),
                description: "Tells the time.".to_string(),
                strict: false,
                deferred: false,
                parameters: codex_protocol::json_schema::JsonSchema::object(
                    Default::default(),
                    /*required*/ None,
                    /*additional_properties*/ None,
                ),
                output_schema: None,
            },
        ],
        voice: "cedar".to_string(),
        mode: SessionMode::Conversation,
        output: OutputModality::Audio,
        turn_detection: TurnDetection::Provider {
            silence_ms: REALTIME_SERVER_VAD_SILENCE_MS,
            replies: false,
            interrupts: false,
        },
        transcription_model: Some("gpt-4o-transcribe".to_string()),
    }
}

/// A Realtime server that acknowledges JT's item creates and deletes, sends what the test
/// queues, and reports every message JT sends.
async fn server(
    acknowledge: bool,
) -> (
    OpenAiRealtimeVoice,
    mpsc::UnboundedReceiver<Value>,
    mpsc::UnboundedSender<Value>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let (sent_tx, sent_rx) = mpsc::unbounded_channel();
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("websocket");
        loop {
            tokio::select! {
                message = ws.next() => {
                    let Some(Ok(Message::Text(text))) = message else { return };
                    let message: Value = serde_json::from_str(&text).expect("json");
                    let ack = match message["type"].as_str() {
                        Some("conversation.item.create") if message["event_id"].is_string() => {
                            Some(json!({"type": "conversation.item.added", "item": message["item"]}))
                        }
                        Some("conversation.item.delete") => {
                            Some(json!({"type": "conversation.item.deleted", "item_id": message["item_id"]}))
                        }
                        _ => None,
                    };
                    let _ = sent_tx.send(message);
                    if let Some(ack) = ack.filter(|_| acknowledge) {
                        ws.send(Message::Text(ack.to_string().into())).await.expect("ack");
                    }
                }
                Some(event) = push_rx.recv() => {
                    ws.send(Message::Text(event.to_string().into())).await.expect("send");
                }
            }
        }
    });
    let provider = Provider {
        name: "test".to_string(),
        base_url: format!("http://{addr}"),
        query_params: Some(HashMap::new()),
        headers: HeaderMap::new(),
        retry: RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(1),
            retry_429: false,
            retry_5xx: false,
            retry_transport: false,
        },
        stream_idle_timeout: Duration::from_secs(5),
    };
    (
        OpenAiRealtimeVoice::new(provider, HeaderMap::new()),
        sent_rx,
        push_tx,
    )
}

fn connection() -> VoiceConnection {
    VoiceConnection {
        base_url: None,
        api_key: "test-key".to_string(),
        headers: Vec::new(),
    }
}

async fn next_sent(sent: &mut mpsc::UnboundedReceiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(5), sent.recv())
        .await
        .expect("a message in time")
        .expect("a message")
}

#[tokio::test]
async fn connecting_configures_the_session_and_creates_the_context_in_order() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let context = vec![
        entry("msg_a", MessageRole::User, "hello"),
        entry("msg_b", MessageRole::Assistant, "hi"),
    ];

    let _session = adapter
        .connect(connection(), config(), context)
        .await
        .expect("connect");

    let update = next_sent(&mut sent).await;
    assert_eq!(update["type"], "session.update");
    let tools = update["session"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(tools, vec!["remain_silent", "clock"]);
    assert_eq!(update["session"]["audio"]["output"]["voice"], "cedar");
    assert_eq!(
        update["session"]["audio"]["input"]["transcription"]["model"],
        "gpt-4o-transcribe"
    );
    assert_eq!(
        update["session"]["audio"]["input"]["turn_detection"]["create_response"],
        false
    );
    let first = next_sent(&mut sent).await;
    let second = next_sent(&mut sent).await;
    assert_eq!(
        (
            first["previous_item_id"].clone(),
            first["item"]["id"].clone()
        ),
        (json!("root"), json!(item_id("msg_a", 0)))
    );
    assert_eq!(
        (
            second["previous_item_id"].clone(),
            second["item"]["content"][0]["type"].clone()
        ),
        (json!(item_id("msg_a", 0)), json!("output_text"))
    );
}

#[tokio::test]
async fn an_unknown_voice_is_refused_before_connecting() {
    let (adapter, _sent, _push) = server(/*acknowledge*/ true).await;
    let config = VoiceSessionConfig {
        refused: Default::default(),
        voice: "nobody".to_string(),
        ..config()
    };

    let Err(err) = adapter.connect(connection(), config, Vec::new()).await else {
        panic!("expected a refusal");
    };

    assert_eq!(err.class, VoiceErrorClass::Configuration);
}

#[tokio::test]
async fn an_update_removes_dropped_items_recreates_changed_ones_and_keeps_provider_items() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(
            connection(),
            config(),
            vec![
                entry("msg_a", MessageRole::User, "hello"),
                entry("msg_b", MessageRole::Assistant, "hi"),
            ],
        )
        .await
        .expect("connect");
    for _ in 0..3 {
        next_sent(&mut sent).await;
    }
    // The user speaks: the provider makes the item.
    push.send(json!({
        "type": "conversation.item.added",
        "previous_item_id": item_id("msg_b", 0),
        "item": {"id": "item_speech", "type": "message", "role": "user", "content": []},
    }))
    .expect("push");
    assert_eq!(
        session.next_event().await.expect("event"),
        Some(VoiceEvent::ItemAdded {
            item: ItemId("item_speech".to_string()),
            previous: PreviousItem::Item(ItemId(item_id("msg_b", 0))),
            kind: ItemKind::UserMessage,
        })
    );

    session
        .update_context(vec![
            ContextItem::Entry(entry("msg_b", MessageRole::Assistant, "hi there")),
            ContextItem::Keep(ItemId("item_speech".to_string())),
        ])
        .await
        .expect("update");

    let mut changes = Vec::new();
    for _ in 0..3 {
        let message = next_sent(&mut sent).await;
        changes.push((
            message["type"].as_str().unwrap_or_default().to_string(),
            message["item_id"]
                .as_str()
                .or_else(|| message["item"]["id"].as_str())
                .unwrap_or_default()
                .to_string(),
        ));
    }
    assert_eq!(
        changes,
        vec![
            ("conversation.item.delete".to_string(), item_id("msg_a", 0)),
            ("conversation.item.delete".to_string(), item_id("msg_b", 0)),
            ("conversation.item.create".to_string(), item_id("msg_b", 0)),
        ]
    );
}

#[tokio::test]
async fn events_reach_jt_in_its_own_terms() {
    let (adapter, _sent, push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    for event in [
        json!({"type": "response.created", "response": {"id": "resp_1", "metadata": {"request_id": "jt_reply_3"}}}),
        json!({"type": "conversation.item.done", "item": {"id": "call_item", "type": "function_call", "name": "remain_silent", "call_id": "call_9"}}),
        json!({"type": "error", "error": {"message": NO_ACTIVE_RESPONSE_CANCEL_ERROR}}),
        json!({"type": "error", "error": {"message": "bad key", "code": "invalid_api_key"}}),
    ] {
        push.send(event).expect("push");
    }

    let mut events = Vec::new();
    for _ in 0..4 {
        events.push(session.next_event().await.expect("event").expect("open"));
    }

    assert_eq!(
        events,
        vec![
            VoiceEvent::ReplyStarted {
                reply: ReplyId("resp_1".to_string()),
                request: Some(RequestId("jt_reply_3".to_string())),
            },
            VoiceEvent::Silence {
                call_id: "call_9".to_string(),
                item: ItemId("call_item".to_string()),
            },
            VoiceEvent::Error(VoiceError::new(
                VoiceErrorClass::NothingToInterrupt,
                NO_ACTIVE_RESPONSE_CANCEL_ERROR,
            )),
            VoiceEvent::Error(VoiceError::new(VoiceErrorClass::Permanent, "bad key")),
        ]
    );
}

#[tokio::test]
async fn say_asks_for_the_exact_words_without_context_or_tools() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;

    session
        .say(
            "It is \"four\" o'clock.".to_string(),
            RequestId("jt_reply_1".to_string()),
        )
        .await
        .expect("say");

    // Nothing joins the conversation before the reply: the user's request is not read again.
    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "response.create", "response": {
            "metadata": {"request_id": "jt_reply_1"},
            "input": [],
            "instructions": "Say exactly the following:\nIt is \"four\" o'clock.",
            "tool_choice": "none",
        }})
    );
}

#[tokio::test]
async fn a_reply_request_carries_its_own_tools_choice_and_one_call() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;

    session
        .generate_reply(ReplyRequest {
            id: RequestId("jt_reply_2".to_string()),
            instructions: None,
            tool_choice: Some(ToolChoice::None),
            tools: Some(Vec::new()),
            parallel_tool_calls: Some(false),
        })
        .await
        .expect("reply");

    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "response.create", "response": {
            "metadata": {"request_id": "jt_reply_2"},
            "tool_choice": "none",
            "tools": [],
            "parallel_tool_calls": false,
        }})
    );
}

#[tokio::test]
async fn a_tool_result_is_created_under_its_entrys_id() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    let result = ConversationEntry {
        body: EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some("call_1".to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Text("12:00".to_string()),
            success: Some(true),
        }),
        ..entry("fco_1", MessageRole::User, "")
    };

    session
        .submit_tool_result(VoiceToolResult {
            entry: result,
            reply: ToolReply::Later,
        })
        .await
        .expect("result");

    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "conversation.item.create", "event_id": "jt_context_0", "item": {
            "type": "function_call_output",
            "call_id": "call_1",
            "output": "12:00",
            "id": item_id("fco_1", 0),
        }})
    );
}

#[tokio::test]
async fn changed_predecessors_are_recreated_before_new_items() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(
            connection(),
            config(),
            vec![entry("a", MessageRole::User, "old")],
        )
        .await
        .expect("connect");
    for _ in 0..2 {
        next_sent(&mut sent).await;
    }
    session
        .update_context(vec![
            ContextItem::Entry(entry("a", MessageRole::User, "changed")),
            ContextItem::Entry(entry("b", MessageRole::Assistant, "new")),
        ])
        .await
        .expect("update");
    assert_eq!(next_sent(&mut sent).await["item_id"], item_id("a", 0));
    let first = next_sent(&mut sent).await;
    let second = next_sent(&mut sent).await;
    assert_eq!(
        (
            first["item"]["id"].clone(),
            first["previous_item_id"].clone()
        ),
        (json!(item_id("a", 0)), json!("root"))
    );
    assert_eq!(
        (
            second["item"]["id"].clone(),
            second["previous_item_id"].clone()
        ),
        (json!(item_id("b", 0)), json!(item_id("a", 0)))
    );
}

#[tokio::test]
async fn an_untranscribed_provider_message_stays_in_context() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    push.send(json!({"type": "conversation.item.added", "item": {
        "id": "speech", "type": "message", "role": "user", "content": []
    }}))
    .expect("push");
    session.next_event().await.expect("event");
    let mut speech = entry("speech", MessageRole::User, "");
    if let EntryBody::Message(message) = &mut speech.body {
        message.content.clear();
    }
    session
        .update_context(vec![ContextItem::Entry(speech)])
        .await
        .expect("update");
    session.interrupt().await.expect("barrier");
    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "response.cancel"})
    );
}

#[tokio::test]
async fn short_commit_attempts_keep_buffered_audio_until_enough_arrives() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    for _ in 0..2 {
        session
            .push_audio(AudioFrame {
                data: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    vec![0u8; 2880],
                ),
                sample_rate: 24_000,
                channels: 1,
                samples_per_channel: None,
            })
            .await
            .expect("audio");
        session.commit_audio().await.expect("commit");
        assert_eq!(
            next_sent(&mut sent).await["type"],
            "input_audio_buffer.append"
        );
    }
    session.interrupt().await.expect("barrier");
    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "input_audio_buffer.commit"})
    );
    assert_eq!(
        next_sent(&mut sent).await,
        json!({"type": "response.cancel"})
    );
}

#[tokio::test]
async fn connecting_applies_manual_and_custom_turn_detection() {
    for detection in [
        TurnDetection::Off,
        TurnDetection::Provider {
            silence_ms: 900,
            replies: true,
            interrupts: false,
        },
    ] {
        for mode in [SessionMode::Conversation, SessionMode::Transcription] {
            let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
            let session = adapter
                .connect(
                    connection(),
                    VoiceSessionConfig {
                        refused: Default::default(),
                        turn_detection: detection,
                        mode,
                        ..config()
                    },
                    Vec::new(),
                )
                .await
                .expect("connect");
            next_sent(&mut sent).await;
            let expected = match detection {
                TurnDetection::Off => Value::Null,
                TurnDetection::Provider { .. } => json!({
                    "type": "server_vad", "silence_duration_ms": 900,
                    "create_response": true, "interrupt_response": false,
                }),
            };
            assert_eq!(
                next_sent(&mut sent).await,
                json!({
                    "type": "session.update", "session": {
                        "type": if mode == SessionMode::Conversation { "realtime" } else { "transcription" },
                        "audio": {"input": {"turn_detection": expected}},
                    },
                })
            );
            session.close().await.expect("close");
        }
    }
}

#[tokio::test]
async fn interrupted_updates_keep_tracking_acknowledgements_before_the_next_diff() {
    for cancel in [false, true] {
        let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
        let session = adapter
            .connect(connection(), config(), Vec::new())
            .await
            .expect("connect");
        next_sent(&mut sent).await;
        let updating = Arc::clone(&session);
        let update = tokio::spawn(async move {
            updating
                .update_context(vec![ContextItem::Entry(entry(
                    "a",
                    MessageRole::User,
                    "hello",
                ))])
                .await
        });
        let create = next_sent(&mut sent).await;
        push.send(json!({"type": "conversation.item.added", "item": create["item"]}))
            .expect("ack");
        update.await.expect("join").expect("create");
        let updating = Arc::clone(&session);
        let update = tokio::spawn(async move { updating.update_context(Vec::new()).await });
        let delete = next_sent(&mut sent).await;
        assert_eq!(delete["type"], "conversation.item.delete");
        if cancel {
            update.abort();
            assert!(update.await.expect_err("cancelled").is_cancelled());
        } else {
            assert_eq!(
                update.await.expect("join").expect_err("timeout").class,
                VoiceErrorClass::Transient
            );
        }
        push.send(json!({"type": "conversation.item.deleted", "item_id": delete["item_id"]}))
            .expect("ack");
        session
            .update_context(Vec::new())
            .await
            .expect("settle the prior delete");
        session.interrupt().await.expect("barrier");
        assert_eq!(
            next_sent(&mut sent).await,
            json!({"type": "response.cancel"})
        );
    }
}

#[tokio::test]
async fn appended_entries_follow_the_last_item_and_the_copy_lists_them() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(
            connection(),
            config(),
            vec![entry("a", MessageRole::User, "hello")],
        )
        .await
        .expect("connect");
    for _ in 0..2 {
        next_sent(&mut sent).await;
    }

    session
        .append_context(vec![entry("b", MessageRole::Assistant, "hi")])
        .await
        .expect("append");

    let appended = next_sent(&mut sent).await;
    assert_eq!(
        (
            appended["type"].clone(),
            appended["previous_item_id"].clone(),
            appended["item"]["id"].clone(),
        ),
        (
            json!("conversation.item.create"),
            Value::Null,
            json!(item_id("b", 0))
        )
    );
    assert_eq!(
        session.context_items(),
        vec![ItemId(item_id("a", 0)), ItemId(item_id("b", 0))]
    );
}

#[tokio::test]
async fn an_item_to_keep_that_the_provider_lacks_is_not_made_again() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;

    session
        .update_context(vec![
            ContextItem::Keep(ItemId("item_gone".to_string())),
            ContextItem::Entry(entry("a", MessageRole::User, "hello")),
        ])
        .await
        .expect("update");

    let created = next_sent(&mut sent).await;
    assert_eq!(
        (
            created["previous_item_id"].clone(),
            created["item"]["id"].clone()
        ),
        (json!("root"), json!(item_id("a", 0)))
    );
    assert_eq!(session.context_items(), vec![ItemId(item_id("a", 0))]);
}

#[tokio::test]
async fn removing_speech_preserves_a_summary_whose_creation_is_still_pending() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    let appending = Arc::clone(&session);
    let append = tokio::spawn(async move {
        appending
            .append_context(vec![entry("speech", MessageRole::User, "discard this")])
            .await
    });
    let appended = next_sent(&mut sent).await;
    push.send(json!({"type": "conversation.item.added", "item": appended["item"]}))
        .expect("acknowledge speech");
    append.await.expect("append task").expect("speech");
    let speech = ItemId(item_id("speech", 0));
    let summary = entry("summary", MessageRole::Assistant, "remember this");
    let updating = Arc::clone(&session);
    let install = tokio::spawn(async move {
        updating
            .update_context(vec![
                ContextItem::Entry(summary),
                ContextItem::Keep(ItemId(item_id("speech", 0))),
            ])
            .await
    });
    let create = next_sent(&mut sent).await;
    // Discard starts while the summary's acknowledgement is outstanding.
    let edit = ContextEdit {
        remove: vec![speech.clone()],
        ..ContextEdit::default()
    };
    let updating = Arc::clone(&session);
    let discard = tokio::spawn(async move { updating.edit_context(edit).await });
    push.send(json!({"type": "conversation.item.added", "item": create["item"]}))
        .expect("acknowledge summary");
    install.await.expect("install task").expect("install");
    let deletion = next_sent(&mut sent).await;
    assert_eq!(deletion["item_id"], json!(speech.0));
    push.send(json!({"type": "conversation.item.deleted", "item_id": deletion["item_id"]}))
        .expect("acknowledge deletion");
    tokio::time::timeout(Duration::from_secs(1), discard)
        .await
        .expect("no unrelated deletion needs acknowledging")
        .expect("discard task")
        .expect("discard");
    assert_eq!(session.context_items(), vec![ItemId(item_id("summary", 0))]);
}

#[tokio::test]
async fn a_context_retry_reports_its_latest_outcome() {
    for accepted in [true, false] {
        let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
        let session = adapter
            .connect(connection(), config(), Vec::new())
            .await
            .expect("connect");
        next_sent(&mut sent).await;
        let edit = ContextEdit {
            prepend: vec![entry("summary", MessageRole::Assistant, "remember this")],
            ..ContextEdit::default()
        };
        let updating = Arc::clone(&session);
        let first_edit = edit.clone();
        let first = tokio::spawn(async move { updating.edit_context(first_edit).await });
        let create = next_sent(&mut sent).await;
        first.abort();
        assert!(first.await.expect_err("cancelled caller").is_cancelled());
        push.send(json!({"type": "error", "error": {
            "event_id": create["event_id"], "message": "creation refused"
        }}))
        .expect("late rejection");
        let updating = Arc::clone(&session);
        let retry = tokio::spawn(async move { updating.edit_context(edit).await });
        let create = next_sent(&mut sent).await;
        let id = ItemId(item_id("summary", 0));
        let (reply, rejected, remote) = if accepted {
            (
                json!({"type": "conversation.item.added", "item": create["item"]}),
                Vec::new(),
                vec![id],
            )
        } else {
            (
                json!({"type": "error", "error": {
                    "event_id": create["event_id"], "message": "still refused"
                }}),
                vec![id],
                Vec::new(),
            )
        };
        push.send(reply).expect("retry answered");
        assert_eq!(
            retry.await.expect("retry task").expect("retry"),
            ContextUpdate { rejected }
        );
        assert_eq!(session.context_items(), remote);
    }
}

fn call_entry(id: &str, call_id: &str) -> ConversationEntry {
    ConversationEntry {
        body: EntryBody::ToolCall(codex_history::entry::ToolCallEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.to_string()),
            name: "delegate".to_string(),
            namespace: None,
            arguments: "{}".to_string(),
            encrypted_arguments: None,
            thought_signature: None,
        }),
        ..entry(id, MessageRole::User, "")
    }
}

fn result_entry(id: &str, call_id: &str) -> ConversationEntry {
    ConversationEntry {
        body: EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Text("news".to_string()),
            success: Some(true),
        }),
        ..entry(id, MessageRole::User, "")
    }
}

/// OpenAI's refusal of the request `event_id` names.
fn refusal(event_id: &Value, code: &str) -> Value {
    json!({"type": "error", "event_id": "event_test", "error": {
        "type": "invalid_request_error", "code": code, "message": "refused",
        "param": null, "event_id": event_id}})
}

async fn nothing_sent(sent: &mut mpsc::UnboundedReceiver<Value>) {
    assert!(
        tokio::time::timeout(Duration::from_millis(200), sent.recv())
            .await
            .is_err(),
        "nothing more is sent"
    );
}

#[tokio::test]
async fn every_item_jt_creates_carries_an_event_id() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    session
        .append_context(vec![entry("msg_a", MessageRole::User, "hello")])
        .await
        .expect("append");
    session
        .push_video("data:image/png;base64,aGk=".to_string())
        .await
        .expect("video");
    session
        .submit_tool_result(VoiceToolResult {
            entry: result_entry("fco_1", "call_1"),
            reply: ToolReply::Later,
        })
        .await
        .expect("result");
    let mut event_ids = Vec::new();
    for _ in 0..3 {
        let create = next_sent(&mut sent).await;
        assert_eq!(create["type"], "conversation.item.create");
        event_ids.push(create["event_id"].clone());
    }
    assert_eq!(
        event_ids,
        vec![
            json!("jt_context_0"),
            json!("jt_context_1"),
            json!("jt_context_2")
        ]
    );
}

/// One refused item makes OpenAI refuse each item after it, and a result whose call is
/// missing. Only the refused one stays out.
#[tokio::test]
async fn a_refused_item_fails_alone_and_what_followed_it_is_made_again() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
    let context = vec![
        entry("msg_a", MessageRole::User, "hello"),
        entry("msg_b", MessageRole::Assistant, "refuse me"),
        call_entry("fc_c", "call_c"),
        result_entry("fco_c", "call_c"),
    ];
    let mut config = config();
    let refused = RefusedItems::default();
    config.refused = refused.clone();
    let connecting =
        tokio::spawn(async move { adapter.connect(connection(), config, context).await });
    next_sent(&mut sent).await;
    let mut creates = Vec::new();
    for _ in 0..4 {
        creates.push(next_sent(&mut sent).await);
    }
    push.send(json!({"type": "conversation.item.added", "item": creates[0]["item"]}))
        .expect("a");
    push.send(refusal(&creates[1]["event_id"], "invalid_value"))
        .expect("b");
    push.send(refusal(
        &creates[2]["event_id"],
        "item_create_invalid_previous_item_id",
    ))
    .expect("c");
    // OpenAI names only the call of a result whose call is missing.
    push.send(json!({"type": "error", "event_id": "event_test", "error": {
        "type": "invalid_request_error", "code": "invalid_tool_call_id",
        "message": "Tool call ID 'call_c' not found in conversation.",
        "param": null, "event_id": null}}))
        .expect("result");
    let retried = [next_sent(&mut sent).await, next_sent(&mut sent).await];
    assert_eq!(
        retried
            .iter()
            .map(|create| (
                create["previous_item_id"].clone(),
                create["item"]["id"].clone()
            ))
            .collect::<Vec<_>>(),
        vec![
            (json!(item_id("msg_a", 0)), json!(item_id("fc_c", 0))),
            (json!(item_id("fc_c", 0)), json!(item_id("fco_c", 0))),
        ]
    );
    for create in &retried {
        push.send(json!({"type": "conversation.item.added", "item": create["item"]}))
            .expect("retry");
    }
    let session = connecting.await.expect("connect task").expect("connect");
    assert_eq!(
        session.context_items(),
        vec![
            ItemId(item_id("msg_a", 0)),
            ItemId(item_id("fc_c", 0)),
            ItemId(item_id("fco_c", 0)),
        ]
    );
    assert!(refused.contains(&ItemId(item_id("msg_b", 0))));
    // No refusal reached JT as an error: the session goes on.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), session.next_event())
            .await
            .is_err(),
        "no event for JT"
    );
}

#[tokio::test]
async fn a_refused_call_takes_its_result_and_neither_is_sent_again_on_any_connection() {
    let refused = RefusedItems::default();
    let context = vec![
        entry("msg_a", MessageRole::User, "hello"),
        call_entry("fc_c", "call_c"),
        result_entry("fco_c", "call_c"),
    ];
    let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
    let mut first = config();
    first.refused = refused.clone();
    let replay = context.clone();
    let connecting =
        tokio::spawn(async move { adapter.connect(connection(), first, replay).await });
    next_sent(&mut sent).await;
    let creates = [
        next_sent(&mut sent).await,
        next_sent(&mut sent).await,
        next_sent(&mut sent).await,
    ];
    push.send(json!({"type": "conversation.item.added", "item": creates[0]["item"]}))
        .expect("a");
    push.send(refusal(&creates[1]["event_id"], "string_above_max_length"))
        .expect("call");
    push.send(refusal(&creates[2]["event_id"], "invalid_tool_call_id"))
        .expect("result");
    let session = connecting.await.expect("connect task").expect("connect");
    // The result's call is refused, so the second pass does not send the result again.
    nothing_sent(&mut sent).await;
    assert_eq!(session.context_items(), vec![ItemId(item_id("msg_a", 0))]);

    // A later update on this connection leaves them out.
    let updating = Arc::clone(&session);
    let later = context.clone();
    let update = tokio::spawn(async move {
        updating
            .update_context(later.into_iter().map(ContextItem::Entry).collect())
            .await
    });
    update.await.expect("update task").expect("update");
    nothing_sent(&mut sent).await;
    session
        .append_context(vec![result_entry("fco_c", "call_c")])
        .await
        .expect("append");
    nothing_sent(&mut sent).await;

    // So does the next connection's replay.
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let mut second = config();
    second.refused = refused.clone();
    let _session = adapter
        .connect(connection(), second, context)
        .await
        .expect("reconnect");
    next_sent(&mut sent).await;
    assert_eq!(
        next_sent(&mut sent).await["item"]["id"],
        json!(item_id("msg_a", 0))
    );
    nothing_sent(&mut sent).await;
}

#[tokio::test]
async fn a_duplicate_item_counts_as_created() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
    let connecting = tokio::spawn(async move {
        adapter
            .connect(
                connection(),
                config(),
                vec![entry("msg_a", MessageRole::User, "hello")],
            )
            .await
    });
    next_sent(&mut sent).await;
    let create = next_sent(&mut sent).await;
    push.send(refusal(
        &create["event_id"],
        "item_create_duplicate_item_id",
    ))
    .expect("duplicate");
    let session = connecting.await.expect("connect task").expect("connect");
    assert_eq!(session.context_items(), vec![ItemId(item_id("msg_a", 0))]);
}

#[tokio::test]
async fn a_tool_result_refusal_is_kept_before_any_later_context_update() {
    let (adapter, mut sent, push) = server(/*acknowledge*/ false).await;
    let mut first = config();
    let refused = first.refused.clone();
    let result = result_entry("refused_result", "missing_call");
    let session = adapter
        .connect(connection(), first.clone(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    session
        .submit_tool_result(VoiceToolResult {
            entry: result.clone(),
            reply: ToolReply::Later,
        })
        .await
        .expect("result");
    let request = next_sent(&mut sent).await;
    push.send(refusal(&request["event_id"], "invalid_tool_call_id"))
        .expect("refuse");
    // This later event proves the reader has processed the refusal, without settling context.
    push.send(json!({"type": "session.updated", "session": {"id": "after_refusal"}}))
        .expect("barrier");
    assert!(matches!(
        session.next_event().await.expect("event"),
        Some(VoiceEvent::SessionUpdated { .. })
    ));
    assert!(refused.contains(&ItemId(item_id("refused_result", 0))));
    session.close().await.expect("close");

    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    first.refused = refused;
    let _session = adapter
        .connect(connection(), first, vec![result])
        .await
        .expect("reconnect");
    next_sent(&mut sent).await;
    nothing_sent(&mut sent).await;
}

/// Frames on a new connection are not mistaken for frames an earlier connection had refused:
/// refusals are kept for the whole conversation, so frame ids are never reused.
#[tokio::test]
async fn a_frame_refused_on_one_connection_does_not_silence_frames_on_the_next() {
    let refused = RefusedItems::default();
    let mut first_frame = None;
    for connection_number in 0..2 {
        let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
        let mut config = config();
        config.refused = refused.clone();
        let session = adapter
            .connect(connection(), config, Vec::new())
            .await
            .expect("connect");
        next_sent(&mut sent).await;
        session
            .push_video("data:image/png;base64,aGk=".to_string())
            .await
            .expect("video");
        let create = tokio::time::timeout(Duration::from_secs(2), sent.recv())
            .await
            .unwrap_or_else(|_| panic!("connection {connection_number} sends its frame"))
            .expect("sent");
        assert_eq!(create["type"], "conversation.item.create");
        let id = create["item"]["id"].as_str().expect("an id").to_string();
        match &first_frame {
            None => {
                // The provider refused the first connection's frame for good.
                refused.insert(ItemId(id.clone()));
                first_frame = Some(id);
            }
            Some(first) => assert_ne!(&id, first),
        }
    }
}

/// Temporary context for the user's message: a label and a screenshot in one user message.
fn screens_entry(id: &str) -> ConversationEntry {
    let mut screens = entry(
        id,
        MessageRole::User,
        "Current display screenshot monitor=1",
    );
    screens.body = EntryBody::Message(MessageEntry {
        role: MessageRole::User,
        content: vec![
            EntryContent::Text {
                text: "Current display screenshot monitor=1".to_string(),
            },
            EntryContent::Image {
                url: "data:image/png;base64,AAAA".to_string(),
                detail: None,
            },
        ],
        phase: None,
        signature: None,
    });
    screens
}

#[tokio::test]
async fn an_insertion_goes_just_before_the_named_item_and_is_removed_by_its_id() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(
            connection(),
            config(),
            vec![
                entry("a", MessageRole::User, "hello"),
                entry("b", MessageRole::Assistant, "hi"),
                entry("c", MessageRole::User, "what is on my screen?"),
            ],
        )
        .await
        .expect("connect");
    for _ in 0..4 {
        next_sent(&mut sent).await;
    }
    let screens = screens_entry("screens");
    let screens_id = session.item_ids(&screens);

    let outcome = session
        .edit_context(ContextEdit {
            insert_before: Some((ItemId(item_id("c", 0)), vec![screens])),
            ..ContextEdit::default()
        })
        .await
        .expect("insert");

    assert_eq!(outcome, ContextUpdate::default());
    let created = next_sent(&mut sent).await;
    assert_eq!(
        (
            created["type"].clone(),
            created["previous_item_id"].clone(),
            created["item"].clone(),
        ),
        (
            json!("conversation.item.create"),
            json!(item_id("b", 0)),
            json!({
                "id": item_id("screens", 0),
                "type": "message",
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Current display screenshot monitor=1"},
                    {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
                ],
            }),
        )
    );
    nothing_sent(&mut sent).await;
    assert_eq!(
        session.context_items(),
        vec![
            ItemId(item_id("a", 0)),
            ItemId(item_id("b", 0)),
            ItemId(item_id("screens", 0)),
            ItemId(item_id("c", 0)),
        ]
    );
    assert_eq!(screens_id, vec![ItemId(item_id("screens", 0))]);

    // After the reply the item goes, and only it.
    let outcome = session
        .edit_context(ContextEdit {
            remove: screens_id,
            ..ContextEdit::default()
        })
        .await
        .expect("remove");
    assert_eq!(outcome, ContextUpdate::default());
    let deleted = next_sent(&mut sent).await;
    assert_eq!(
        (deleted["type"].clone(), deleted["item_id"].clone()),
        (
            json!("conversation.item.delete"),
            json!(item_id("screens", 0))
        )
    );
    nothing_sent(&mut sent).await;
    assert_eq!(
        session.context_items(),
        vec![
            ItemId(item_id("a", 0)),
            ItemId(item_id("b", 0)),
            ItemId(item_id("c", 0)),
        ]
    );
}

#[tokio::test]
async fn a_missing_insertion_anchor_preserves_an_already_present_item() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let screens = screens_entry("screens");
    let session = adapter
        .connect(connection(), config(), vec![screens.clone()])
        .await
        .expect("connect");
    for _ in 0..2 {
        next_sent(&mut sent).await;
    }
    let screens_ids = session.item_ids(&screens);

    let outcome = session
        .edit_context(ContextEdit {
            insert_before: Some((ItemId("item_gone".to_string()), vec![screens])),
            ..ContextEdit::default()
        })
        .await
        .expect("refused insertion");

    assert_eq!(
        outcome,
        ContextUpdate {
            rejected: screens_ids.clone(),
        }
    );
    assert_eq!(session.context_items(), screens_ids);
    nothing_sent(&mut sent).await;
}

#[tokio::test]
async fn an_insertion_before_the_first_item_starts_the_copy_and_one_before_a_missing_item_is_refused()
 {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(
            connection(),
            config(),
            vec![entry("c", MessageRole::User, "what is on my screen?")],
        )
        .await
        .expect("connect");
    for _ in 0..2 {
        next_sent(&mut sent).await;
    }

    session
        .edit_context(ContextEdit {
            insert_before: Some((ItemId(item_id("c", 0)), vec![screens_entry("screens")])),
            ..ContextEdit::default()
        })
        .await
        .expect("insert");
    let created = next_sent(&mut sent).await;
    assert_eq!(
        (
            created["previous_item_id"].clone(),
            created["item"]["id"].clone()
        ),
        (json!("root"), json!(item_id("screens", 0)))
    );
    assert_eq!(
        session.context_items(),
        vec![ItemId(item_id("screens", 0)), ItemId(item_id("c", 0))]
    );

    let outcome = session
        .edit_context(ContextEdit {
            insert_before: Some((
                ItemId("item_gone".to_string()),
                vec![screens_entry("later")],
            )),
            ..ContextEdit::default()
        })
        .await
        .expect("insert");
    assert_eq!(
        outcome,
        ContextUpdate {
            rejected: vec![ItemId(item_id("later", 0))],
        }
    );
    nothing_sent(&mut sent).await;
}

#[tokio::test]
async fn a_results_call_id_is_named_as_the_appended_item_names_it() {
    let (adapter, mut sent, _push) = server(/*acknowledge*/ true).await;
    let session = adapter
        .connect(connection(), config(), Vec::new())
        .await
        .expect("connect");
    next_sent(&mut sent).await;
    let news = result_entry("news", "call_kcD4mTHm5oWuFf9XRUs2BWzh_update_0123456789ab");

    session
        .append_context(vec![news.clone()])
        .await
        .expect("append");

    let appended = next_sent(&mut sent).await;
    let call_id = appended["item"]["call_id"]
        .as_str()
        .expect("a function call output")
        .to_string();
    assert_eq!(call_id.chars().count(), 32);
    assert_eq!(session.result_call_id(&news), Some(call_id));
    assert_eq!(
        session.result_call_id(&entry("text", MessageRole::User, "hello")),
        None
    );
}
