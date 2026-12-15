//! Background reports never break voice. The realtime stand-in refuses ids over 32 characters,
//! as OpenAI does: a report waits while the user speaks, voice reconnects, and the user's
//! typed "stop" reaches the work.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_core::CodexThread;
use codex_executor::DelegationStatus;
use codex_features::Feature;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::on_request;
use core_test_support::responses::refuse_request;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use std::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// The index of JT's first message after its reply request, whose batch the server answers with
/// the reply (as in `realtime_steps`).
const REPLY_REQUEST: usize = 2;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stand_in_refuses_ids_over_32_characters() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![vec![vec![], vec![]]]).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(ws.uri()).await?;
    let long = "01a155bd-1eb6-7593-b157-e3f39cf4ac75";
    let send = |item: Value, event: &str| {
        Message::Text(
            json!({"type": "conversation.item.create", "event_id": event, "item": item})
                .to_string()
                .into(),
        )
    };
    socket
        .send(send(
            json!({"id": "jt0123456789abcdef0123456789abcd", "type": "function_call", "call_id": long, "name": "background_work", "arguments": "{}"}),
            "jt_context_0",
        ))
        .await?;
    let refusal = next_json(&mut socket).await?;
    assert_eq!(refusal["type"], "error");
    assert_eq!(refusal["error"]["code"], "string_above_max_length");
    assert_eq!(refusal["error"]["param"], "item.call_id");
    assert_eq!(refusal["error"]["event_id"], "jt_context_0");

    // An item within the limit is acknowledged.
    socket
        .send(send(
            json!({"id": "jt0123456789abcdef0123456789abce", "type": "function_call", "call_id": "call_kcD4mTHm5oWuFf9XRUs2BWzh", "name": "delegate", "arguments": "{}"}),
            "jt_context_1",
        ))
        .await?;
    let ack = next_json(&mut socket).await?;
    assert_eq!(ack["type"], "conversation.item.added");
    assert_eq!(ack["item"]["id"], "jt0123456789abcdef0123456789abce");
    drop(socket);
    ws.shutdown().await;
    Ok(())
}

async fn next_json(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<Value> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("the stand-in closed"))??;
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text)?);
        }
    }
}

/// Codex's news arrives while the user is speaking, voice reconnects, and the user's "stop it"
/// still stops the work. No voice session ends in an error along the way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_while_the_user_speaks_survives_a_reconnect_and_the_stop_reaches_the_work()
-> Result<()> {
    replay_report("Run rm hello.txt", DelegationStatus::Waiting).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_report_while_the_user_speaks_survives_a_reconnect_and_stop() -> Result<()> {
    replay_report("Wait for signal", DelegationStatus::Idle).await
}

async fn replay_report(instruction: &str, report_status: DelegationStatus) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let delegate = json!({ "instruction": instruction }).to_string();
    mount_sse_sequence(
        &api,
        vec![sse(vec![
            ev_response_created("reasoning-1"),
            ev_function_call("call_kcD4mTHm5oWuFf9XRUs2BWzh", "delegate", &delegate),
            ev_completed("reasoning-1"),
        ])],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_first"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":format!("Have Codex do this: {instruction}.")}),
    ]);
    // Fast thinking hands the request over, and the user goes on speaking.
    connection[REPLY_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_deeper", "call_id":"deeper", "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
        json!({"type":"input_audio_buffer.speech_started", "item_id":"user_2", "audio_start_ms":0}),
    ];
    let mut reconnected = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_reconnected"}}),
    ]);
    // The news is told once voice is back; the user's typed words are handed over. Their
    // positions follow the replay.
    reconnected[1] = on_request(
        json!({"type": "response.create", "response": {"tool_choice": "none"}}),
        vec![
            json!({"type":"response.created", "response":{"id":"report"}}),
            json!({"type":"response.output_audio_transcript.delta", "response_id":"report", "item_id":"told", "delta":"There is news from Codex."}),
            json!({"type":"response.done", "response":{"id":"report", "status":"completed"}}),
        ],
    );
    reconnected[2] = on_request(
        json!({"type": "response.create", "response": {"tool_choice": "auto"}}),
        vec![
            json!({"type":"response.created", "response":{"id":"r2"}}),
            json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_stop", "call_id":"deeper_stop", "name":"think_deeper", "arguments":"{}"}}),
            json!({"type":"response.done", "response":{"id":"r2"}}),
        ],
    );
    let ws = start_websocket_server(vec![connection, reconnected]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let mut voice_errors = Vec::new();
    start_voice(&test.codex, &mut voice_errors).await?;

    // The work finishes or waits for the user while the user is still speaking.
    let manager = codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()));
    if report_status == DelegationStatus::Idle {
        until(&test.codex, &mut voice_errors, "the work to start", |_| {
            manager.list().ok()?.into_iter().find(|record| {
                record.instruction == instruction
                    && record.last_message.as_deref() == Some("Working on: Wait for signal")
            })
        })
        .await;
        std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    }
    let reported = until(&test.codex, &mut voice_errors, "the work's report", |_| {
        manager
            .list()
            .ok()?
            .into_iter()
            .find(|record| record.instruction == instruction && record.status == report_status)
    })
    .await;
    let news = wait_for_matching_websocket_request(&ws, "the news reaches voice", |request| {
        request.body_json()["item"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("Background work's news"))
    })
    .await;
    if report_status == DelegationStatus::Idle {
        assert!(
            news.body_json()["item"]["output"]
                .as_str()
                .is_some_and(|text| text.contains("Codex finished \"Wait for signal\""))
        );
    }
    until(&test.codex, &mut voice_errors, "a moment", {
        let since = Instant::now();
        move |_| (since.elapsed() > Duration::from_millis(500)).then_some(())
    })
    .await;
    // The news waits: nothing speaks over the user.
    assert!(
        !ws.connections()[0].iter().any(|request| {
            request.body_json()["type"] == "response.create"
                && request.body_json()["response"]["tool_choice"] == "none"
        }),
        "a report started while the user spoke"
    );

    // The user's "stop it" makes slow thinking stop the work; stopping work ends its turn.
    let stop = json!({"action": "stop", "delegation_id": reported.id}).to_string();
    mount_sse_sequence(
        &api,
        vec![sse(vec![
            ev_response_created("reasoning-2"),
            ev_function_call("call_stop", "manage_delegation", &stop),
            ev_completed("reasoning-2"),
        ])],
    )
    .await;
    // Voice reconnects, as the HUD does after a drop, and the user types.
    start_voice(&test.codex, &mut voice_errors).await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Actually, stop it.".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let stopped =
        until(&test.codex, &mut voice_errors, "the stop", |_| {
            manager.list().ok()?.into_iter().find(|record| {
                record.id == reported.id && record.status == DelegationStatus::Stopped
            })
        })
        .await;
    assert!(stopped.pending.is_empty(), "{stopped:?}");

    // Every call id voice received fits the limit, and the replay carried the news.
    for request in ws.connections().into_iter().flatten() {
        let body = request.body_json();
        if let Some(call_id) = body["item"]["call_id"].as_str() {
            assert!(call_id.len() <= 32, "{body}");
        }
    }
    // The news answers the delegate call that started the work: a further `delegate` call,
    // made up of no tool of its own, and its result under the same id.
    let items = ws
        .connections()
        .into_iter()
        .flatten()
        .map(|request| request.body_json()["item"].clone())
        .collect::<Vec<_>>();
    let news_call = items
        .iter()
        .find(|item| {
            item["output"]
                .as_str()
                .is_some_and(|text| text.contains("Background work's news"))
        })
        .and_then(|news| news["call_id"].as_str())
        .expect("the news's call id");
    let call = items
        .iter()
        .find(|item| item["type"] == "function_call" && item["call_id"] == news_call)
        .expect("the news's call");
    assert_eq!(
        (call["name"].clone(), call["arguments"].clone()),
        (json!("delegate"), json!(delegate))
    );
    assert!(!items.iter().any(|item| item["name"] == "background_work"));
    assert!(ws.connections()[1].iter().any(|request| {
        request.body_json()["item"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("Background work's news"))
    }));
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// An item the provider refuses fails alone: voice goes on, and neither that connection nor
/// the next sends it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_item_fails_alone_and_no_connection_sends_it_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let refused = "[USER] Please refuse this.";
    let kept = "[USER] Keep these words.";
    let text = |text: &str| json!({"type": "conversation.item.create", "item": {"content": [{"type": "input_text", "text": text}]}});
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_first"}}),
    ]);
    connection[1] = refuse_request(text(refused));
    let reconnected = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_reconnected"}}),
    ]);
    let ws = start_websocket_server(vec![connection, reconnected]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let mut voice_errors = Vec::new();
    start_voice(&test.codex, &mut voice_errors).await?;
    for words in ["Please refuse this.", "Keep these words."] {
        test.codex
            .submit(Op::RealtimeConversationText(ConversationTextParams {
                text: words.to_string(),
                role: ConversationTextRole::User,
                request_response: false,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            }))
            .await?;
    }
    let sent = |connection: usize, words: &str| {
        ws.connections()
            .get(connection)
            .into_iter()
            .flatten()
            .filter(|request| request.body_json()["item"]["content"][0]["text"] == words)
            .count()
    };
    until(&test.codex, &mut voice_errors, "the later words", |_| {
        (sent(0, kept) == 1).then_some(())
    })
    .await;
    until(&test.codex, &mut voice_errors, "a moment", {
        let since = Instant::now();
        move |_| (since.elapsed() > Duration::from_millis(500)).then_some(())
    })
    .await;
    assert_eq!(sent(0, refused), 1);

    start_voice(&test.codex, &mut voice_errors).await?;
    until(&test.codex, &mut voice_errors, "the replay", |_| {
        (sent(1, kept) == 1).then_some(())
    })
    .await;
    assert_eq!(sent(1, refused), 0, "a refused item was sent again");
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// News the provider refuses is kept: no report is asked for, and the reply to the user's next
/// words tells it, as new results.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_news_is_kept_and_told_with_the_users_next_words() -> Result<()> {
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
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_refused_news"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"Have Codex wait for my signal."}),
    ]);
    connection[REPLY_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_deeper", "call_id":"deeper", "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ];
    // Refuse the news result, leaving the original delegate call and its receipt intact.
    connection[REPLY_REQUEST + 1] = refuse_request(json!({
        "type": "conversation.item.create",
        "item": {"type": "function_call_output",
            "output": "Background work's news, as data: Codex finished \"Wait for signal\". Its last words: Working on: Wait for signal"},
    }));
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let mut voice_errors = Vec::new();
    start_voice(&test.codex, &mut voice_errors).await?;
    let manager = codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()));
    until(&test.codex, &mut voice_errors, "the work to start", |_| {
        manager
            .list()
            .ok()?
            .into_iter()
            .find(|record| record.last_message.as_deref() == Some("Working on: Wait for signal"))
    })
    .await;
    std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    let news_calls = |ws: &core_test_support::responses::WebSocketTestServer| {
        ws.connections()[0]
            .iter()
            .filter(|request| {
                let item = &request.body_json()["item"];
                item["type"] == "function_call"
                    && item["name"] == "delegate"
                    && item["call_id"] != "call_kcD4mTHm5oWuFf9XRUs2BWzh"
            })
            .count()
    };
    until(&test.codex, &mut voice_errors, "the refused news", |_| {
        (news_calls(&ws) == 1).then_some(())
    })
    .await;
    until(&test.codex, &mut voice_errors, "a moment", {
        let since = Instant::now();
        move |_| (since.elapsed() > Duration::from_millis(500)).then_some(())
    })
    .await;
    let told = |ws: &core_test_support::responses::WebSocketTestServer| {
        ws.connections()[0]
            .iter()
            .filter(|request| {
                request.body_json()["item"]["output"]
                    .as_str()
                    .is_some_and(|text| text.contains("Codex finished \"Wait for signal\""))
            })
            .count()
    };
    let reports = |ws: &core_test_support::responses::WebSocketTestServer| {
        ws.connections()[0]
            .iter()
            .filter(|request| {
                request.body_json()["type"] == "response.create"
                    && request.body_json()["response"]["tool_choice"] == "none"
            })
            .count()
    };
    // No report tells news voice does not have.
    assert_eq!(reports(&ws), 0);

    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Anything new?".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let reply = wait_for_matching_websocket_request(&ws, "the reply to the user", |request| {
        request.body_json()["type"] == "response.create"
            && request.body_json()["response"]["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("Background Work's News"))
    })
    .await;
    assert_eq!(reply.body_json()["response"]["tool_choice"], "auto");
    // The news went again, as new results, after the user's words and before that reply.
    assert_eq!((news_calls(&ws), told(&ws)), (2, 2));
    let position = |found: &dyn Fn(&Value) -> bool| {
        ws.connections()[0]
            .iter()
            .rposition(|request| found(&request.body_json()))
            .expect("sent")
    };
    let words = position(&|body| body["item"]["content"][0]["text"] == "[USER] Anything new?");
    let again = position(&|body| {
        body["item"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("Codex finished"))
    });
    let asked = position(&|body| {
        body["response"]["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("Background Work's News"))
    });
    assert!(words < again && again < asked, "{words} {again} {asked}");
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Starts voice and waits until it is up, noting any voice error on the way.
pub(super) async fn start_voice(thread: &CodexThread, errors: &mut Vec<String>) -> Result<()> {
    thread
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
            realtime_session_id: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: Some(Some("You are JT.".to_string())),
        }))
        .await?;
    until(thread, errors, "voice to start", |event| {
        matches!(event, Some(EventMsg::RealtimeConversationStarted(_))).then_some(())
    })
    .await;
    Ok(())
}

/// Reads the thread's events until `done` gives a value, given each event or, between events,
/// none; notes voice errors and sessions that end in one.
pub(super) async fn until<T>(
    thread: &CodexThread,
    errors: &mut Vec<String>,
    what: &str,
    mut done: impl FnMut(Option<&EventMsg>) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut event = None;
    loop {
        if let Some(value) = done(event.as_ref()) {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        event = match tokio::time::timeout(Duration::from_millis(20), thread.next_event()).await {
            Ok(Ok(next)) => Some(next.msg),
            _ => None,
        };
        match &event {
            Some(EventMsg::RealtimeConversationRealtime(realtime)) => {
                if let RealtimeEvent::Error(error) = &realtime.payload {
                    errors.push(error.clone());
                }
            }
            Some(EventMsg::RealtimeConversationClosed(closed))
                if closed.reason.as_deref() == Some("error") =>
            {
                errors.push("a voice session ended in an error".to_string());
            }
            _ => {}
        }
    }
}
