use core_test_support::test_codex::local_selections;
use std::sync::Arc;

use codex_core::CodexThread;
use codex_core::StartIfIdleSubmission;
use codex_core::TurnInput;
use codex_core::TurnInputRequest;
use codex_core::TurnInputSubmission;
use codex_features::Feature;
use codex_login::CodexAuth;
use codex_protocol::AgentPath;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ContentItem;
use codex_protocol::models::PermissionProfile;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::InterAgentCommunication;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::tool_call::ToolKind;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolResultEntry;
use codex_protocol::user_input::UserInput;
use core_test_support::context_snapshot;
use core_test_support::context_snapshot::ContextSnapshotOptions;
use core_test_support::responses;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_message_item_added;
use core_test_support::responses::ev_output_text_delta;
use core_test_support::responses::ev_reasoning_item;
use core_test_support::responses::ev_reasoning_item_added;
use core_test_support::responses::ev_response_created;
use core_test_support::streaming_sse::StreamingSseChunk;
use core_test_support::streaming_sse::StreamingSseServer;
use core_test_support::streaming_sse::start_streaming_sse_server;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::from_slice;
use serde_json::json;
use test_case::test_case;
use tokio::sync::oneshot;

/// A tool's output that answers no call the model made.
fn standalone_output(text: &str) -> ToolResultEntry {
    ToolResultEntry {
        kind: ToolKind::Function,
        call_id: None,
        name: Some("notify".to_string()),
        namespace: None,
        output: ToolOutput::Text(text.to_string()),
        success: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_response_items_include_recorded_agent_message_in_first_request() -> anyhow::Result<()>
{
    let server = responses::start_mock_server().await;
    let response = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            ev_response_created("idle-response-items"),
            ev_completed("idle-response-items"),
        ]),
    )
    .await;
    let test = test_codex().build_with_auto_env(&server).await?;

    test.codex
        .inject_entries(core_test_support::new_entries(vec![
            InterAgentCommunication::new(
                AgentPath::try_from("/root/worker").expect("worker path should parse"),
                AgentPath::root(),
                Vec::new(),
                "recorded agent message".to_string(),
                /*trigger_turn*/ false,
            )
            .to_model_input_item(),
        ]))
        .await?;
    let submission = test
        .codex
        .start_turn_if_idle(TurnInputRequest::new(TurnInput::ToolOutput(
            standalone_output("automatic tool output"),
        )))
        .await?;
    let StartIfIdleSubmission::Started { turn_id } = submission else {
        panic!("automatic input should start a turn");
    };
    wait_for_turn_complete(test.codex.as_ref()).await;

    let request = response.single_request();
    let request_body = request.body_json();
    responses::assert_root_turn(&request_body, Some(&turn_id))?;
    responses::assert_parent_turn(&request_body, /*expected*/ None)?;
    assert!(
        request
            .inputs_of_type("function_call_output")
            .iter()
            .any(|output| output["output"] == "automatic tool output")
    );
    assert!(
        request
            .inputs_of_type("agent_message")
            .iter()
            .any(|message| {
                message["author"] == "/root/worker"
                    && message["recipient"] == "/root"
                    && message["content"].as_array().is_some_and(|content| {
                        content.iter().any(|item| {
                            item["type"] == "input_text" && item["text"] == "recorded agent message"
                        })
                    })
            })
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_tool_output_starts_instruction_turn() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let response = responses::mount_sse_once(
        &server,
        responses::sse(vec![ev_response_created("turn"), ev_completed("turn")]),
    )
    .await;
    let test = test_codex().build_with_auto_env(&server).await?;

    let expected_output = json!({
        "type": "function_call_output",
        "name": "send_message_to_thread",
        "namespace": "codex_app",
        "output": "delegated work",
    });
    let output = ToolResultEntry {
        name: Some("send_message_to_thread".to_string()),
        namespace: Some("codex_app".to_string()),
        ..standalone_output("delegated work")
    };

    let submission = test
        .codex
        .start_or_steer_turn(TurnInputRequest::new(TurnInput::ToolOutput(output)))
        .await?;
    let TurnInputSubmission::Started { turn_id } = submission else {
        panic!("standalone output should start a turn");
    };
    wait_for_turn_complete(test.codex.as_ref()).await;

    let request = response.single_request();
    responses::assert_root_turn(&request.body_json(), Some(&turn_id))?;
    let output = &request.inputs_of_type("function_call_output")[0];
    assert_eq!(output["name"], expected_output["name"]);
    assert_eq!(output["namespace"], expected_output["namespace"]);
    assert_eq!(output["output"], expected_output["output"]);
    assert!(output.get("call_id").is_none());

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_user_input_reaches_the_first_model_request() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let response = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            ev_response_created("idle-user-input"),
            ev_completed("idle-user-input"),
        ]),
    )
    .await;
    let test = test_codex().build_with_auto_env(&server).await?;

    let expected_input = vec![UserInput::Text {
        text: "queued user input reaches the first request".to_string(),
        text_elements: Vec::new(),
    }];
    let submission = test
        .codex
        .start_turn_if_idle(TurnInputRequest::new(TurnInput::UserInput {
            content: expected_input.clone(),
            client_id: Some("queued-user-message".to_string()),
        }))
        .await?;
    assert!(matches!(submission, StartIfIdleSubmission::Started { .. }));

    let user_message = core_test_support::wait_for_event_match(test.codex.as_ref(), |event| {
        let EventMsg::ItemCompleted(event) = event else {
            return None;
        };
        let TurnItem::UserMessage(item) = &event.item else {
            return None;
        };
        Some(item.clone())
    })
    .await;
    assert_eq!(
        Some("queued-user-message".to_string()),
        user_message.client_id
    );
    assert_eq!(expected_input, user_message.content);
    wait_for_turn_complete(test.codex.as_ref()).await;

    let request = response.single_request();
    let request_body = request.body_json();
    let turn_id = request_body["client_metadata"]["turn_id"]
        .as_str()
        .expect("idle user turn id");
    responses::assert_root_turn(&request_body, Some(turn_id))?;
    assert!(
        request
            .message_input_texts("user")
            .iter()
            .any(|text| text == "queued user input reaches the first request"),
        "the first Responses request should contain the queued user message"
    );

    Ok(())
}

fn ev_message_item_done(id: &str, text: &str) -> Value {
    serde_json::json!({
        "type": "response.output_item.done",
        "item": {
            "type": "message",
            "role": "assistant",
            "id": id,
            "content": [{"type": "output_text", "text": text}]
        }
    })
}

fn sse_event(event: Value) -> String {
    responses::sse(vec![event])
}

fn message_input_texts(body: &Value, role: &str) -> Vec<String> {
    body.get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .filter(|item| item.get("role").and_then(Value::as_str) == Some(role))
        .filter_map(|item| item.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|span| span.get("type").and_then(Value::as_str) == Some("input_text"))
        .filter_map(|span| span.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn chunk(event: Value) -> StreamingSseChunk {
    StreamingSseChunk {
        gate: None,
        body: responses::sse(vec![event]),
    }
}

fn gated_chunk(gate: oneshot::Receiver<()>, events: Vec<Value>) -> StreamingSseChunk {
    StreamingSseChunk {
        gate: Some(gate),
        body: responses::sse(events),
    }
}

fn response_completed_chunks(response_id: &str) -> Vec<StreamingSseChunk> {
    vec![
        chunk(ev_response_created(response_id)),
        chunk(ev_completed(response_id)),
    ]
}

async fn build_codex(server: &StreamingSseServer) -> Arc<CodexThread> {
    test_codex()
        .with_model("gpt-5.6-terra")
        .build_with_streaming_server(server)
        .await
        .expect("build streaming Codex test session")
        .codex
}

async fn submit_user_input(codex: &CodexThread, text: &str) {
    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: text.to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .expect("submit user input");
}

async fn submit_danger_full_access_user_turn(test: &TestCodex, text: &str) {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(test.config.cwd.clone())),
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                model: Some(test.session_configured.model.clone()),
                effort: Some(None),
                ..Default::default()
            }),
        )
        .await
        .expect("submit user turn");
}

async fn steer_user_input(codex: &CodexThread, text: &str) {
    let submission = codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: text.to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .expect("steer user input");
    assert!(matches!(submission, TurnInputSubmission::Steered { .. }));
}

async fn wait_for_reasoning_item_started(codex: &CodexThread) {
    wait_for_event(codex, |event| {
        matches!(
            event,
            EventMsg::ItemStarted(item_started)
                if matches!(&item_started.item, TurnItem::Reasoning(_))
        )
    })
    .await;
}

async fn wait_for_agent_message(codex: &CodexThread, text: &str) {
    let final_message = wait_for_event(
        codex,
        |event| matches!(event, EventMsg::AgentMessage(message) if message.message == text),
    )
    .await;
    assert!(matches!(final_message, EventMsg::AgentMessage(_)));
}

async fn wait_for_turn_complete(codex: &CodexThread) {
    wait_for_event(codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
}

fn assert_two_responses_input_snapshot(snapshot_name: &str, requests: &[Vec<u8>]) {
    assert_eq!(requests.len(), 2);
    let options = ContextSnapshotOptions::default().strip_capability_instructions();
    let first: Value = from_slice(&requests[0]).expect("parse first request");
    let second: Value = from_slice(&requests[1]).expect("parse second request");
    let first_items = first["input"]
        .as_array()
        .expect("first request input")
        .clone();
    let second_items = second["input"]
        .as_array()
        .expect("second request input")
        .clone();
    let snapshot = context_snapshot::format_labeled_items_snapshot(
        "/responses POST bodies (input only, redacted like other suite snapshots)",
        &[
            ("First request", first_items.as_slice()),
            ("Second request", second_items.as_slice()),
        ],
        &options,
    );
    insta::assert_snapshot!(snapshot_name, snapshot);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "TODO(aibrahim): flaky"]
async fn injected_user_input_triggers_follow_up_request_with_deltas() {
    let (gate_completed_tx, gate_completed_rx) = oneshot::channel();

    let first_chunks = vec![
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_response_created("resp-1")),
        },
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_message_item_added("msg-1", "")),
        },
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_output_text_delta("first ")),
        },
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_output_text_delta("turn")),
        },
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_message_item_done("msg-1", "first turn")),
        },
        StreamingSseChunk {
            gate: Some(gate_completed_rx),
            body: sse_event(ev_completed("resp-1")),
        },
    ];

    let second_chunks = vec![
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_response_created("resp-2")),
        },
        StreamingSseChunk {
            gate: None,
            body: sse_event(ev_completed("resp-2")),
        },
    ];

    let (server, _completions) =
        start_streaming_sse_server(vec![first_chunks, second_chunks]).await;

    let codex = test_codex()
        .with_model("gpt-5.6-terra")
        .build_with_streaming_server(&server)
        .await
        .unwrap()
        .codex;

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "first prompt".into(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();

    wait_for_event(&codex, |event| {
        matches!(event, EventMsg::AgentMessageContentDelta(_))
    })
    .await;

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "second prompt".into(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();

    let _ = gate_completed_tx.send(());

    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;

    let requests = server.requests().await;
    assert_eq!(requests.len(), 2);

    let first_body: Value = serde_json::from_slice(&requests[0]).expect("parse first request");
    let second_body: Value = serde_json::from_slice(&requests[1]).expect("parse second request");

    let first_texts = message_input_texts(&first_body, "user");
    assert!(first_texts.iter().any(|text| text == "first prompt"));
    assert!(!first_texts.iter().any(|text| text == "second prompt"));

    let second_texts = message_input_texts(&second_body, "user");
    assert!(second_texts.iter().any(|text| text == "first prompt"));
    assert!(second_texts.iter().any(|text| text == "second prompt"));

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn injected_response_item_reopens_turn_after_final_answer() {
    const INITIAL_PROMPT: &str = "first prompt";
    const INJECTED_CONTEXT: &str = "late injected context";
    const EXTERNAL_CONTEXT: &str = "external injected context";
    let (gate_completed_tx, gate_completed_rx) = oneshot::channel();

    let first_chunks = vec![
        chunk(ev_response_created("resp-1")),
        chunk(ev_message_item_added("msg-1", "")),
        chunk(ev_output_text_delta("first answer")),
        chunk(json!({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "role": "assistant",
                "id": "msg-1",
                "content": [{"type": "output_text", "text": "first answer"}],
                "phase": "final_answer",
            }
        })),
        // Keep the response open past an observable event so the answer boundary is established
        // before the late context is injected.
        chunk(ev_reasoning_item_added("reason-after-final", &["done"])),
        gated_chunk(
            gate_completed_rx,
            vec![
                ev_reasoning_item("reason-after-final", &["done"], &[]),
                ev_completed("resp-1"),
            ],
        ),
    ];
    let (server, _completions) =
        start_streaming_sse_server(vec![first_chunks, response_completed_chunks("resp-2")]).await;
    let codex = build_codex(&server).await;

    submit_user_input(&codex, INITIAL_PROMPT).await;
    wait_for_reasoning_item_started(&codex).await;

    assert!(
        codex
            .inject_if_running(core_test_support::new_entries(vec![
                responses::user_message_item(INJECTED_CONTEXT)
            ]))
            .await
            .is_ok()
    );
    codex
        .inject_entries(core_test_support::new_entries(vec![
            responses::user_message_item(EXTERNAL_CONTEXT),
        ]))
        .await
        .expect("external context should be injected");
    let _ = gate_completed_tx.send(());

    wait_for_turn_complete(&codex).await;

    let requests = server.requests().await;
    assert_eq!(requests.len(), 2);
    let first: Value = from_slice(&requests[0]).expect("parse first request");
    let first_turn_id = first["client_metadata"]["turn_id"]
        .as_str()
        .expect("first request should include its turn ID");
    responses::assert_root_turn(&first, Some(first_turn_id))
        .expect("initial root should be trusted");
    let second: Value = from_slice(&requests[1]).expect("parse second request");
    responses::assert_root_turn(&second, Some(first_turn_id))
        .expect("external injection should preserve the active turn root");
    let relevant_user_input = message_input_texts(&second, "user")
        .into_iter()
        .filter(|text| {
            text == INITIAL_PROMPT || text == INJECTED_CONTEXT || text == EXTERNAL_CONTEXT
        })
        .collect::<Vec<_>>();
    assert_eq!(
        relevant_user_input,
        vec![INITIAL_PROMPT, INJECTED_CONTEXT, EXTERNAL_CONTEXT]
    );

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_input_does_not_preempt_after_reasoning_item() {
    let (gate_reasoning_done_tx, gate_reasoning_done_rx) = oneshot::channel();

    let first_chunks = vec![
        chunk(ev_response_created("resp-1")),
        chunk(ev_reasoning_item_added("reason-1", &["thinking"])),
        gated_chunk(
            gate_reasoning_done_rx,
            vec![
                ev_reasoning_item("reason-1", &["thinking"], &[]),
                ev_function_call(
                    "call-preserved",
                    "shell",
                    r#"{"command":"echo preserved tool call"}"#,
                ),
                ev_message_item_added("msg-1", ""),
                ev_output_text_delta("first answer"),
                ev_message_item_done("msg-1", "first answer"),
                ev_completed("resp-1"),
            ],
        ),
    ];

    let (server, _completions) =
        start_streaming_sse_server(vec![first_chunks, response_completed_chunks("resp-2")]).await;

    let codex = build_codex(&server).await;

    submit_user_input(&codex, "first prompt").await;

    wait_for_reasoning_item_started(&codex).await;

    steer_user_input(&codex, "second prompt").await;

    let _ = gate_reasoning_done_tx.send(());

    wait_for_agent_message(&codex, "first answer").await;

    wait_for_turn_complete(&codex).await;

    let requests = server.requests().await;
    assert_two_responses_input_snapshot(
        "pending_input_user_input_no_preempt_after_reasoning",
        &requests,
    );

    server.shutdown().await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactionFailurePoint {
    PreTurn,
    MidTurn,
}

#[test_case(CompactionFailurePoint::PreTurn; "pre_turn_steer")]
#[test_case(CompactionFailurePoint::MidTurn; "mid_turn_steer")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_compaction_error_does_not_retry_pending_input(
    failure_point: CompactionFailurePoint,
) -> anyhow::Result<()> {
    const PENDING_MESSAGE: &str = "pending input must survive the failed compaction";
    let (release_failure, failure_gate) = oneshot::channel();
    let initial_output = match failure_point {
        CompactionFailurePoint::PreTurn => ev_message_item_done("initial", "first answer"),
        CompactionFailurePoint::MidTurn => ev_function_call("call-1", "test_tool", "{}"),
    };
    let failure = responses::sse_failed("failed-compact", "insufficient_quota", "quota exhausted");
    let mut streams = vec![
        vec![
            chunk(ev_response_created("initial")),
            chunk(initial_output),
            chunk(ev_completed_with_tokens(
                "initial", /*total_tokens*/ 500_000,
            )),
        ],
        vec![StreamingSseChunk {
            gate: Some(failure_gate),
            body: failure,
        }],
    ];
    streams.extend([
        vec![
            chunk(json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "compaction",
                    "encrypted_content": "RECOVERED_COMPACTION",
                }
            })),
            chunk(ev_completed_with_tokens(
                "recovered-compact",
                /*total_tokens*/ 50,
            )),
        ],
        // The plain summary the recovered compaction keeps beside the provider's item.
        vec![
            chunk(ev_message_item_done(
                "recovered-summary",
                "recovered summary",
            )),
            chunk(ev_completed_with_tokens(
                "recovered-summary",
                /*total_tokens*/ 10,
            )),
        ],
        vec![
            chunk(ev_message_item_done("recovered", "recovered answer")),
            chunk(ev_completed_with_tokens(
                "recovered",
                /*total_tokens*/ 60,
            )),
        ],
    ]);
    let (server, _completions) = start_streaming_sse_server(streams).await;
    let config_server = responses::start_mock_server().await;
    let base_url = format!("{}/v1", server.uri());
    let test = test_codex()
        .with_model("gpt-5.6-terra")
        .with_auth(CodexAuth::from_api_key("test-access-token"))
        .with_config(move |config| {
            config.model_provider.base_url = Some(base_url);
            config.model_auto_compact_token_limit = Some(100_000);
            let _ = config.features.enable(Feature::RemoteCompactionV2);
        })
        .build_with_auto_env(&config_server)
        .await?;
    let codex = &test.codex;

    if failure_point == CompactionFailurePoint::PreTurn {
        submit_user_input(codex, "initial prompt").await;
        wait_for_turn_complete(codex).await;
    }
    submit_user_input(codex, "prompt that needs compaction").await;
    tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 10),
        server.wait_for_request_count(/*count*/ 2),
    )
    .await?;
    steer_user_input(codex, PENDING_MESSAGE).await;
    release_failure.send(()).expect("release compact failure");

    let mut errors = Vec::new();
    let mut completed_turns = 0;
    wait_for_event(codex, |event| {
        match event {
            EventMsg::Error(error) => {
                assert_eq!(
                    error.codex_error_info,
                    Some(CodexErrorInfo::UsageLimitExceeded)
                );
                errors.push(error.clone());
            }
            EventMsg::TurnComplete(completed) => {
                assert_eq!(completed.error.as_ref(), errors.last());
                assert_eq!(completed.last_agent_message, None);
                completed_turns += 1;
            }
            _ => {}
        }
        completed_turns == 1
    })
    .await;
    assert_eq!(errors.len(), 1);
    let requests = server.requests().await;
    assert_eq!(requests.len(), 2);
    for request in &requests[1..] {
        let body: Value = from_slice(request)?;
        assert!(
            body["input"]
                .as_array()
                .expect("compact input")
                .iter()
                .any(|item| { item["type"] == "compaction_trigger" })
        );
    }

    codex.flush_rollout().await?;
    let history = codex.load_history(/*include_archived*/ false).await?;
    let saved_pending_messages = history
        .items
        .iter()
        .filter_map(|item| {
            let envelope = item.response_item()?;
            match &envelope.item {
                ResponseItem::Message { role, content, .. } if role == "user" => {
                    content.iter().find_map(|item| match item {
                        ContentItem::InputText { text } if text == PENDING_MESSAGE => {
                            Some(text.clone())
                        }
                        _ => None,
                    })
                }
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(saved_pending_messages, vec![PENDING_MESSAGE.to_string()]);

    // The failed turn must not poison a later explicit retry once compaction can succeed.
    submit_user_input(codex, "retry after quota resets").await;
    wait_for_agent_message(codex, "recovered answer").await;
    let completed = wait_for_event(codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let EventMsg::TurnComplete(completed) = completed else {
        unreachable!("expected turn completion");
    };
    assert_eq!(completed.error, None);
    // Turn, failed compaction, recovered compaction and its plain summary, answer.
    assert_eq!(server.requests().await.len(), 5);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steered_user_input_waits_for_model_continuation_after_mid_turn_compact() {
    let first_chunks = vec![
        chunk(ev_response_created("resp-1")),
        chunk(ev_function_call("call-1", "test_tool", "{}")),
        chunk(ev_completed_with_tokens(
            "resp-1", /*total_tokens*/ 500,
        )),
    ];

    let compact_chunks = vec![
        chunk(ev_response_created("resp-compact")),
        chunk(ev_message_item_done("msg-compact", "AUTO_COMPACT_SUMMARY")),
        chunk(ev_completed_with_tokens(
            "resp-compact",
            /*total_tokens*/ 50,
        )),
    ];

    let post_compact_continuation_chunks = vec![
        chunk(ev_response_created("resp-post-compact")),
        chunk(ev_message_item_added("msg-post-compact", "")),
        chunk(ev_output_text_delta("resumed old task")),
        chunk(ev_message_item_done("msg-post-compact", "resumed old task")),
        chunk(ev_completed_with_tokens(
            "resp-post-compact",
            /*total_tokens*/ 60,
        )),
    ];

    let steered_follow_up_chunks = vec![
        chunk(ev_response_created("resp-steered")),
        chunk(ev_message_item_done(
            "msg-steered",
            "processed steered prompt",
        )),
        chunk(ev_completed_with_tokens(
            "resp-steered",
            /*total_tokens*/ 70,
        )),
    ];

    let (server, _completions) = start_streaming_sse_server(vec![
        first_chunks,
        compact_chunks,
        post_compact_continuation_chunks,
        steered_follow_up_chunks,
    ])
    .await;

    let codex = test_codex()
        .with_model("gpt-5.6-terra")
        .with_config(|config| {
            config.model_provider.name = "OpenAI (test)".to_string();
            config.model_provider.supports_websockets = false;
            config.model_auto_compact_token_limit = Some(200);
        })
        .build_with_streaming_server(&server)
        .await
        .expect("build streaming Codex test session")
        .codex;

    submit_user_input(&codex, "first prompt").await;
    submit_user_input(&codex, "second prompt").await;

    wait_for_agent_message(&codex, "resumed old task").await;
    wait_for_turn_complete(&codex).await;

    let requests = server.requests().await;
    assert_eq!(requests.len(), 4);

    let post_compact_body: Value = from_slice(&requests[2]).expect("parse post-compact request");
    let steered_body: Value = from_slice(&requests[3]).expect("parse steered request");

    let post_compact_user_texts = message_input_texts(&post_compact_body, "user");
    assert!(
        !post_compact_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should stay pending until the model resumes after compaction"
    );

    let steered_user_texts = message_input_texts(&steered_body, "user");
    assert!(
        steered_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should be recorded on the request after the post-compact continuation"
    );

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steered_user_input_follows_compact_when_only_the_steer_needs_follow_up() {
    let (gate_first_completed_tx, gate_first_completed_rx) = oneshot::channel();

    let first_chunks = vec![
        chunk(ev_response_created("resp-1")),
        chunk(ev_message_item_added("msg-1", "")),
        chunk(ev_output_text_delta("first answer")),
        chunk(ev_message_item_done("msg-1", "first answer")),
        gated_chunk(
            gate_first_completed_rx,
            vec![ev_completed_with_tokens(
                "resp-1", /*total_tokens*/ 500,
            )],
        ),
    ];

    let compact_chunks = vec![
        chunk(ev_response_created("resp-compact")),
        chunk(ev_message_item_done("msg-compact", "AUTO_COMPACT_SUMMARY")),
        chunk(ev_completed_with_tokens(
            "resp-compact",
            /*total_tokens*/ 50,
        )),
    ];

    let steered_follow_up_chunks = vec![
        chunk(ev_response_created("resp-steered")),
        chunk(ev_message_item_done(
            "msg-steered",
            "processed steered prompt",
        )),
        chunk(ev_completed_with_tokens(
            "resp-steered",
            /*total_tokens*/ 70,
        )),
    ];

    let (server, _completions) =
        start_streaming_sse_server(vec![first_chunks, compact_chunks, steered_follow_up_chunks])
            .await;

    let codex = test_codex()
        .with_model("gpt-5.6-terra")
        .with_config(|config| {
            config.model_provider.name = "OpenAI (test)".to_string();
            config.model_provider.supports_websockets = false;
            config.model_auto_compact_token_limit = Some(200);
        })
        .build_with_streaming_server(&server)
        .await
        .expect("build streaming Codex test session")
        .codex;

    submit_user_input(&codex, "first prompt").await;
    wait_for_agent_message(&codex, "first answer").await;
    steer_user_input(&codex, "second prompt").await;
    let _ = gate_first_completed_tx.send(());

    wait_for_agent_message(&codex, "processed steered prompt").await;
    wait_for_turn_complete(&codex).await;

    let requests = server.requests().await;
    assert_eq!(requests.len(), 3);

    let compact_body: Value = from_slice(&requests[1]).expect("parse compact request");
    let steered_body: Value = from_slice(&requests[2]).expect("parse steered request");

    let compact_user_texts = message_input_texts(&compact_body, "user");
    assert!(
        !compact_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should not be included in the compaction request"
    );

    let steered_user_texts = message_input_texts(&steered_body, "user");
    assert!(
        steered_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should follow compaction without an empty resume request when the model was already done"
    );

    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steered_user_input_waits_when_tool_output_triggers_compact_before_next_request() {
    let (gate_first_completed_tx, gate_first_completed_rx) = oneshot::channel();

    let large_output_command = { "printf '%04000d' 0" };
    let large_output_args = json!({
        "cmd": large_output_command,
        "login": false,
        "yield_time_ms": 2000,
    })
    .to_string();

    let first_chunks = vec![
        chunk(ev_response_created("resp-1")),
        chunk(ev_function_call(
            "call-1",
            "exec_command",
            &large_output_args,
        )),
        gated_chunk(
            gate_first_completed_rx,
            vec![ev_completed_with_tokens(
                "resp-1", /*total_tokens*/ 100,
            )],
        ),
    ];

    let compact_chunks = vec![
        chunk(ev_response_created("resp-compact")),
        chunk(ev_message_item_done("msg-compact", "TOOL_OUTPUT_SUMMARY")),
        chunk(ev_completed_with_tokens(
            "resp-compact",
            /*total_tokens*/ 50,
        )),
    ];

    let post_compact_continuation_chunks = vec![
        chunk(ev_response_created("resp-post-compact")),
        chunk(ev_message_item_done(
            "msg-post-compact",
            "resumed after compacting tool output",
        )),
        chunk(ev_completed_with_tokens(
            "resp-post-compact",
            /*total_tokens*/ 60,
        )),
    ];

    let steered_follow_up_chunks = vec![
        chunk(ev_response_created("resp-steered")),
        chunk(ev_message_item_done(
            "msg-steered",
            "processed steered prompt",
        )),
        chunk(ev_completed_with_tokens(
            "resp-steered",
            /*total_tokens*/ 70,
        )),
    ];

    let (server, _completions) = start_streaming_sse_server(vec![
        first_chunks,
        compact_chunks,
        post_compact_continuation_chunks,
        steered_follow_up_chunks,
    ])
    .await;

    let test = test_codex()
        .with_model("gpt-5.6-terra")
        .with_config(|config| {
            config.model_provider.name = "OpenAI (test)".to_string();
            config.model_provider.supports_websockets = false;
            config.model_auto_compact_token_limit = Some(200);
        })
        .build_with_streaming_server(&server)
        .await
        .expect("build streaming Codex test session");
    let codex = test.codex.clone();

    submit_danger_full_access_user_turn(&test, "first prompt").await;
    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnStarted(_))).await;
    steer_user_input(&codex, "second prompt").await;
    let _ = gate_first_completed_tx.send(());

    wait_for_turn_complete(&codex).await;

    let requests = server.requests().await;
    assert_eq!(requests.len(), 4);

    let compact_body: Value = from_slice(&requests[1]).expect("parse compact request");
    let post_compact_body: Value = from_slice(&requests[2]).expect("parse post-compact request");
    let steered_body: Value = from_slice(&requests[3]).expect("parse steered request");

    let compact_user_texts = message_input_texts(&compact_body, "user");
    assert!(
        !compact_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should not be included in the compaction request"
    );

    let post_compact_user_texts = message_input_texts(&post_compact_body, "user");
    assert!(
        !post_compact_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should stay pending until after the compacted continuation"
    );

    let steered_user_texts = message_input_texts(&steered_body, "user");
    assert!(
        steered_user_texts
            .iter()
            .any(|text| text == "second prompt"),
        "steered input should be recorded on the request after the post-compact continuation"
    );

    server.shutdown().await;
}
