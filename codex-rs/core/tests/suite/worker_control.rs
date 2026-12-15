#![allow(clippy::unwrap_used)]
//! The user takes control of a background agent's target and hands it back: while they hold it
//! the agent pauses before its next action, drops the action it decided on and its time stops;
//! once handed back, it looks at its target again before any input, and never sends the action
//! the take cut off.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use codex_executor::DelegationEvent;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::ExecutorManager;
use codex_executor::Holder;
use codex_executor::RaiseRequest;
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
use tokio::sync::broadcast;
use wiremock::MockServer;

/// How long the model takes to answer the step the user takes control during.
const SLOW_ANSWER: Duration = Duration::from_secs(2);
/// How long the user keeps control.
const HELD: Duration = Duration::from_secs(4);
/// What the task's model reads for an action dropped while the user held control.
const DROPPED: &str = "The user paused the task, so this action was not sent";
/// What it reads for an action before its first look after the hand back.
const UNSEEN: &str = "The task was paused and has resumed, so this action was not sent";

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

/// The task's steps: the first answered slowly, so the user can take control while the model
/// decides.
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
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n",
                stand_in.display().to_string(),
                home.join("driver.log").display().to_string(),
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
) -> DelegationRecord {
    manager
        .control(id, control, seen, &BTreeMap::new())
        .await
        .unwrap()
}

/// The task's record once `done` holds for it, from the changes announced after `events` was
/// taken.
async fn announced(
    events: &mut broadcast::Receiver<DelegationEvent>,
    done: impl Fn(&DelegationRecord) -> bool,
) -> DelegationRecord {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await
                && done(&record)
            {
                return *record;
            }
        }
    })
    .await
    .expect("the change was announced")
}

/// The conversation's task, once it has asked the model for its first step.
async fn started(test: &TestCodex, server: &MockServer) -> (ExecutorManager, String) {
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let id = record_once(&delegations, |_| true).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    asked(server).await;
    (manager, id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_control_pauses_before_the_next_action_and_drops_a_decided_one() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let note = json!({ "element_token": "note-1" });
    task_steps(
        &server,
        vec![
            // Decided while the user takes control: never sent.
            driver("w1", "click", note.clone()),
            driver("w2", "get_window_state", json!({})),
            result("w3", "The newest note is open."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let (manager, id) = started(&test, &server).await;
    let raised = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&raised);
    manager.set_raiser(Arc::new(move |request: RaiseRequest| {
        seen.lock().unwrap().push(request);
        Box::pin(async { Ok(()) })
    }));

    let taken = control(&manager, &id, UserControl::Take, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    // While the user holds control: the click the model decided on never reached the driver,
    // and the task took no further step.
    let held = manager.get(&id).unwrap();
    let while_held = (
        reached_driver(test.codex_home_path()),
        task_requests(&server).await.len(),
        held.status,
        held.holder,
    );
    let handed_back = control(
        &manager,
        &id,
        UserControl::Release,
        DelegationStatus::Paused,
    )
    .await;
    record_once(&test.codex_home_path().join("delegations"), |record| {
        record["status"] == "idle"
    })
    .await;

    assert_eq!(
        ((taken.status, taken.holder), while_held, handed_back.holder),
        (
            (DelegationStatus::Paused, Holder::User),
            // Only the step under way when the user took control.
            (Vec::new(), 1, DelegationStatus::Paused, Holder::User),
            Holder::Agent,
        )
    );
    let raised = raised.lock().unwrap().clone();
    assert_eq!(
        raised
            .iter()
            .map(|request| (request.executor.as_str(), request.app.as_deref()))
            .collect::<Vec<_>>(),
        vec![("computer_use", Some("Notes"))],
        "the take, and only the take, brings the task's app forward"
    );
    let dropped = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        dropped
            .as_deref()
            .is_some_and(|output| output.contains(DROPPED)),
        "{dropped:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hand_back_requires_a_fresh_observation_before_input() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let note = json!({ "element_token": "note-1" });
    task_steps(
        &server,
        vec![
            // A look while the user holds control: the agent may still observe, but what it saw
            // is from before the hand back.
            driver("w1", "get_window_state", json!({})),
            // Input before a fresh look: never sent.
            driver("w2", "click", note.clone()),
            driver("w3", "get_window_state", json!({})),
            driver("w4", "click", note.clone()),
            result("w5", "The newest note is open."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let (manager, id) = started(&test, &server).await;

    control(&manager, &id, UserControl::Take, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    let steps_while_held = task_requests(&server).await.len();
    let mut events = manager.subscribe();
    control(
        &manager,
        &id,
        UserControl::Release,
        DelegationStatus::Paused,
    )
    .await;
    // Handed back, the earlier observations are stale until the agent looks again.
    let stale = announced(&mut events, |record| {
        record.holder == Holder::Agent && record.resume_observation_required
    })
    .await;
    let looked = announced(&mut events, |record| !record.resume_observation_required).await;
    record_once(&test.codex_home_path().join("delegations"), |record| {
        record["status"] == "idle"
    })
    .await;

    assert_eq!(
        (
            steps_while_held,
            stale.status,
            looked.holder,
            reached_driver(test.codex_home_path())
        ),
        (
            1,
            DelegationStatus::Running,
            Holder::Agent,
            vec![
                ("get_window_state".to_string(), json!({})),
                ("get_window_state".to_string(), json!({})),
                ("click".to_string(), note),
            ]
        )
    );
    let refused = output_of(&task_requests(&server).await, "call-w2");
    assert!(
        refused
            .as_deref()
            .is_some_and(|output| output.contains(UNSEEN)),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_cut_off_by_take_control_is_never_sent_after_hand_back() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let delete = json!({ "element_token": "delete-note" });
    task_steps(
        &server,
        vec![
            // Cut off by the take.
            driver("w1", "click", delete.clone()),
            driver("w2", "get_window_state", json!({})),
            result("w3", "The note is still there; nothing was deleted."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let (manager, id) = started(&test, &server).await;

    control(&manager, &id, UserControl::Take, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    control(
        &manager,
        &id,
        UserControl::Release,
        DelegationStatus::Paused,
    )
    .await;
    let ended = record_once(&test.codex_home_path().join("delegations"), |record| {
        record["status"] == "idle"
    })
    .await;

    // Neither the hand back nor the task's end sends the click again.
    assert_eq!(
        reached_driver(test.codex_home_path()),
        vec![("get_window_state".to_string(), json!({}))]
    );
    assert!(
        ended["lastMessage"]
            .as_str()
            .unwrap()
            .contains("Receipt: completed;"),
        "{}",
        ended["lastMessage"]
    );
    let dropped = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        dropped
            .as_deref()
            .is_some_and(|output| output.contains(DROPPED)),
        "{dropped:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_under_the_users_control_is_outside_the_budget() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    task_steps(
        &server,
        vec![
            driver("w1", "get_window_state", json!({})),
            result("w2", "The newest note is open."),
        ],
    )
    .await;
    let test = delegating(&server).await;
    let (manager, id) = started(&test, &server).await;

    control(&manager, &id, UserControl::Take, DelegationStatus::Running).await;
    tokio::time::sleep(HELD).await;
    control(
        &manager,
        &id,
        UserControl::Release,
        DelegationStatus::Paused,
    )
    .await;
    let ended = record_once(&test.codex_home_path().join("delegations"), |record| {
        record["status"] == "idle"
    })
    .await;

    assert!(
        work_seconds(&ended) < HELD.as_secs(),
        "{}",
        ended["lastMessage"]
    );
    assert_eq!(ended["holder"], json!("agent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_at_the_driver_when_the_user_takes_control_completes() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    // The driver takes 1.5 s to answer the click; the user takes control meanwhile.
    let click = json!({ "element_token": "note-1", "sleep_ms": 1500 });
    for body in [
        driver("w1", "click", click.clone()),
        driver("w2", "get_window_state", json!({})),
        result("w3", "The newest note is open."),
    ] {
        mount_sse_once_match(&server, FromTask(true), body).await;
    }
    let test = delegating(&server).await;
    let (manager, id) = started(&test, &server).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while !reached_driver(test.codex_home_path())
            .iter()
            .any(|(tool, _)| tool == "click")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the click reached the driver");

    let taken = control(&manager, &id, UserControl::Take, DelegationStatus::Running).await;
    // The click the driver had completes, and its outcome is kept.
    let completed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let journal = manager.journal(&id).unwrap();
            if let Some(action) = journal
                .actions
                .iter()
                .find(|action| action.id == "call-w1")
                .filter(|action| action.outcome != codex_executor::ActionOutcome::Running)
            {
                return action.outcome;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the click's outcome");
    tokio::time::sleep(Duration::from_secs(1)).await;
    // While the user holds control the task takes no further step.
    let while_held = (
        reached_driver(test.codex_home_path()),
        task_requests(&server).await.len(),
        manager.get(&id).unwrap().holder,
    );
    control(
        &manager,
        &id,
        UserControl::Release,
        DelegationStatus::Paused,
    )
    .await;
    let ended = record_once(&test.codex_home_path().join("delegations"), |record| {
        record["status"] == "idle"
    })
    .await;

    assert_eq!(
        (taken.holder, completed, while_held),
        (
            Holder::User,
            codex_executor::ActionOutcome::Succeeded,
            (vec![("click".to_string(), click.clone())], 1, Holder::User,),
        )
    );
    // The click was sent once, and the task's model read its result.
    assert_eq!(
        (
            reached_driver(test.codex_home_path()),
            output_of(&task_requests(&server).await, "call-w1")
                .is_some_and(|output| output.contains("Clicked.")),
        ),
        (
            vec![
                ("click".to_string(), click),
                ("get_window_state".to_string(), json!({})),
            ],
            true,
        )
    );
    assert!(
        ended["lastMessage"]
            .as_str()
            .unwrap()
            .contains("actions 1 succeeded, 0 failed, 0 unknown."),
        "{}",
        ended["lastMessage"]
    );
}
