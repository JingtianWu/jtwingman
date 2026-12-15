//! Every tool JT calls leaves an item the chat can show: started when the call is made, before
//! any approval, and completed with how it ended.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_protocol::items::ToolCallItem;
use codex_protocol::items::ToolCallStatus;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::user_input::UserInput;
use core_test_support::responses;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::TestCodexBuilder;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::HashMap;
use wiremock::MockServer;

const CALL_ID: &str = "call-1";

/// JT's own tools, as slow thinking offers them.
fn slow_thinking() -> TestCodexBuilder {
    test_codex().with_config(|config| {
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("test config should allow FullToolSet override");
    })
}

/// The model calls `name` once; unless the tool ends the turn, it then answers.
async fn mount_call(server: &MockServer, name: &str, arguments: &str) {
    let call = sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_function_call(CALL_ID, name, arguments),
        responses::ev_completed("resp-1"),
    ]);
    let answer = sse(vec![
        responses::ev_response_created("resp-2"),
        responses::ev_assistant_message("msg-1", "done"),
        responses::ev_completed("resp-2"),
    ]);
    let ends_the_turn = name == "wait_for_user" || name == "remain_silent";
    let bodies = if ends_the_turn {
        vec![call]
    } else {
        vec![call, answer]
    };
    responses::mount_sse_sequence(server, bodies).await;
}

async fn start_turn(test: &TestCodex) -> Result<()> {
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "go".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::OnRequest),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

/// What the turn showed of its tool calls, in order: `(started, item)`.
async fn tool_items_until_turn_end(test: &TestCodex) -> Vec<(bool, ToolCallItem)> {
    let mut items = Vec::new();
    wait_for_event(&test.codex, |event| {
        match event {
            EventMsg::ItemStarted(started) => {
                if let TurnItem::ToolCall(item) = &started.item {
                    items.push((true, item.clone()));
                }
            }
            EventMsg::ItemCompleted(completed) => {
                if let TurnItem::ToolCall(item) = &completed.item {
                    items.push((false, item.clone()));
                }
            }
            _ => {}
        }
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    items
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jt_tool_call_shows_from_its_start_to_its_result() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    mount_call(&server, "wait_for_user", "{}").await;
    let mut builder = slow_thinking();
    let test = builder.build_with_auto_env(&server).await?;
    start_turn(&test).await?;

    let items = tool_items_until_turn_end(&test).await;
    assert_eq!(items.len(), 2, "{items:?}");
    let (started, first) = &items[0];
    assert!(started);
    assert_eq!(first.id, CALL_ID);
    assert_eq!(first.tool, "wait_for_user");
    assert_eq!(first.arguments, json!({}));
    assert_eq!(first.status, ToolCallStatus::InProgress);
    let (started, last) = &items[1];
    assert!(!started);
    assert_eq!(last.status, ToolCallStatus::Completed);
    assert_eq!(last.result, Some(ToolOutput::Text("{}".to_string())));
    assert_eq!(last.success, Some(true));
    assert!(last.duration.is_some());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_jt_tool_call_ends_failed_with_its_error() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let mut builder = slow_thinking();
    let test = builder.build_with_auto_env(&server).await?;
    let missing = test.cwd_path().join("missing.txt");
    mount_call(
        &server,
        "read_file",
        &json!({"file_path": missing}).to_string(),
    )
    .await;
    start_turn(&test).await?;

    let items = tool_items_until_turn_end(&test).await;
    let (started, last) = items.last().expect("the call's item");
    assert!(!started);
    assert_eq!(last.tool, "read_file");
    assert_eq!(last.status, ToolCallStatus::Failed);
    assert!(
        last.error.is_some() || last.success == Some(false),
        "{last:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_the_step_refuses_ends_failed_with_why() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let mut builder = slow_thinking();
    let test = builder.build_with_auto_env(&server).await?;
    let missing = |name: &str| json!({"file_path": test.cwd_path().join(name)}).to_string();
    // Two calls in one step: the second is refused and never runs.
    responses::mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_function_call(CALL_ID, "read_file", &missing("first.txt")),
                responses::ev_function_call("call-2", "read_file", &missing("second.txt")),
                responses::ev_completed("resp-1"),
            ]),
            sse(vec![
                responses::ev_response_created("resp-2"),
                responses::ev_assistant_message("msg-1", "done"),
                responses::ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    start_turn(&test).await?;

    let items = tool_items_until_turn_end(&test).await;
    let refused = items
        .iter()
        .filter(|(_, item)| item.id == "call-2")
        .map(|(started, item)| (*started, item.status, item.error.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        refused,
        vec![
            (true, ToolCallStatus::InProgress, None),
            (
                false,
                ToolCallStatus::Failed,
                Some(
                    "Each step makes at most one tool call, so this call was not run.".to_string()
                )
            ),
        ],
        "{items:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_to_an_unknown_tool_ends_failed_with_why() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    mount_call(&server, "no_such_tool", "{}").await;
    let mut builder = slow_thinking();
    let test = builder.build_with_auto_env(&server).await?;
    start_turn(&test).await?;

    let items = tool_items_until_turn_end(&test).await;
    assert_eq!(
        items
            .iter()
            .map(|(started, item)| (
                *started,
                item.id.as_str(),
                item.tool.as_str(),
                item.status,
                item.error.clone()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                true,
                CALL_ID,
                "no_such_tool",
                ToolCallStatus::InProgress,
                None
            ),
            (
                false,
                CALL_ID,
                "no_such_tool",
                ToolCallStatus::Failed,
                Some("unsupported call: no_such_tool".to_string())
            ),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_waiting_for_approval_already_shows_and_a_declined_one_fails() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    mount_call(&server, "wait_for_user", "{}").await;
    let mut builder = slow_thinking()
        .with_tool_rules(r#"tool_rule(name = "wait_for_user", decision = "prompt")"#);
    let test = builder.build_with_auto_env(&server).await?;
    start_turn(&test).await?;

    let mut started = None;
    let mut request = None;
    wait_for_event(&test.codex, |event| {
        match event {
            EventMsg::ItemStarted(event) => {
                if let TurnItem::ToolCall(item) = &event.item {
                    started = Some(item.clone());
                }
            }
            EventMsg::RequestUserInput(event) => request = Some(event.clone()),
            _ => {}
        }
        request.is_some()
    })
    .await;
    let request = request.expect("the approval request");
    let started = started.expect("the call shows before its approval is asked");
    assert_eq!(started.status, ToolCallStatus::InProgress);
    assert_eq!(request.call_id, started.id);

    let question = &request.questions[0];
    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id.clone(),
            response: RequestUserInputResponse {
                answers: HashMap::from([(
                    question.id.clone(),
                    RequestUserInputAnswer {
                        answers: vec!["Deny".to_string()],
                    },
                )]),
            },
        })
        .await?;
    let items = tool_items_until_turn_end(&test).await;
    let (_, last) = items.last().expect("the declined call's item");
    assert_eq!(last.id, started.id);
    assert_eq!(last.status, ToolCallStatus::Failed);
    assert_eq!(
        last.error.as_deref(),
        Some("The tool `wait_for_user` was not run: the user declined it")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_with_its_own_item_gets_no_second_one() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let mut builder = slow_thinking();
    let test = builder.build_with_auto_env(&server).await?;
    let image = test.cwd_path().join("missing.png");
    mount_call(&server, "view_image", &json!({"path": image}).to_string()).await;
    start_turn(&test).await?;

    let items = tool_items_until_turn_end(&test).await;
    assert_eq!(items, Vec::new());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voices_own_tools_leave_the_same_item() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_items"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
    ]);
    connection[2] = vec![
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_wait_1", "call_id":"wait_1", "name":"wait_for_user", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ];
    let ws = start_websocket_server(vec![connection]).await;
    let url = ws.uri().to_string();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("fast thinking");
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;

    let mut started = false;
    let mut completed = None;
    wait_for_event(&test.codex, |event| {
        match event {
            EventMsg::ItemStarted(event) => {
                if matches!(&event.item, TurnItem::ToolCall(item) if item.id == "wait_1") {
                    started = true;
                }
            }
            EventMsg::ItemCompleted(event) => {
                if let TurnItem::ToolCall(item) = &event.item
                    && item.id == "wait_1"
                {
                    completed = Some(item.clone());
                }
            }
            _ => {}
        }
        completed.is_some()
    })
    .await;
    let completed = completed.expect("the silence's item");
    assert!(started);
    assert_eq!(completed.tool, "wait_for_user");
    assert_eq!(completed.status, ToolCallStatus::Completed);
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[test_case::test_case(false; "transcription pending")]
#[test_case::test_case(true; "handed to reasoning")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn think_deeper_records_its_actual_result(transcribed: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    responses::mount_sse_once(
        &api,
        sse(vec![
            responses::ev_assistant_message("answer", "Done."),
            responses::ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut initial = vec![
        json!({"type":"session.updated", "session":{"id":"thinking_item"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_audio", "previous_item_id":null}),
    ];
    if transcribed {
        initial.push(json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_audio", "transcript":"Think about this."}));
    }
    initial.extend([
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_think", "call_id":"think_1", "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ]);
    let ws = start_websocket_server(vec![script(initial)]).await;
    let url = ws.uri().to_string();
    let mut builder = test_codex()
        .with_config(move |config| config.experimental_realtime_ws_base_url = Some(url));
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let mut completed = None;
    wait_for_event(&test.codex, |event| {
        if let EventMsg::ItemCompleted(event) = event
            && let TurnItem::ToolCall(item) = &event.item
            && item.id == "think_1"
        {
            completed = Some(item.clone());
        }
        completed.is_some()
    })
    .await;
    let completed = completed.expect("the handoff's item");
    assert_eq!(completed.success, Some(transcribed));
    assert_eq!(
        completed.status,
        if transcribed {
            ToolCallStatus::Completed
        } else {
            ToolCallStatus::Failed
        }
    );
    let acknowledgement = super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "handoff acknowledgement",
        |request| request.body_json()["item"]["call_id"] == "think_1",
    )
    .await;
    assert_eq!(
        completed.result,
        Some(ToolOutput::Text(
            acknowledgement.body_json()["item"]["output"]
                .as_str()
                .expect("the handoff's output")
                .to_string()
        ))
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
