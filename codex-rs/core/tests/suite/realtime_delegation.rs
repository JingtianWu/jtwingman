//! Voice hands harder requests to reasoning.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_core::CodexThread;
use codex_core::StartThreadOptions;
use codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolResponse;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::TurnAbortReason;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::sse_failed;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::streaming_sse::StreamingSseChunk;
use core_test_support::streaming_sse::start_streaming_sse_server;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;

/// What reasoning reads of a run of voice's conversation: what is handed over now, then what was
/// said.
fn delegation(input: &str, transcript: &str) -> String {
    format!(
        "<realtime_delegation>\n  <input>{input}</input>\n  <transcript_delta>{transcript}</transcript_delta>\n</realtime_delegation>"
    )
}

/// Reasoning's turn ending with its answer; voice's tool calls end turns of their own.
fn reasoning_answered(event: &EventMsg) -> bool {
    matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some())
}

/// Voice's reply to the user's input: a call of the hand-over tool.
fn hand_over(call_id: &str) -> Vec<Value> {
    vec![
        json!({"type":"response.created", "response":{"id":format!("r_{call_id}")}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":format!("item_{call_id}"), "call_id":call_id, "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":format!("r_{call_id}")}}),
    ]
}

async fn say_to_voice(thread: &CodexThread, text: &str) -> Result<()> {
    thread
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: text.to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_hands_a_request_to_reasoning_which_reads_the_conversation() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = mount_sse_once(
        &api,
        sse(vec![
            ev_response_created("reasoning"),
            ev_assistant_message("answer", "Forty-two."),
            ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    connection[1].insert(
        1,
        json!({"type":"response.output_audio_transcript.done", "response_id":"r_hand_over_1", "item_id":"preamble", "transcript":"Let me check."}),
    );
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "What is the answer to everything?").await?;
    // The hand-over starts a proper turn and reasoning runs in it: one turn, started once.
    let started = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnStarted(started) => Some(started.turn_id.clone()),
        _ => None,
    })
    .await;
    let completed = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnStarted(started) => panic!("a second turn started: {started:?}"),
        EventMsg::TurnComplete(done) => Some(done.clone()),
        _ => None,
    })
    .await;
    assert_eq!(completed.turn_id, started);
    assert_eq!(completed.last_agent_message.as_deref(), Some("Forty-two."));

    // Reasoning read what was said as a labelled transcript, not voice's hand-over call.
    let request = reasoning.single_request();
    assert!(request.message_input_texts("user").contains(&delegation(
        "What is the answer to everything?",
        "user: What is the answer to everything?\nJT: Let me check.",
    )));
    assert_eq!(
        (
            request.function_call_output_text("hand_over_1"),
            request.body_json()["input"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| item["type"] == "function_call"),
        ),
        (None, false)
    );
    // Nothing was interrupted, so there are no earlier requests to consider.
    assert!(
        !request
            .message_input_texts("developer")
            .iter()
            .any(|text| text.contains("<pending_reasoning_requests>"))
    );
    // Voice got the acknowledgement and was not asked to reply to a first hand-over.
    wait_for_matching_websocket_request(&ws, "hand-over acknowledgement", |request| {
        request.body_json()["item"]["call_id"] == "hand_over_1"
    })
    .await;
    // Spoken word for word, as a reply that reads neither the conversation nor any tool.
    let speak = wait_for_matching_websocket_request(&ws, "reasoning's exact speech", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let body = speak.body_json();
    let response = &body["response"];
    assert_eq!(
        response["instructions"],
        "Say exactly the following:\nForty-two."
    );
    assert_eq!(response["input"], json!([]));
    assert_eq!(response["tool_choice"], "none");
    // Marked as reasoning's answer, so voice's transcript of it is not recorded again.
    assert!(
        speak.body_json()["response"]["metadata"]["request_id"]
            .as_str()
            .is_some_and(|id| id.ends_with("-answer:answer"))
    );
    assert_eq!(
        ws.single_connection()
            .iter()
            .filter(|request| request.body_json()["type"] == "response.create")
            .count(),
        1,
        "the hand-over must not request an additional voice reasoning pass"
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

fn message_input_texts(body: &Value, role: &str) -> Vec<String> {
    body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "message" && item["role"] == role)
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|span| span["text"].as_str().map(str::to_owned))
        .collect()
}

fn function_call_ids(body: &Value) -> Vec<String> {
    body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "function_call")
        .filter_map(|item| item["call_id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hand_over_before_reasoning_accepts_anything_restarts_it_with_both_requests() -> Result<()>
{
    skip_if_no_network!(Ok(()));
    // The first reasoning request streams nothing it could accept until the test lets it.
    let (_hold_first, held) = oneshot::channel();
    let (api, _completions) = start_streaming_sse_server(vec![
        vec![
            StreamingSseChunk {
                gate: None,
                body: sse(vec![ev_response_created("first")]),
            },
            StreamingSseChunk {
                gate: Some(held),
                body: sse(vec![
                    ev_assistant_message("stale", "An answer to the first request alone."),
                    ev_completed("first"),
                ]),
            },
        ],
        vec![StreamingSseChunk {
            gate: None,
            body: sse(vec![
                ev_response_created("second"),
                ev_assistant_message("answer", "Both answers."),
                ev_completed("second"),
            ]),
        }],
    ])
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    // Client messages: session update, first text, session update and acknowledgement, second text.
    connection[1] = hand_over("hand_over_1");
    connection[4] = hand_over("hand_over_2");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_model("gpt-5.6-terra").with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
        }
    });
    let test = builder.build_with_streaming_server(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Book the train.").await?;
    api.wait_for_request_count(1).await;
    say_to_voice(&test.codex, "And a hotel near the station.").await?;

    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnAborted(aborted) if aborted.reason == TurnAbortReason::Replaced)
    })
    .await;
    wait_for_event(&test.codex, reasoning_answered).await;
    let requests = api.requests().await;
    assert_eq!(requests.len(), 2);
    let restarted: Value = serde_json::from_slice(&requests[1])?;
    let user_texts = message_input_texts(&restarted, "user");
    for text in ["Book the train.", "And a hotel near the station."] {
        assert!(
            user_texts
                .iter()
                .any(|seen| seen.contains(&format!("user: {text}"))),
            "{user_texts:?}"
        );
    }
    // Voice's hand-over calls are its own: reasoning does not see them.
    assert_eq!(function_call_ids(&restarted), Vec::<String>::new());
    // The replaced reasoning's request is given as interrupted, with the new one.
    let interrupted = message_input_texts(&restarted, "developer")
        .into_iter()
        .find(|text| text.contains("<pending_reasoning_requests>"))
        .expect("interrupted requests");
    assert!(
        interrupted.contains("- “Book the train.”")
            && interrupted.contains("- “And a hotel near the station.”"),
        "{interrupted}"
    );
    // The cancelled request's answer was never recorded.
    assert!(
        !message_input_texts(&restarted, "assistant")
            .iter()
            .any(|text| text.contains("first request alone"))
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    api.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hand_over_after_reasoning_accepted_a_tool_call_joins_the_running_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = mount_sse_sequence(
        &api,
        vec![
            sse(vec![
                ev_response_created("first"),
                ev_function_call("book_1", "book", &json!({"what":"train"}).to_string()),
                ev_completed("first"),
            ]),
            sse(vec![
                ev_response_created("second"),
                ev_assistant_message("answer", "Train and hotel booked."),
                ev_completed("second"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    // Client messages: session update, first text, session update and acknowledgement, second text.
    connection[1] = hand_over("hand_over_1");
    connection[5] = hand_over("hand_over_2");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
        }
    });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "book".to_string(),
                description: "Book something.".to_string(),
                input_schema: json!({"type":"object", "properties":{"what":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Book the train.").await?;
    // Reasoning's tool call is accepted and waits for its result.
    let booking = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    say_to_voice(&test.codex, "And a hotel near the station.").await?;
    // Joining asks voice to reply to its acknowledgement, unlike the hand-over that started.
    wait_for_matching_websocket_request(&ws, "reply to the joined hand-over", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: booking.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "Train booked.".to_string(),
                }],
                success: true,
            },
        })
        .await?;

    wait_for_event(&test.codex, reasoning_answered).await;
    // One turn: its request after the tool call sees the new request, and nothing follows.
    let requests = reasoning.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("user: And a hotel near the station."))
    );
    assert_eq!(
        function_call_ids(&requests[1].body_json()),
        // Reasoning's own call; voice's hand-overs are not shown to it.
        vec!["book_1".to_string()]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unresolved_reasoning_survives_restart_and_settles_after_a_decision() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let blocked = wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/responses"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_raw(sse(vec![ev_completed("held")]), "text/event-stream")
                .set_delay(std::time::Duration::from_secs(60)),
        )
        .mount_as_scoped(&api)
        .await;
    let mut first = script(vec![
        json!({"type":"session.updated", "session":{"id":"first"}}),
    ]);
    first[1] = hand_over("before_restart");
    let mut resumed_events = vec![json!({"type":"session.updated", "session":{"id":"resumed"}})];
    resumed_events.extend(hand_over("after_restart"));
    let ws = start_websocket_server(vec![
        first,
        script(resumed_events),
        script(vec![
            json!({"type":"session.updated", "session":{"id":"settled"}}),
        ]),
    ])
    .await;
    let url = ws.uri().to_string();
    let mut builder = test_codex()
        .with_config(move |config| config.experimental_realtime_ws_base_url = Some(url));
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Find a train to Boston.").await?;
    // Reasoning runs in the turn the hand-over started; wait until it asks the model.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while api
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .all(|request| request.url.path() != "/v1/responses")
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;
    close(&test.codex).await?;
    test.codex.shutdown_and_wait().await?;
    drop(blocked);
    let reasoning = mount_sse_once(
        &api,
        sse(vec![
            ev_assistant_message("answer", "The train leaves at noon."),
            ev_completed("resumed"),
        ]),
    )
    .await;
    let url = ws.uri().to_string();
    let mut resumed_builder = test_codex()
        .with_config(move |config| config.experimental_realtime_ws_base_url = Some(url));
    let resumed = resumed_builder
        .resume(
            &api,
            test.home.clone(),
            test.session_configured.rollout_path.clone().unwrap(),
        )
        .await?;
    start(&resumed.codex).await?;
    wait_for_event(&resumed.codex, reasoning_answered).await;
    let pending = reasoning
        .single_request()
        .message_input_texts("developer")
        .into_iter()
        .find(|text| text.contains("<pending_reasoning_requests>"));
    assert!(
        pending
            .as_deref()
            .is_some_and(|text| text.contains("- “Find a train to Boston.”")),
        "{pending:?}"
    );
    assert!(
        ws.connections()[1][0].body_json()["session"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Find a train to Boston.")
    );
    close(&resumed.codex).await?;
    let url = ws.uri().to_string();
    let mut settled_builder = test_codex()
        .with_config(move |config| config.experimental_realtime_ws_base_url = Some(url));
    let settled = settled_builder.restart(&api, &resumed).await?;
    start(&settled.codex).await?;
    assert!(
        !ws.connections()[2][0].body_json()["session"]["instructions"]
            .as_str()
            .unwrap()
            .contains("<pending_reasoning_requests>")
    );
    close(&settled.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[test_case::test_case(None; "failure")]
#[test_case::test_case(Some(Op::Interrupt); "interruption")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_receives_interrupted_requests_when_reasoning_stops_without_a_decision(
    interrupt: Option<Op>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (release, held) = oneshot::channel();
    let (api, _completions) = start_streaming_sse_server(vec![vec![
        StreamingSseChunk {
            gate: None,
            body: sse(vec![ev_response_created("reasoning")]),
        },
        StreamingSseChunk {
            gate: Some(held),
            body: sse_failed("reasoning", "insufficient_quota", "quota exhausted"),
        },
    ]])
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_model("gpt-5.6-terra").with_config({
        let url = ws.uri().to_string();
        move |config| config.experimental_realtime_ws_base_url = Some(url)
    });
    let test = builder.build_with_streaming_server(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Find a train to Boston.").await?;
    api.wait_for_request_count(1).await;
    wait_for_matching_websocket_request(&ws, "hand-over acknowledgement", |request| {
        request.body_json()["item"]["call_id"] == "hand_over_1"
    })
    .await;
    assert!(ws.single_connection().iter().all(|request| {
        !request.body_json()["session"]["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("<pending_reasoning_requests>"))
    }));

    if let Some(interrupt) = interrupt {
        test.codex.submit(interrupt).await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnAborted(_))
        })
        .await;
    } else {
        release.send(()).expect("release reasoning failure");
        wait_for_event(
            &test.codex,
            |event| matches!(event, EventMsg::TurnComplete(event) if event.error.is_some()),
        )
        .await;
    }
    wait_for_matching_websocket_request(&ws, "interrupted reasoning context", |request| {
        request.body_json()["session"]["instructions"]
            .as_str()
            .is_some_and(|text| {
                text.contains("<pending_reasoning_requests>")
                    && text.contains("- “Find a train to Boston.”")
            })
    })
    .await;
    close(&test.codex).await?;
    ws.shutdown().await;
    api.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hand_over_waits_for_slow_transcription_instead_of_reasoning_about_missing_input()
-> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = mount_sse_once(
        &api,
        sse(vec![
            ev_assistant_message("answer", "The spoken request was received."),
            ev_completed("spoken"),
        ]),
    )
    .await;
    let mut initial = vec![
        json!({"type":"session.updated", "session":{"id":"speech"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_audio", "previous_item_id":null}),
    ];
    initial.extend(hand_over("too_early"));
    let mut connection = script(initial);
    let mut transcribed = vec![
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_audio", "content_index":0, "transcript":"Find a train to Boston."}),
    ];
    transcribed.extend(hand_over("after_transcription"));
    // The unsuccessful hand-over returns its result, then voice retries with the transcript.
    connection[3] = transcribed;
    let ws = start_websocket_server(vec![connection]).await;
    let url = ws.uri().to_string();
    let mut builder = test_codex()
        .with_config(move |config| config.experimental_realtime_ws_base_url = Some(url));
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let early = wait_for_matching_websocket_request(&ws, "pending transcription", |request| {
        request.body_json()["item"]["call_id"] == "too_early"
    })
    .await;
    assert!(
        early.body_json()["item"]["output"]
            .as_str()
            .unwrap()
            .contains("still being transcribed")
    );
    wait_for_event(&test.codex, reasoning_answered).await;
    assert!(
        reasoning
            .single_request()
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("user: Find a train to Boston."))
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_tells_the_user_when_reasoning_waits_for_their_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let command = json!({"cmd": "touch approval_notice.txt", "yield_time_ms": 1_000}).to_string();
    mount_sse_once(
        &api,
        sse(vec![
            ev_response_created("reasoning"),
            ev_function_call("touch_1", "exec_command", &command),
            ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_model("gpt-5.6-terra").with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.permissions.approval_policy = codex_config::Constrained::allow_any(
                codex_protocol::protocol::AskForApproval::UnlessTrusted,
            );
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Create the notice file.").await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ExecApprovalRequest(_))
    })
    .await;

    // Voice says the notice word for word; the request itself stays in the app.
    let notice = wait_for_matching_websocket_request(&ws, "approval notice", |request| {
        request.body_json()["response"]["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("I need your approval to continue."))
    })
    .await;
    assert!(
        !notice.body_json()["response"]["instructions"]
            .as_str()
            .unwrap()
            .contains("touch")
    );
    test.codex.submit(Op::Interrupt).await?;
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// A Chat Completions message's text, whether its content is a string or parts.
fn chat_message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Both reasoning paths read voice's part alike: a contract adapter gets the same transcript
/// fragment as the Responses client, and no voice tool call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contract_adapter_reads_the_same_transcript() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let chat = wiremock::MockServer::start().await;
    let stream: String = [
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Forty-two." } }] }).to_string(),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        "[DONE]".to_string(),
    ]
    .into_iter()
    .map(|data| format!("data: {data}\n\n"))
    .collect();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream),
        )
        .mount(&chat)
        .await;
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let base_url = chat.uri();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            let mut provider = codex_model_provider_info::built_in_model_providers(None)
                .remove("deepseek")
                .expect("deepseek");
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "deepseek".to_string();
            config.model_provider = provider;
            config.model = Some("deepseek-v4-flash".to_string());
            config.model_catalog = None;
            codex_login::profiles::ProfileStore::new(&config.codex_home)
                .upsert(
                    "deepseek:default",
                    codex_login::profiles::ProfileCredential::ApiKey {
                        provider: "deepseek".to_string(),
                        key: "local-test-key".to_string(),
                        email: None,
                        display_name: None,
                        metadata: Default::default(),
                    },
                )
                .expect("credential");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "What is the answer to everything?").await?;
    wait_for_event(&test.codex, reasoning_answered).await;

    let requests = chat.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&requests[0].body)?;
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let user_texts: Vec<String> = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .map(chat_message_text)
        .collect();
    // Chat Completions joins consecutive user messages; the fragment is one of them.
    let fragment = delegation(
        "What is the answer to everything?",
        "user: What is the answer to everything?",
    );
    assert!(
        user_texts.iter().any(|text| text.contains(&fragment)),
        "{user_texts:?}"
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["role"] == "tool" || message.get("tool_calls").is_some())
            .count(),
        0
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Prompt and native-goal ends reach voice, including after the conversation is resumed.
#[test_case::test_case("execute"; "prompt") ]
#[test_case::test_case("goal"; "native_goal")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_hears_when_codex_work_finishes(strategy: &str) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let instructions = ["Fix the build", "Fix the tests"];
    let mut responses = Vec::new();
    for instruction in instructions {
        let delegate = json!({ "instruction": instruction, "strategy": strategy }).to_string();
        responses.extend([
            sse(vec![
                ev_response_created("reasoning-1"),
                ev_function_call("delegated", "delegate", &delegate),
                ev_completed("reasoning-1"),
            ]),
            sse(vec![
                ev_response_created("reasoning-2"),
                ev_assistant_message("answer", "Codex is on it."),
                ev_completed("reasoning-2"),
            ]),
        ]);
    }
    mount_sse_sequence(&api, responses).await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection.clone(), connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
        }
    });
    let mut test = builder.build_with_auto_env(&api).await?;
    for (index, instruction) in instructions.into_iter().enumerate() {
        if index > 0 {
            builder = builder.with_config({
                let url = ws.uri().to_string();
                let adapters = adapters.path().to_path_buf();
                move |config| {
                    config.experimental_realtime_ws_base_url = Some(url);
                    config.executor_adapters_dir = Some(adapters);
                }
            });
            test = builder.restart(&api, &test).await?;
        }
        start(&test.codex).await?;
        say_to_voice(&test.codex, instruction).await?;
        let expected = format!("Codex finished \"{instruction}\"");
        let note =
            wait_for_matching_websocket_request(&ws, "Codex's end, told to voice", |request| {
                let body = request.body_json();
                body["item"]["type"] == "function_call_output"
                    && body["item"]["output"]
                        .as_str()
                        .is_some_and(|text| text.contains(&expected))
            })
            .await;
        assert!(
            note.body_json()
                .to_string()
                .contains(&format!("Working on: {instruction}")),
            "{}",
            note.body_json()
        );
        wait_for_event(&test.codex, reasoning_answered).await;
        close(&test.codex).await?;
    }
    ws.shutdown().await;
    Ok(())
}

/// Reopening voice reconnects to already-running work without another delegation or status call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumed_voice_hears_existing_codex_work_finish() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let delegate = json!({ "instruction": "Wait for signal" }).to_string();
    mount_sse_sequence(
        &api,
        vec![
            sse(vec![
                ev_response_created("reasoning-1"),
                ev_function_call("delegated", "delegate", &delegate),
                ev_completed("reasoning-1"),
            ]),
            sse(vec![
                ev_response_created("reasoning-2"),
                ev_assistant_message("answer", "Codex is on it."),
                ev_completed("reasoning-2"),
            ]),
        ],
    )
    .await;
    let resumed_connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    let mut connection = resumed_connection.clone();
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection, resumed_connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Start the work.").await?;
    wait_for_event(&test.codex, reasoning_answered).await;
    close(&test.codex).await?;
    builder = builder.with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
        }
    });
    let resumed = builder.restart(&api, &test).await?;
    start(&resumed.codex).await?;
    std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    wait_for_matching_websocket_request(&ws, "existing work's end after resume", |request| {
        let body = request.body_json();
        body["item"]["type"] == "function_call_output"
            && body["item"]["output"]
                .as_str()
                .is_some_and(|text| text.contains("Codex finished \"Wait for signal\""))
    })
    .await;
    close(&resumed.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Slow thinking's progress notes are not spoken: text that comes with a tool call stays in the
/// app, and voice speaks only the answer that ends the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_thinkings_final_answer_is_spoken() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = mount_sse_sequence(
        &api,
        vec![
            sse(vec![
                ev_response_created("step-1"),
                ev_assistant_message("note", "Let me look at your work."),
                ev_function_call("check", "manage_delegation", r#"{"action":"status"}"#),
                ev_completed("step-1"),
            ]),
            sse(vec![
                ev_response_created("step-2"),
                ev_assistant_message("answer", "Nothing is running."),
                ev_completed("step-2"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "How is my work going?").await?;
    wait_for_event(&test.codex, reasoning_answered).await;
    let speak = wait_for_matching_websocket_request(&ws, "thinking's answer", |request| {
        request.body_json()["response"]["instructions"]
            .as_str()
            .is_some_and(|text| text.starts_with("Say exactly the following:"))
    })
    .await;
    assert_eq!(
        speak.body_json()["response"]["instructions"],
        "Say exactly the following:\nNothing is running."
    );
    assert_eq!(reasoning.requests().len(), 2);
    let spoken_notes = ws
        .connections()
        .iter()
        .flat_map(|connection| connection.iter())
        .filter(|request| {
            request.body_json()["response"]["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("Let me look at your work."))
        })
        .count();
    assert_eq!(spoken_notes, 0);
    close(&test.codex).await
}

/// Thinking's long answer is spoken whole: OpenAI's voice takes the words with no limit, so
/// nothing is cut and no truncation note is read out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_answer_is_spoken_whole() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let long_answer = (1..=150)
        .map(|sentence| format!("Point {sentence} of the summary says what changed."))
        .collect::<Vec<_>>()
        .join(" ");
    mount_sse_once(
        &api,
        sse(vec![
            ev_response_created("reasoning"),
            ev_assistant_message("answer", &long_answer),
            ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Summarize the article.").await?;
    wait_for_event(&test.codex, reasoning_answered).await;
    let speak = wait_for_matching_websocket_request(&ws, "thinking's long answer", |request| {
        request.body_json()["response"]["instructions"]
            .as_str()
            .is_some_and(|text| text.starts_with("Say exactly the following:"))
    })
    .await;

    assert_eq!(
        speak.body_json()["response"]["instructions"],
        format!("Say exactly the following:\n{long_answer}")
    );
    close(&test.codex).await
}

/// A report whose call is refused twice ends the turn; the words the model wrote with that last
/// call are still spoken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_refused_twice_still_speaks_its_words() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let bad = r#"{"action":"status","when":"now"}"#;
    let reasoning = mount_sse_sequence(
        &api,
        vec![
            // Invalid arguments get one correction, then a report.
            sse(vec![
                ev_response_created("step-1"),
                ev_function_call("check-1", "manage_delegation", bad),
                ev_completed("step-1"),
            ]),
            sse(vec![
                ev_response_created("step-2"),
                ev_function_call("check-2", "manage_delegation", bad),
                ev_completed("step-2"),
            ]),
            // The report calls a tool anyway: refused, and the report is asked for once more.
            sse(vec![
                ev_response_created("step-3"),
                ev_assistant_message("first-report", "Let me try once more."),
                ev_function_call("check-3", "manage_delegation", r#"{"action":"status"}"#),
                ev_completed("step-3"),
            ]),
            // Refused again: the turn ends with these words.
            sse(vec![
                ev_response_created("step-4"),
                ev_assistant_message("last-report", "I could not check on your work."),
                ev_function_call("check-4", "manage_delegation", r#"{"action":"status"}"#),
                ev_completed("step-4"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "How is my work going?").await?;
    let speak = wait_for_matching_websocket_request(&ws, "the last report's words", |request| {
        request.body_json()["response"]["instructions"]
            .as_str()
            .is_some_and(|text| text.starts_with("Say exactly the following:"))
    })
    .await;

    assert_eq!(
        speak.body_json()["response"]["instructions"],
        "Say exactly the following:\nI could not check on your work."
    );
    assert_eq!(reasoning.requests().len(), 4);
    let spoken_first_report = ws
        .connections()
        .iter()
        .flat_map(|connection| connection.iter())
        .filter(|request| {
            request.body_json()["response"]["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("Let me try once more."))
        })
        .count();
    assert_eq!(spoken_first_report, 0);
    close(&test.codex).await
}
