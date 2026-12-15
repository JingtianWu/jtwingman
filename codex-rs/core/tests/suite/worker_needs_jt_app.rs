#![allow(clippy::unwrap_used)]
//! A `computer_use` task's desktop driver runs in JT.app, and the backend reaches it only while
//! the JT.app that named it stays attached: with JT.app closed a driver action is refused before
//! it is sent, one cut off when JT.app goes has an unknown outcome and is never replayed, and
//! either way the news waits in the inbox.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_core::config::Config;
use codex_executor::ActionOutcome;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpServerContribution;
use codex_extension_api::McpServerContributionContext;
use codex_extension_api::McpServerContributor;
use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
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
use tempfile::TempDir;
use wiremock::MockServer;

/// JT's handle for a hand-off's first option, "continue".
const CONTINUE: &str = "1";
/// JT's handle for a confirmation's first option, "Approve once".
const APPROVE_ONCE: &str = "1";

/// How long the model takes to answer the task's first step.
const SLOW_ANSWER: Duration = Duration::from_secs(2);
const WAIT: Duration = Duration::from_secs(30);

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// JT.app's driver as the backend's `cua` extension offers it, with the stand-in in its
/// place: a `computer_use` task gets it only while a JT.app has named a driver.
struct JtAppDriver {
    stand_in: PathBuf,
    env: Value,
}

impl McpServerContributor<Config> for JtAppDriver {
    fn id(&self) -> &'static str {
        "jt_app_driver_test"
    }

    fn contribute<'a>(
        &'a self,
        context: McpServerContributionContext<'a, Config>,
    ) -> ExtensionFuture<'a, Vec<McpServerContribution>> {
        Box::pin(async move {
            if context.session_source()
                != Some(&SessionSource::Internal(InternalSessionSource::ComputerUse))
                || codex_core::desktop_driver::socket().is_none()
            {
                return Vec::new();
            }
            let config = serde_json::from_value(json!({
                "command": "python3",
                "args": ["-I", self.stand_in.display().to_string()],
                "env": self.env,
                "startup_timeout_sec": 10,
            }))
            .expect("the stand-in driver's config");
            vec![McpServerContribution::Set {
                name: "cua_driver".to_string(),
                config: Box::new(config),
            }]
        })
    }
}

fn result(id: &str, state: &str, message: &str) -> String {
    let arguments = json!({ "state": state, "message": message });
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

/// The task's steps, the first answered slowly.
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

/// A conversation that hands Notes to `computer_use`, whose driver is JT.app's, with the inbox
/// fed as the app-server feeds it.
async fn delegating(server: &MockServer, driver_env: Value) -> TestCodex {
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Send the newest note.",
    });
    mount_sse_once_match(
        server,
        FromTask(false),
        sse(vec![
            ev_response_created("m1"),
            ev_function_call("call-m1", "delegate", &delegate.to_string()),
            ev_completed("m1"),
        ]),
    )
    .await;
    mount_sse_once_match(
        server,
        FromTask(false),
        sse(vec![
            ev_response_created("m2"),
            ev_assistant_message("msg-m2", "On it."),
            ev_completed("m2"),
        ]),
    )
    .await;
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.mcp_server_contributor(Arc::new(JtAppDriver {
        stand_in: codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py")
            .unwrap(),
        env: driver_env,
    }));
    let test = test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .build_with_auto_env(server)
        .await
        .unwrap();
    let home = test.codex_home_path();
    codex_core::feed_inbox(home, &codex_core::executor_manager(home, /*adapters*/ None));
    test.submit_turn("Do this in the background.")
        .await
        .unwrap();
    test
}

/// The conversation's one delegation's id, once the task has asked for its first step.
async fn started(test: &TestCodex, server: &MockServer) -> String {
    let id = tokio::time::timeout(WAIT, async {
        loop {
            let manager = codex_core::executor_manager(test.codex_home_path(), None);
            if let Some(record) = manager
                .list()
                .ok()
                .and_then(|records| records.into_iter().next())
            {
                return record.id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation started");
    tokio::time::timeout(WAIT, async {
        while task_requests(server).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the task asked for its step");
    id
}

/// The data folder's inbox item that satisfies `ready`, once there is one.
async fn item_when(home: &Path, ready: impl Fn(&InboxItem) -> bool) -> InboxItem {
    let inbox = Inbox::open(home.join("inbox"));
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(item) = inbox.list().unwrap().into_iter().find(&ready) {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the inbox item")
}

/// Every call the stand-in driver received, in order, unfiltered.
fn driver_log(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

/// The task's own steps that reached the driver, by tool: JT's own check of the driver's grants
/// and its lookup of the task's app among the driver's apps are left out.
fn reached_driver(log: &Path) -> Vec<String> {
    driver_log(log)
        .into_iter()
        .filter(|call| !core_test_support::is_jts_own_driver_call(call))
        .map(|call| call["tool"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// How the task's journal says its actions came out.
fn outcomes(test: &TestCodex, id: &str) -> Vec<(Option<String>, ActionOutcome)> {
    codex_core::executor_manager(test.codex_home_path(), None)
        .journal(id)
        .unwrap()
        .actions
        .into_iter()
        .map(|action| (action.title, action.outcome))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn a_task_started_with_jt_app_closed_waits_for_it_without_asking_its_model() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![result("w1", "completed", "The newest note is sent.")],
    )
    .await;
    // No JT.app has named a driver, and the conversation's settings name none.
    assert_eq!(codex_core::desktop_driver::socket(), None);
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;

    let waiting = item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delegation_id.is_some()
    })
    .await;
    let record = codex_core::executor_manager(test.codex_home_path(), None)
        .get(waiting.delegation_id.as_deref().unwrap())
        .unwrap();

    assert_eq!(
        (
            task_requests(&server).await.len(),
            reached_driver(&log),
            waiting.title.as_str(),
            record
                .pending
                .iter()
                .map(|interaction| interaction.title.clone())
                .collect::<Vec<_>>(),
        ),
        (
            // The task asked its model nothing.
            0,
            Vec::<String>::new(),
            "computer_use waits for you",
            vec![Some(
                "JT.app is closed, so the desktop driver it runs is out of reach and the task \
                 has not started; nothing changed. Open JT.app, then continue or retry the task."
                    .to_string()
            )],
        )
    );
    assert!(
        waiting.body.contains("JT.app is closed"),
        "{}",
        waiting.body
    );
    // While JT.app is closed nothing at all reaches the driver, not even JT's own lookups.
    assert_eq!(driver_log(&log), Vec::<Value>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn continuing_after_jt_app_opens_checks_its_grants_and_uses_its_driver() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    let owner = 0xB6_0004;
    task_steps(
        &server,
        vec![
            driver("w1", "get_window_state", json!({})),
            result("w2", "completed", "The note is open."),
        ],
    )
    .await;
    assert_eq!(codex_core::desktop_driver::socket(), None);
    let test = delegating(
        &server,
        json!({
            "STAND_IN_DRIVER_LOG": log.display().to_string(),
            "STAND_IN_DRIVER_GRANTS": "none,all",
        }),
    )
    .await;
    let waiting = item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delegation_id.is_some()
    })
    .await;
    let id = waiting.delegation_id.unwrap();
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let question = manager.get(&id).unwrap().pending.remove(0);

    // Continuing while JT.app is still closed asks again without starting the task.
    manager
        .respond(&id, &question.id, CONTINUE, /*draft_hash*/ None)
        .unwrap();
    let question = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(next) = manager.get(&id).unwrap().pending.into_iter().next()
                && next.id != question.id
            {
                break next;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the closed-app hand-off is checked again");
    assert_eq!(task_requests(&server).await.len(), 0);
    // While JT.app is closed nothing at all reaches the driver, not even JT's own lookups.
    assert_eq!(driver_log(&log), Vec::<Value>::new());

    codex_core::desktop_driver::attach(
        owner,
        jt_app(),
        Some(folder.path().join("driver.sock").display().to_string()),
    );
    manager
        .respond(&id, &question.id, CONTINUE, /*draft_hash*/ None)
        .unwrap();
    item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting
            && item.delegation_id.as_deref() == Some(id.as_str())
            && item.body.contains("Accessibility and Screen Recording")
    })
    .await;
    assert_eq!(task_requests(&server).await.len(), 0);

    let question = manager.get(&id).unwrap().pending.remove(0);
    manager
        .respond(&id, &question.id, CONTINUE, /*draft_hash*/ None)
        .unwrap();
    item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Finished && item.delegation_id.as_deref() == Some(id.as_str())
    })
    .await;
    codex_core::desktop_driver::detach(owner);
    assert_eq!(reached_driver(&log), vec!["get_window_state".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn a_driver_action_with_jt_app_closed_is_refused_before_it_is_sent_and_reported() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    let owner = 0xB6_0001;
    task_steps(
        &server,
        vec![
            // Decided while JT.app closes: never sent.
            driver("w1", "click", json!({ "element_token": "send" })),
            result(
                "w2",
                "needs_input",
                "JT.app is closed; open it and tell me to go on.",
            ),
        ],
    )
    .await;
    codex_core::desktop_driver::attach(
        owner,
        jt_app(),
        Some(folder.path().join("driver.sock").display().to_string()),
    );
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;
    let id = started(&test, &server).await;

    // JT.app quits while the model decides.
    codex_core::desktop_driver::detach(owner);
    let waiting = item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delegation_id.as_deref() == Some(id.as_str())
    })
    .await;

    assert_eq!(
        (
            reached_driver(&log),
            outcomes(&test, &id),
            waiting.title.as_str()
        ),
        (
            Vec::<String>::new(),
            vec![(Some("click".to_string()), ActionOutcome::Failed)],
            "computer_use waits for you",
        )
    );
    let refused = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        refused
            .as_deref()
            .is_some_and(|output| output.contains("JT.app is closed")
                && output.contains("this was not sent")),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn an_approved_action_is_not_sent_if_jt_app_closed_during_confirmation() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    let owner = 0xB6_0003;
    task_steps(
        &server,
        vec![
            driver("w1", "type_text", json!({ "text": "Send this note\n" })),
            result(
                "w2",
                "needs_input",
                "JT.app is closed; open it to continue.",
            ),
        ],
    )
    .await;
    codex_core::desktop_driver::attach(
        owner,
        jt_app(),
        Some(folder.path().join("driver.sock").display().to_string()),
    );
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;
    let id = started(&test, &server).await;
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let approval = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(pending) = manager.get(&id).unwrap().pending.into_iter().next() {
                break pending;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the typed line waits for confirmation");

    codex_core::desktop_driver::detach(owner);
    manager
        .respond(&id, &approval.id, APPROVE_ONCE, /*draft_hash*/ None)
        .unwrap();
    item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting
            && item.delegation_id.as_deref() == Some(id.as_str())
            && item.body.contains("JT.app is closed")
    })
    .await;

    assert_eq!(
        (reached_driver(&log), outcomes(&test, &id)),
        (
            Vec::<String>::new(),
            vec![(Some("type_text".to_string()), ActionOutcome::Failed)],
        )
    );
    let refused = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        refused
            .as_deref()
            .is_some_and(|output| output.contains("this was not sent")),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn a_driver_action_cut_off_when_jt_app_goes_is_unknown_and_never_replayed() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    let owner = 0xB6_0002;
    task_steps(
        &server,
        vec![
            // Under way when JT.app goes, its driver with it.
            driver(
                "w1",
                "click",
                json!({ "element_token": "send", "sleep_ms": 1500 }),
            ),
            result(
                "w2",
                "needs_input",
                "JT.app closed mid-click; open it and I will look before going on.",
            ),
        ],
    )
    .await;
    codex_core::desktop_driver::attach(
        owner,
        jt_app(),
        Some(folder.path().join("driver.sock").display().to_string()),
    );
    let test = delegating(
        &server,
        json!({
            "STAND_IN_DRIVER_LOG": log.display().to_string(),
            "STAND_IN_DRIVER_EXIT_ON": "click",
        }),
    )
    .await;
    let id = started(&test, &server).await;
    tokio::time::timeout(WAIT, async {
        while reached_driver(&log).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the click reached the driver");

    // JT.app quits while the click is under way.
    codex_core::desktop_driver::detach(owner);
    item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delegation_id.as_deref() == Some(id.as_str())
    })
    .await;

    assert_eq!(
        (reached_driver(&log), outcomes(&test, &id)),
        (
            // Sent once, and never again.
            vec!["click".to_string()],
            vec![(Some("click".to_string()), ActionOutcome::Unknown)],
        )
    );
    let cut_off = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        cut_off
            .as_deref()
            .is_some_and(|output| output.contains("Outcome unknown:")
                && output.contains("JT.app closed")
                && output.contains("Do not repeat it")),
        "{cut_off:?}"
    );
}

/// JT.app as it names itself on attaching: no app the stand-in driver lists.
fn jt_app() -> codex_core::desktop_driver::Host {
    codex_core::desktop_driver::Host {
        bundle_id: "com.jtwingman.jt".to_string(),
        pid: std::process::id(),
    }
}
