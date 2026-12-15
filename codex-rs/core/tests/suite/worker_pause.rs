#![allow(clippy::unwrap_used)]
//! The user pauses and resumes a background agent's task: a paused task takes no further step,
//! sends no action it decided on, and its time stops; once resumed, it looks at its target again
//! before any action.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use codex_executor::DelegationStatus;
use codex_executor::ExecutorManager;
use codex_executor::UserControl;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_response_once_match;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::MockServer;

/// How long the model takes to answer the step the user pauses during.
const SLOW_ANSWER: Duration = Duration::from_secs(2);
/// How long the user keeps the task paused.
const HELD: Duration = Duration::from_secs(4);

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

fn result(id: &str, message: &str) -> String {
    let arguments = json!({ "state": "completed", "message": message });
    sse(vec![
        ev_response_created(id),
        ev_function_call(
            &format!("call-{id}"),
            "computer_use_result",
            &arguments.to_string(),
        ),
        ev_completed(id),
    ])
}

/// A call of the task's to the desktop driver.
fn driver(id: &str, tool: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "mcp__cua_driver",
            tool,
            &arguments.to_string(),
        ),
        ev_completed(id),
    ])
}

/// The task's steps: the first answered slowly, so the user can pause while the model decides.
async fn task_steps(server: &MockServer, steps: Vec<String>) {
    for (index, body) in steps.into_iter().enumerate() {
        if index == 0 {
            mount_response_once_match(
                server,
                FromTask(true),
                sse_response(body).set_delay(SLOW_ANSWER),
            )
            .await;
        } else {
            mount_sse_once_match(server, FromTask(true), body).await;
        }
    }
}

/// The task's requests to the model so far, as their bodies.
async fn task_requests(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| wiremock::Match::matches(&FromTask(true), request))
        .filter_map(|request| serde_json::from_slice(&request.body).ok())
        .collect()
}

/// What the task's model read as the output of its call `call_id`.
fn output_of(requests: &[Value], call_id: &str) -> Option<String> {
    requests
        .iter()
        .flat_map(|request| request["input"].as_array().cloned().unwrap_or_default())
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
        .map(|item| item["output"].to_string())
}

/// A conversation that hands Notes to `computer_use`, with the stand-in driver.
async fn delegating(server: &MockServer) -> TestCodex {
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Open the newest note.",
    });
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    delegating_with(
        server,
        delegate,
        "cua_driver",
        stand_in,
        "STAND_IN_DRIVER_LOG",
        "driver.log",
    )
    .await
}

/// A conversation that hands a page to `browser_use`, with the stand-in browser.
async fn delegating_browsing(server: &MockServer) -> TestCodex {
    let delegate = json!({
        "executor": "browser_use",
        "instruction": "Find the shop's opening hours.",
    });
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_browser.py").unwrap();
    delegating_with(
        server,
        delegate,
        "browser",
        stand_in,
        "STAND_IN_BROWSER_LOG",
        "browser.log",
    )
    .await
}

/// A conversation whose first answer delegates `delegate`, with MCP server `name` the stand-in
/// `stand_in`, which logs each call it receives to `log` through `log_variable`.
async fn delegating_with(
    server: &MockServer,
    delegate: Value,
    name: &'static str,
    stand_in: std::path::PathBuf,
    log_variable: &'static str,
    log: &'static str,
) -> TestCodex {
    let call = sse(vec![
        ev_response_created("m1"),
        ev_function_call("call-m1", "delegate", &delegate.to_string()),
        ev_completed("m1"),
    ]);
    let answer = sse(vec![
        ev_response_created("m2"),
        ev_assistant_message("msg-m2", "On it."),
        ev_completed("m2"),
    ]);
    mount_sse_once_match(server, FromTask(false), call).await;
    mount_sse_once_match(server, FromTask(false), answer).await;
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.{name}]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\n\n\
                 [mcp_servers.{name}.env]\n{log_variable} = {:?}\n",
                stand_in.display().to_string(),
                home.join(log).display().to_string(),
            );
            std::fs::write(home.join("config.toml"), config).expect("write config.toml");
        })
        .build_with_auto_env(server)
        .await
        .unwrap();
    test.submit_turn("Do this in the background.")
        .await
        .unwrap();
    test
}

/// The conversation's one delegation record once `done` holds for it.
async fn record_once(folder: &Path, done: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let records = std::fs::read_dir(folder)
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
                .collect::<Vec<_>>();
            if let [record] = records.as_slice()
                && done(record)
            {
                return record.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation got there")
}

/// Waits until the task has asked the model for its first step.
async fn asked(server: &MockServer) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while task_requests(server).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the task asked for its step");
}

/// The calls the model made that reached the driver, by tool and arguments; JT's own check of the
/// driver's grants and its look-up of the task's app are left out.
fn reached_driver(home: &Path) -> Vec<(String, Value)> {
    let calls = std::fs::read_to_string(home.join("driver.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect::<Vec<_>>();
    calls
        .iter()
        .filter(|call| !core_test_support::is_jts_own_driver_call(call))
        .map(|call| {
            (
                call["tool"].as_str().unwrap_or_default().to_string(),
                call["arguments"].clone(),
            )
        })
        .collect()
}

/// The seconds of work a task's receipt counts.
fn work_seconds(record: &Value) -> u64 {
    let message = record["lastMessage"].as_str().unwrap_or_default();
    message
        .split(" steps, ")
        .nth(1)
        .and_then(|rest| rest.split("s of work").next())
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(u64::MAX)
}

async fn control(
    manager: &ExecutorManager,
    id: &str,
    control: UserControl,
    seen: DelegationStatus,
) -> DelegationStatus {
    manager
        .control(id, control, seen, &BTreeMap::new())
        .await
        .unwrap()
        .status
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_takes_effect_before_the_next_step_and_after_the_model_answers() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let note = json!({ "element_token": "note-1" });
    task_steps(
        &server,
        vec![
            // Decided while the user pauses: never sent.
            driver("w1", "click", note.clone()),
            driver("w2", "get_window_state", json!({})),
            driver("w3", "click", note.clone()),
            result("w4", "The newest note is open."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let id = record_once(&delegations, |_| true).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    asked(&server).await;

    let paused = control(&manager, &id, UserControl::Pause, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    // While paused: the click the model decided on never reached the driver, and the task took
    // no further step.
    let while_paused = (
        reached_driver(test.codex_home_path()),
        task_requests(&server).await.len(),
        manager.get(&id).unwrap().status,
    );
    let resumed = control(&manager, &id, UserControl::Resume, DelegationStatus::Paused).await;
    let ended = record_once(&delegations, |record| record["status"] == "idle").await;

    assert_eq!(
        (paused, while_paused, resumed),
        (
            DelegationStatus::Paused,
            // Only the step under way when the user paused.
            (Vec::new(), 1, DelegationStatus::Paused),
            DelegationStatus::Running,
        )
    );
    assert_eq!(
        reached_driver(test.codex_home_path()),
        vec![
            ("get_window_state".to_string(), json!({})),
            ("click".to_string(), note),
        ]
    );
    let refused = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        refused.as_deref().is_some_and(
            |output| output.contains("The user paused the task, so this action was not sent")
        ),
        "{refused:?}"
    );
    // The time it was held paused is not work.
    assert!(
        work_seconds(&ended) < HELD.as_secs(),
        "{}",
        ended["lastMessage"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_requires_a_fresh_observation_before_any_action() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let note = json!({ "element_token": "note-1" });
    task_steps(
        &server,
        vec![
            // A look while paused: it runs, but it is from before the resume.
            driver("w1", "get_window_state", json!({})),
            // A read runs, and is not a look.
            driver("w2", "check_permissions", json!({})),
            // An action before a fresh look: never sent.
            driver("w3", "click", note.clone()),
            driver("w4", "get_window_state", json!({})),
            driver("w5", "click", note.clone()),
            result("w6", "The newest note is open."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let id = record_once(&delegations, |_| true).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    asked(&server).await;

    control(&manager, &id, UserControl::Pause, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    let steps_while_paused = task_requests(&server).await.len();
    control(&manager, &id, UserControl::Resume, DelegationStatus::Paused).await;
    record_once(&delegations, |record| record["status"] == "idle").await;

    assert_eq!(
        (steps_while_paused, reached_driver(test.codex_home_path())),
        (
            1,
            vec![
                ("get_window_state".to_string(), json!({})),
                ("check_permissions".to_string(), json!({})),
                ("get_window_state".to_string(), json!({})),
                ("click".to_string(), note),
            ]
        )
    );
    let requests = task_requests(&server).await;
    let refused = output_of(&requests, "call-w3");
    assert!(
        refused.as_deref().is_some_and(|output| output
            .contains("The task was paused and has resumed, so this action was not sent")),
        "{refused:?}"
    );
    let read = output_of(&requests, "call-w2");
    assert!(
        read.as_deref()
            .is_some_and(|output| !output.contains("not sent")),
        "{read:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_from_the_paused_step_do_not_release_the_pause() {
    skip_if_no_network!();
    for (tool, arguments) in [
        (
            "request_confirmation",
            json!({ "authorization_class": "protected_action", "message": "Delete the note?" }),
        ),
        (
            "computer_use_result",
            json!({ "state": "needs_input", "message": "Sign in to Notes." }),
        ),
    ] {
        let server = start_mock_server().await;
        task_steps(
            &server,
            vec![
                sse(vec![
                    ev_response_created("w1"),
                    ev_function_call("call-w1", tool, &arguments.to_string()),
                    ev_completed("w1"),
                ]),
                driver("w2", "get_window_state", json!({})),
                result("w3", "The newest note is open."),
            ],
        )
        .await;
        let test = delegating(&server).await;
        let delegations = test.codex_home_path().join("delegations");
        let manager = codex_core::executor_manager(test.codex_home_path(), None);
        let id = record_once(&delegations, |_| true).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        asked(&server).await;
        control(&manager, &id, UserControl::Pause, DelegationStatus::Running).await;
        tokio::time::sleep(HELD).await;

        let paused = manager.get(&id).unwrap();
        assert_eq!(
            (
                paused.status,
                paused.pending,
                task_requests(&server).await.len()
            ),
            (DelegationStatus::Paused, Vec::new(), 1),
            "{tool} must not replace the user's pause with a question"
        );
        control(&manager, &id, UserControl::Resume, DelegationStatus::Paused).await;
        // The pause answered nothing: the confirmation is put to the user once they resume.
        if tool == "request_confirmation" {
            let asked = record_once(&delegations, |record| {
                record["pending"][0]["title"] == "Delete the note?"
            })
            .await;
            manager
                .respond(
                    &id,
                    asked["pending"][0]["id"].as_str().unwrap(),
                    "1",
                    /*draft_hash*/ None,
                )
                .unwrap();
        }
        let ended = record_once(&delegations, |record| record["status"] == "idle").await;
        assert!(
            ended["lastMessage"]
                .as_str()
                .unwrap()
                .contains("Receipt: completed;"),
            "{}",
            ended["lastMessage"]
        );
        assert_eq!(
            reached_driver(test.codex_home_path()),
            vec![("get_window_state".to_string(), json!({}))]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_the_pause_dismissed_is_asked_again_on_resume() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let confirm =
        json!({ "authorization_class": "protected_action", "message": "Delete the note?" });
    for body in [
        sse(vec![
            ev_response_created("w1"),
            ev_function_call("call-w1", "request_confirmation", &confirm.to_string()),
            ev_completed("w1"),
        ]),
        driver("w2", "get_window_state", json!({})),
        result("w3", "The note is deleted."),
    ] {
        mount_sse_once_match(&server, FromTask(true), body).await;
    }
    let test = delegating(&server).await;
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let asked = record_once(&delegations, |record| {
        record["pending"][0]["title"] == "Delete the note?"
    })
    .await;
    let id = asked["id"].as_str().unwrap().to_string();

    // The user pauses to think: that is no answer.
    control(&manager, &id, UserControl::Pause, DelegationStatus::Waiting).await;
    tokio::time::sleep(HELD).await;
    control(&manager, &id, UserControl::Resume, DelegationStatus::Paused).await;
    let again = record_once(&delegations, |record| {
        record["pending"][0]["title"] == "Delete the note?"
            && record["pending"][0]["id"] != asked["pending"][0]["id"]
    })
    .await;
    manager
        .respond(
            &id,
            again["pending"][0]["id"].as_str().unwrap(),
            "1",
            /*draft_hash*/ None,
        )
        .unwrap();
    record_once(&delegations, |record| record["status"] == "idle").await;

    let answered = output_of(&task_requests(&server).await, "call-w1").unwrap_or_default();
    assert!(
        answered.contains("approved") && !answered.contains("denied"),
        "{answered}"
    );
}

/// A call of a `browser_use` task's to the browser.
fn browse(id: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "mcp__browser",
            "browser",
            &arguments.to_string(),
        ),
        ev_completed(id),
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_browser_task_may_open_a_new_tab_but_looks_before_acting_in_it() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let click = json!({
        "action": "act",
        "targetId": "t-1",
        "request": { "kind": "click", "ref": "e1" },
    });
    let finish = json!({ "state": "completed", "message": "The shop opens at nine." });
    task_steps(
        &server,
        vec![
            // A read while paused: the task owns no tab yet.
            browse("w1", json!({ "action": "tabs" })),
            // A new tab acts on nothing seen before the pause.
            browse(
                "w2",
                json!({ "action": "open", "url": "https://shop.example" }),
            ),
            // Acting in it still needs a look first.
            browse("w3", click.clone()),
            browse("w4", json!({ "action": "snapshot", "targetId": "t-1" })),
            browse("w5", click),
            sse(vec![
                ev_response_created("w6"),
                ev_function_call("call-w6", "browser_use_result", &finish.to_string()),
                ev_completed("w6"),
            ]),
        ],
    )
    .await;
    let test = delegating_browsing(&server).await;
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let id = record_once(&delegations, |_| true).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    asked(&server).await;

    control(&manager, &id, UserControl::Pause, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    control(&manager, &id, UserControl::Resume, DelegationStatus::Paused).await;
    record_once(&delegations, |record| record["status"] == "idle").await;

    let reached = std::fs::read_to_string(test.codex_home_path().join("browser.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|call| (call["action"].clone(), call["targetId"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        reached,
        vec![
            (json!("tabs"), Value::Null),
            (json!("open"), Value::Null),
            (json!("snapshot"), json!("t-1")),
            (json!("act"), json!("t-1")),
        ]
    );
    let refused = output_of(&task_requests(&server).await, "call-w3");
    assert!(
        refused.as_deref().is_some_and(|output| output
            .contains("The task was paused and has resumed, so this action was not sent")),
        "{refused:?}"
    );
}
