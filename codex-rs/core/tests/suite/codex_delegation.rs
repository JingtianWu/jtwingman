#![allow(clippy::unwrap_used)]
//! Reasoning hands work to Codex through `delegate`; the work runs in an executor
//! started over ACP while the conversation goes on.

use std::time::Duration;

use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// A folder whose `codex-acp` is the stand-in agent.
pub(super) fn stand_in_adapters() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let agent =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_acp_agent.py").unwrap();
    let adapter = folder.path().join("codex-acp");
    std::fs::write(
        &adapter,
        format!("#!/bin/sh\nexec python3 -I '{}'\n", agent.display()),
    )
    .unwrap();
    // Claude Code's adapter is the same stand-in.
    let claude = folder.path().join("claude-agent-acp");
    std::fs::copy(&adapter, &claude).unwrap();
    // A carried adapter runs a Codex; the stand-in never starts it.
    let codex = folder.path().join("codex");
    std::fs::write(&codex, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for program in [&adapter, &claude, &codex] {
            std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    folder
}

/// Saved work can become a fallback goal before anything has registered a judge in this
/// process. The steering entry point must supply it, including when the old strategy was execute.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_saved_work_to_a_goal_supplies_its_judge() {
    use core_test_support::responses::mount_sse_once_match;

    skip_if_no_network!();
    let server = start_mock_server().await;
    let arguments = json!({
        "action": "steer", "delegation_id": "saved_work", "strategy": "goal",
        "instruction": "Book a table at Rosa's",
    })
    .to_string();
    // The judge and conversation can request their answers in either order.
    let judged = mount_sse_once_match(
        &server,
        |request: &wiremock::Request| {
            request.body_json::<Value>().is_ok_and(|body| {
                body.to_string()
                    .contains("You are a strict judge evaluating")
            })
        },
        sse(vec![
            ev_response_created("judge-1"),
            ev_assistant_message("verdict", r#"{"verdict":"done","reason":"Booked"}"#),
            ev_completed("judge-1"),
        ]),
    )
    .await;
    let conversation = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("steer", "manage_delegation", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-2", "The goal is set."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let agent =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_acp_agent.py").unwrap();
    std::fs::write(
        adapters.path().join("claude-agent-acp"),
        format!(
            "#!/bin/sh\nexec python3 -I '{}' --no-goal\n",
            agent.display()
        ),
    )
    .unwrap();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    let mut saved = codex_executor::DelegationRecord::new(
        "claude",
        test.cwd_path().to_path_buf(),
        "Check table availability".to_string(),
        codex_executor::Strategy::Execute,
    );
    saved.id = "saved_work".to_string();
    saved.session_id = Some("stand-in-session".to_string());
    saved.conversation_id = Some(test.session_configured.thread_id.to_string());
    saved.status = codex_executor::DelegationStatus::Interrupted;
    codex_executor::DelegationStore::new(test.home.path().join("delegations"))
        .save(&saved)
        .unwrap();

    test.submit_turn("Keep trying until the table is booked.")
        .await
        .unwrap();
    let ended = record_when(test.home.path(), |record| {
        record["status"] == "idle" || record["status"] == "paused"
    })
    .await;
    assert_eq!(
        (
            &ended["status"],
            &ended["goal"]["status"],
            &ended["goalLoop"]["turnsUsed"]
        ),
        (&json!("idle"), &json!("complete"), &json!(1)),
    );
    let output: Value =
        serde_json::from_str(&conversation.function_call_output_text("steer").unwrap()).unwrap();
    assert_eq!(output["steer"], json!("set as the goal"));
    // The mock keeps every request it was offered, the conversation's too: its own matcher
    // filters only what it answers.
    let judge_requests = judged
        .requests()
        .into_iter()
        .map(|request| request.body_json().to_string())
        .filter(|body| body.contains("You are a strict judge evaluating"))
        .collect::<Vec<_>>();
    assert_eq!(
        judge_requests
            .iter()
            .map(|body| body.contains("Book a table at Rosa's"))
            .collect::<Vec<_>>(),
        vec![true]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_hands_work_to_codex_and_goes_on() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let arguments = json!({ "instruction": "Fix the build", "strategy": "execute" }).to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Codex is on it."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Please fix the build.").await.unwrap();

    let requests = responses.requests();
    let output: Value = serde_json::from_str(
        &requests[1]
            .function_call_output_text("call-1")
            .expect("the call's output"),
    )
    .unwrap();
    let id = output["delegation_id"].as_str().unwrap().to_string();
    assert_eq!(
        (&output["status"], &output["strategy"]),
        (&json!("running"), &json!("execute"))
    );

    // The executor finishes on its own; its record says what it did.
    let record_path = test
        .home
        .path()
        .join("delegations")
        .join(format!("{id}.json"));
    let record = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&record_path)
                && let Ok(record) = serde_json::from_str::<Value>(&text)
                && record["status"] == "idle"
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation ends its turn");
    assert_eq!(
        (
            &record["executor"],
            &record["instruction"],
            &record["lastMessage"],
            &record["lastStopReason"],
        ),
        (
            &json!("codex"),
            &json!("Fix the build"),
            &json!("Working on: Fix the build"),
            &json!("end_turn"),
        )
    );
}

/// A standing goal is delegated work: `delegate` returns at once, the executor pursues the goal
/// in its own session with the contract in its objective, and the goal starts no turn on the
/// conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_delegation_starts_no_turn_on_the_conversation() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let arguments = json!({
        "instruction": "Keep trying for a table at Rosa's on Friday at 7 for two",
        "strategy": "goal",
        "contract": {
            "outcome": "A table for two at Rosa's on Friday at 7 is booked",
            "stop_when": "Rosa's asks for a deposit",
        },
    })
    .to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "I'll keep trying until a table is booked."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Keep trying for a table at Rosa's on Friday at 7 for two.")
        .await
        .unwrap();

    let output: Value = serde_json::from_str(
        &responses.requests()[1]
            .function_call_output_text("call-1")
            .expect("the call's output"),
    )
    .unwrap();
    // `delegate` returns once the executor has accepted the goal (its `_session/goal` `set`
    // answered). The stand-in's goal turn ends before that answer, so the status at return is
    // `running` or, once its idle report is read, `idle`: either way accepted, not failed.
    assert_eq!(output["strategy"], json!("goal"));
    assert!(
        matches!(output["status"].as_str(), Some("running" | "idle")),
        "{output}"
    );

    // The executor works toward the goal on its own and goes idle.
    let record_path = test.home.path().join("delegations").join(format!(
        "{}.json",
        output["delegation_id"].as_str().unwrap()
    ));
    let record = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&record_path)
                && let Ok(record) = serde_json::from_str::<Value>(&text)
                && record["status"] == "idle"
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the goal's turn ends");
    let objective = "Keep trying for a table at Rosa's on Friday at 7 for two\n\n\
                     Completion contract:\n\
                     - Outcome: A table for two at Rosa's on Friday at 7 is booked\n\
                     - Stop when blocked: Rosa's asks for a deposit";
    assert_eq!(
        (&record["goalObjective"], &record["lastMessage"]),
        (
            &json!(objective),
            &json!(format!("Working on: {objective}"))
        )
    );

    // Nothing of the goal reaches the conversation's model: its turn made the only two requests.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let model_requests = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path().ends_with("/responses"))
        .count();
    assert_eq!(model_requests, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_reads_the_status_of_its_codex_work() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let delegate = json!({ "instruction": "Fix the build" }).to_string();
    let status = json!({ "action": "status" }).to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &delegate),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call("call-2", "manage_delegation", &status),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-1", "Codex is on it."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Please fix the build.").await.unwrap();

    let requests = responses.requests();
    let delegated: Value = serde_json::from_str(
        &requests[1]
            .function_call_output_text("call-1")
            .expect("the delegation's output"),
    )
    .unwrap();
    let listed: Value = serde_json::from_str(
        &requests[2]
            .function_call_output_text("call-2")
            .expect("the status's output"),
    )
    .unwrap();
    let listed = listed.as_array().cloned().unwrap_or_default();
    assert_eq!(
        (
            listed.len(),
            &listed[0]["delegation_id"],
            &listed[0]["instruction"],
        ),
        (1, &delegated["delegation_id"], &json!("Fix the build"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_hands_work_to_claude_code_when_asked() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let arguments = json!({ "instruction": "Fix the build", "executor": "claude" }).to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Claude Code is on it."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Have Claude Code fix the build.")
        .await
        .unwrap();

    let output: Value = serde_json::from_str(
        &responses.requests()[1]
            .function_call_output_text("call-1")
            .expect("the call's output"),
    )
    .unwrap();
    let record_path = test.home.path().join("delegations").join(format!(
        "{}.json",
        output["delegation_id"].as_str().unwrap()
    ));
    let record = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&record_path)
                && let Ok(record) = serde_json::from_str::<Value>(&text)
                && record["status"] == "idle"
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation ends its turn");
    assert_eq!(
        (
            &output["executor"],
            &record["executor"],
            &record["lastMessage"]
        ),
        (
            &json!("claude"),
            &json!("claude"),
            &json!("Working on: Fix the build")
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_sent_as_a_json_string_reaches_the_tool_as_a_list() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    // Some models write an array argument as a JSON string.
    let arguments =
        json!({ "instruction": "Fix the build", "attachments": "[\"notes.md\"]" }).to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Codex is on it."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Please fix the build.").await.unwrap();

    let output = responses.requests()[1]
        .function_call_output_text("call-1")
        .expect("the call's output");
    let output: Value = serde_json::from_str(&output).unwrap_or_else(|_| panic!("{output}"));
    assert_eq!(output["status"], json!("running"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_workspace_mode_jts_reviewer_decides_the_executors_command() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    // The reviewer's request is told apart by its instructions.
    let reviewer = core_test_support::responses::mount_sse_once_match(
        &server,
        wiremock::matchers::body_string_contains("command safety reviewer"),
        sse(vec![
            ev_response_created("review"),
            ev_assistant_message(
                "review",
                r#"{"decision":"allow","risk":"low","rationale":"runs the tests the user asked for"}"#,
            ),
            ev_completed("review"),
        ]),
    )
    .await;
    let arguments = json!({ "instruction": "Run cargo test", "strategy": "execute" }).to_string();
    mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &arguments),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Codex is on it."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
            config.permissions.approval_policy = codex_core::config::Constrained::allow_any(
                codex_protocol::protocol::AskForApproval::OnRequest,
            );
            config
                .set_legacy_sandbox_policy(
                    codex_protocol::protocol::SandboxPolicy::new_workspace_write_policy(),
                )
                .expect("set sandbox policy");
            config.approvals_reviewer = codex_protocol::config_types::ApprovalsReviewer::AutoReview;
            config.approvals_reviewer_settings = codex_core::config::ApprovalsReviewerSettings {
                provider: Some(config.model_provider_id.clone()),
                model: config.model.clone(),
                timeout_ms: None,
            };
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.codex
        .start_or_steer_turn(
            codex_core::TurnInputRequest::user_input(vec![
                codex_protocol::user_input::UserInput::Text {
                    text: "Please run the tests.".into(),
                    text_elements: Vec::new(),
                },
            ])
            .with_thread_settings(codex_protocol::protocol::ThreadSettingsOverrides {
                environments: Some(core_test_support::test_codex::local_selections(
                    test.config.cwd.clone(),
                )),
                approval_policy: Some(codex_protocol::protocol::AskForApproval::OnRequest),
                sandbox_policy: Some(
                    codex_protocol::protocol::SandboxPolicy::new_workspace_write_policy(),
                ),
                model: Some(test.session_configured.model.clone()),
                effort: Some(None),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    core_test_support::wait_for_event(&test.codex, |event| {
        matches!(event, codex_protocol::protocol::EventMsg::TurnComplete(_))
    })
    .await;

    let records = test.home.path().join("delegations");
    let record = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let finished = std::fs::read_dir(&records)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
                .find(|record| record["status"] == "idle");
            if let Some(record) = finished {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation ends its turn");
    assert_eq!(
        record["lastMessage"],
        json!("Working on: Run cargo test Permission: allow")
    );
    let review = reviewer
        .requests()
        .into_iter()
        .map(|request| request.body_json().to_string())
        .find(|body| body.contains("command safety reviewer"))
        .expect("the reviewer's request");
    assert!(
        review.contains(r#"\"argv\": [\n    \"cargo\",\n    \"test\"\n  ]"#),
        "{review}"
    );
    assert!(
        review.contains("Codex asks to run this command"),
        "{review}"
    );
}

/// The data folder's one delegation record once `ready` holds for it.
async fn record_when(home: &std::path::Path, ready: impl Fn(&Value) -> bool) -> Value {
    let records = home.join("delegations");
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let found = std::fs::read_dir(&records)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "json")
                })
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
                .find(|record| ready(record));
            if let Some(record) = found {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation record")
}

/// The user says `words` in a conversation whose approvals are their own, so the work's
/// requests wait for them.
async fn ask_user(test: &core_test_support::test_codex::TestCodex, words: &str) {
    test.submit_turn_with_policies(
        words,
        codex_protocol::protocol::AskForApproval::OnRequest,
        codex_protocol::protocol::SandboxPolicy::new_workspace_write_policy(),
    )
    .await
    .unwrap();
}

/// A request still pending after the conversation is unloaded and loaded again is answered by
/// the user's next words, though the new session never followed the work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_after_a_restart_is_accepted() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let delegate = json!({ "instruction": "Run echo hello", "strategy": "execute" }).to_string();
    mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "delegate", &delegate),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Codex asks to run echo hello. Allow it?"),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let mut builder = test_codex().with_config(move |config| {
        config.executor_adapters_dir = Some(adapters_path);
    });
    let test = builder.build_with_auto_env(&server).await.unwrap();
    ask_user(&test, "Have Codex run echo hello.").await;
    let waiting = record_when(test.home.path(), |record| {
        record["pending"]
            .as_array()
            .is_some_and(|pending| !pending.is_empty())
    })
    .await;

    // The conversation is unloaded and loaded again; the work still waits.
    let adapters_path = adapters.path().to_path_buf();
    builder = builder.with_config(move |config| {
        config.executor_adapters_dir = Some(adapters_path);
    });
    let resumed = builder.restart(&server, &test).await.unwrap();
    let respond = json!({
        "action": "respond",
        "delegation_id": waiting["id"],
        "interaction_id": waiting["pending"][0]["id"],
        "option_id": "1",
    })
    .to_string();
    let answered = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-3"),
                ev_function_call("call-2", "manage_delegation", &respond),
                ev_completed("resp-3"),
            ]),
            sse(vec![
                ev_response_created("resp-4"),
                ev_assistant_message("msg-2", "Allowed."),
                ev_completed("resp-4"),
            ]),
        ],
    )
    .await;
    ask_user(&resumed, "Yes, allow it.").await;

    let output = answered
        .function_call_output_text("call-2")
        .expect("the answer's output");
    assert!(!output.contains("has not answered"), "{output}");
    // The work received the user's choice.
    let record = record_when(resumed.home.path(), |record| {
        record["status"] == "idle" && record["pending"] == json!([])
    })
    .await;
    assert!(
        record["lastMessage"]
            .as_str()
            .is_some_and(|message| message.ends_with("Permission: allow")),
        "{}",
        record["lastMessage"]
    );
}

/// The ids in a request's Running Work data: the JSON after "Its ids: " in a user-role
/// `<running_work>` item.
fn running_work_ids(body: &Value) -> Vec<Value> {
    body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "message" && item["role"] == "user")
        .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
        .filter_map(|span| span["text"].as_str().map(str::to_string))
        .filter(|text| text.starts_with("<running_work>"))
        .flat_map(|text| {
            text.match_indices("Its ids: ")
                .filter_map(|(at, label)| {
                    serde_json::Deserializer::from_str(&text[at + label.len()..])
                        .into_iter::<Value>()
                        .next()
                        .and_then(Result::ok)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Slow thinking's step reads the ids of the request its work waits on in the Running Work data,
/// and a `respond` that copies them, with no `status` call first, delivers the user's yes.
#[test_case::test_case(false; "first_attempt")]
#[test_case::test_case(true; "stream_retry")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_thinking_answers_with_the_ids_in_its_running_work_data(retry: bool) {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let delegate = json!({ "instruction": "Run echo hello", "strategy": "execute" }).to_string();
    // Slow thinking's turn ends once `delegate` accepts the work: one request.
    mount_sse_sequence(
        &server,
        vec![sse(vec![
            ev_response_created("resp-1"),
            ev_function_call("call-1", "delegate", &delegate),
            ev_completed("resp-1"),
        ])],
    )
    .await;
    let adapters = stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = test_codex()
        .with_config(move |config| {
            config.executor_adapters_dir = Some(adapters_path);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    ask_user(&test, "Have Codex run echo hello.").await;
    let waiting = record_when(test.home.path(), |record| {
        record["pending"]
            .as_array()
            .is_some_and(|pending| !pending.is_empty())
    })
    .await;

    // The stand-in slow thinking answers the user's yes with the ids its step reads: the first
    // request's Running Work data gives the delegation, the request and the once option.
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let responder = {
        let bodies = std::sync::Arc::clone(&bodies);
        move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let mut bodies = bodies.lock().unwrap();
            bodies.push(body.clone());
            if retry && bodies.len() == 1 {
                return core_test_support::responses::sse_response(
                    core_test_support::responses::sse_failed(
                        "retry-running-work",
                        "rate_limit_exceeded",
                        "Retry this sampling request.",
                    ),
                );
            }
            let ids = running_work_ids(&body);
            let events = match (bodies.len() - usize::from(retry), ids.first()) {
                (1, Some(ids)) => {
                    let once = ids["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|option| option["kind"] == "allow_once")
                        .map(|option| option["option_id"].clone())
                        .unwrap_or_default();
                    let respond = json!({
                        "action": "respond",
                        "delegation_id": ids["delegation_id"],
                        "interaction_id": ids["interaction_id"],
                        "option_id": once,
                    })
                    .to_string();
                    vec![
                        ev_response_created("resp-3"),
                        ev_function_call("call-2", "manage_delegation", &respond),
                        ev_completed("resp-3"),
                    ]
                }
                _ => vec![
                    ev_response_created("resp-4"),
                    ev_assistant_message("msg-2", "Allowed."),
                    ev_completed("resp-4"),
                ],
            };
            core_test_support::responses::sse_response(sse(events))
        }
    };
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(responder)
        .up_to_n_times(if retry { 3 } else { 2 })
        .expect(if retry { 3 } else { 2 })
        .mount(&server)
        .await;
    ask_user(&test, "Yes, allow it.").await;

    let bodies = bodies.lock().unwrap().clone();
    if retry {
        assert_eq!(running_work_ids(&bodies[0]), running_work_ids(&bodies[1]));
    }
    let [first, after] = &bodies[usize::from(retry)..] else {
        panic!("two requests answer the user's yes: {bodies:?}");
    };
    // The step that reads the yes holds the request's ids as user-role data, never in the
    // instructions.
    let ids = running_work_ids(first);
    let [ids] = ids.as_slice() else {
        panic!("one waiting request's ids in the Running Work data: {first}");
    };
    assert_eq!(ids["delegation_id"], waiting["id"]);
    assert_eq!(ids["interaction_id"], waiting["pending"][0]["id"]);
    let option_ids = |options: &Value, key: &str| {
        options
            .as_array()
            .into_iter()
            .flatten()
            .map(|option| option[key].clone())
            .collect::<Vec<_>>()
    };
    // Each of the record's options, in order, by JT's handle for it.
    assert_eq!(
        option_ids(&ids["options"], "option_id"),
        (0..option_ids(&waiting["pending"][0]["options"], "id").len())
            .map(|position| json!(codex_executor::ExecutorManager::option_handle(position)))
            .collect::<Vec<_>>()
    );
    assert!(
        !first["instructions"]
            .as_str()
            .unwrap_or_default()
            .contains("Its ids:"),
        "{first}"
    );
    // The answer was delivered: the tool returned the work, not a refusal.
    let output = after["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "call-2")
        .and_then(|item| item["output"].as_str())
        .expect("the answer's output")
        .to_string();
    let answered: Value = serde_json::from_str(&output).unwrap_or_else(|_| panic!("{output}"));
    assert_eq!(answered["delegation_id"], waiting["id"]);
    assert!(
        running_work_ids(after).is_empty(),
        "the next step must not retain the answered request: {after}"
    );
    // The work received the user's choice.
    let record = record_when(test.home.path(), |record| {
        record["status"] == "idle" && record["pending"] == json!([])
    })
    .await;
    assert!(
        record["lastMessage"]
            .as_str()
            .is_some_and(|message| message.ends_with("Permission: allow")),
        "{}",
        record["lastMessage"]
    );
}
