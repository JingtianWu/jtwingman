#![allow(clippy::unwrap_used)]
//! A `computer_use` task, scheduled or not, takes no step while the Mac is locked or showing the
//! screen saver: JT.app's driver would send its input to the lock screen, so it refuses. The task
//! waits as a hand-off that reaches the user as waiting news, and continuing checks the lock
//! again. The lock state here is the seam's, never the real Mac's.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_core::ScheduledRun;
use codex_core::ScheduledTask;
use codex_core::config::Config;
use codex_executor::ActionOutcome;
use codex_executor::Authority;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::PendingInteraction;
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
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use wiremock::MockServer;

const WAIT: Duration = Duration::from_secs(30);

/// The hand-off of a task that would start while the Mac is locked.
const LOCKED_AT_START: &str = "The Mac is locked or showing the screen saver, so the desktop \
     cannot be used and the task has not started; nothing changed. Unlock the Mac, then \
     continue.";

/// The hand-off of a task under way whose next turn would come while the Mac is locked.
const LOCKED_UNDER_WAY: &str = "The Mac is locked or showing the screen saver, so the desktop \
     cannot be used and the task took no further step. Unlock the Mac, then continue.";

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
        "jt_app_driver_locked_test"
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

/// JT.app open with its driver named, and the Mac's lock as the test sets it; both are the
/// process's, so when the test ends, also when it fails, JT.app closes and the Mac reads
/// unlocked again, as the test support sets it for every test.
struct Desktop {
    owner: u64,
}

impl Desktop {
    fn open(owner: u64, folder: &Path, locked: bool) -> Self {
        codex_core::desktop_driver::set_screen_locked(Some(locked));
        codex_core::desktop_driver::attach(
            owner,
            codex_core::desktop_driver::Host {
                bundle_id: "com.jtwingman.jt".to_string(),
                pid: std::process::id(),
            },
            Some(folder.join("driver.sock").display().to_string()),
        );
        Self { owner }
    }

    fn lock(&self, locked: bool) {
        codex_core::desktop_driver::set_screen_locked(Some(locked));
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        codex_core::desktop_driver::detach(self.owner);
        codex_core::desktop_driver::set_screen_locked(Some(false));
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

async fn task_steps(server: &MockServer, steps: Vec<String>) {
    for body in steps {
        mount_sse_once_match(server, FromTask(true), body).await;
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

/// A conversation whose `computer_use` tasks drive JT.app's driver, the stand-in started with
/// `driver_env`, with the inbox fed as the app-server feeds it.
async fn conversation(server: &MockServer, driver_env: Value) -> TestCodex {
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
    test
}

/// A conversation that hands Notes to `computer_use` in a turn of the user's.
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
    let test = conversation(server, driver_env).await;
    test.submit_turn("Do this in the background.")
        .await
        .unwrap();
    test
}

/// Starts a run of a scheduled Notes task, as JT's schedules do when it falls due.
async fn scheduled_run(test: &TestCodex) -> String {
    let task = ScheduledTask {
        instruction: "Open Notes and make a note saying test.".to_string(),
        executor: "computer_use".to_string(),
        app: Some("Notes".to_string()),
        browser: None,
        cwd: test.cwd_path().to_path_buf(),
        attachments: Vec::new(),
        conversation_id: test.session_configured.thread_id.to_string(),
        authority: Authority::AskUser,
        goal: None,
    };
    let run = ScheduledRun {
        schedule_id: "sched-notes".to_string(),
        name: "today at 3".to_string(),
        due_at: "2026-10-27 15:00 EDT".to_string(),
        late: false,
    };
    codex_core::start_work(&test.thread_manager, &test.config, task.work(&run).unwrap())
        .await
        .unwrap()
        .id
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

/// The task's waiting news, once it waits.
async fn waiting_news(test: &TestCodex) -> InboxItem {
    item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delegation_id.is_some() && !item.resolved
    })
    .await
}

/// The record of task `id` once it satisfies `ready`.
async fn record_when(
    test: &TestCodex,
    id: &str,
    ready: impl Fn(&DelegationRecord) -> bool,
) -> DelegationRecord {
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    tokio::time::timeout(WAIT, async {
        loop {
            let record = manager.get(id).unwrap();
            if ready(&record) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the task's record")
}

/// The question task `id` asks once it asks one other than `answered`.
async fn question_after(
    test: &TestCodex,
    id: &str,
    answered: Option<&PendingInteraction>,
) -> PendingInteraction {
    record_when(test, id, |record| {
        record
            .pending
            .first()
            .is_some_and(|next| answered.is_none_or(|answered| next.id != answered.id))
    })
    .await
    .pending
    .remove(0)
}

/// JT's handle for a hand-off's first option, "continue".
const CONTINUE: &str = "1";
/// JT's handle for a hand-off's second option, "stop".
const STOP: &str = "2";

/// Answers `question` with the option whose handle JT shows is `handle`.
fn answer(test: &TestCodex, id: &str, question: &PendingInteraction, handle: &str) {
    codex_core::executor_manager(test.codex_home_path(), None)
        .respond(id, &question.id, handle, /*draft_hash*/ None)
        .unwrap();
}

fn options(question: &PendingInteraction) -> Vec<(String, String)> {
    question
        .options
        .iter()
        .map(|option| (option.id.clone(), option.kind.clone()))
        .collect()
}

/// Every call that reached the driver, the task's check of its grants included.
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
async fn a_scheduled_desktop_task_on_a_locked_mac_takes_no_step() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![result("w1", "completed", "The note is made.")],
    )
    .await;
    let _desktop = Desktop::open(0x1A_0001, folder.path(), /*locked*/ true);
    let test = conversation(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;

    let id = scheduled_run(&test).await;
    let question = question_after(&test, &id, None).await;
    let record = codex_core::executor_manager(test.codex_home_path(), None)
        .get(&id)
        .unwrap();

    assert_eq!(
        (
            record.status,
            question.title.as_deref(),
            task_requests(&server).await.len(),
            driver_log(&log),
        ),
        (
            DelegationStatus::Waiting,
            Some(LOCKED_AT_START),
            // The task asked its model nothing and sent nothing to the driver.
            0,
            Vec::<Value>::new(),
        )
    );
    assert!(
        record
            .call_arguments
            .as_deref()
            .is_some_and(|arguments| arguments.contains("sched-notes")),
        "{:?}",
        record.call_arguments
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn a_locked_mac_hands_off_and_continue_checks_again() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![
            driver("w1", "get_window_state", json!({})),
            result("w2", "completed", "The newest note is sent."),
        ],
    )
    .await;
    let desktop = Desktop::open(0x1A_0002, folder.path(), /*locked*/ true);
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;
    let id = waiting_news(&test).await.delegation_id.unwrap();
    let question = question_after(&test, &id, None).await;
    assert_eq!(
        (question.title.as_deref(), options(&question)),
        (
            Some(LOCKED_AT_START),
            vec![
                ("continue".to_string(), "allow_once".to_string()),
                ("stop".to_string(), "reject_once".to_string()),
            ],
        )
    );

    // Continuing while the Mac is still locked asks again without starting the task.
    answer(&test, &id, &question, CONTINUE);
    let question = question_after(&test, &id, Some(&question)).await;
    assert_eq!(
        (
            question.title.as_deref(),
            task_requests(&server).await.len(),
            driver_log(&log),
        ),
        (Some(LOCKED_AT_START), 0, Vec::<Value>::new())
    );

    // Unlocked, continuing starts it.
    desktop.lock(false);
    answer(&test, &id, &question, CONTINUE);
    let record = record_when(&test, &id, |record| {
        record.status == DelegationStatus::Idle && record.pending.is_empty()
    })
    .await;

    assert_eq!(
        (
            task_requests(&server).await.len(),
            reached_driver(&log),
            record
                .last_message
                .as_deref()
                .is_some_and(|message| message.starts_with("The newest note is sent.")),
        ),
        (2, vec!["get_window_state".to_string()], true)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn the_lock_is_checked_again_before_each_turn() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![
            result("w1", "needs_input", "Which note should I send?"),
            result("w2", "completed", "The newest note is sent."),
        ],
    )
    .await;
    let desktop = Desktop::open(0x1A_0003, folder.path(), /*locked*/ false);
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;
    let id = waiting_news(&test).await.delegation_id.unwrap();
    let asked = question_after(&test, &id, None).await;
    assert_eq!(
        (asked.title.as_deref(), task_requests(&server).await.len()),
        (Some("Which note should I send?"), 1)
    );

    // The Mac locks while the task waits for the user; their answer finds it locked.
    desktop.lock(true);
    answer(&test, &id, &asked, CONTINUE);
    let locked = question_after(&test, &id, Some(&asked)).await;
    assert_eq!(
        (locked.title.as_deref(), task_requests(&server).await.len()),
        (Some(LOCKED_UNDER_WAY), 1)
    );

    // Unlocked, continuing takes the turn the user's answer was for.
    desktop.lock(false);
    answer(&test, &id, &locked, CONTINUE);
    record_when(&test, &id, |record| {
        record.status == DelegationStatus::Idle && record.pending.is_empty()
    })
    .await;
    let requests = task_requests(&server).await;

    assert_eq!(
        (
            requests.len(),
            requests.last().is_some_and(|request| request
                .to_string()
                .contains("The user has done what was asked and wants the task to go on.")),
            reached_driver(&log),
        ),
        (2, true, Vec::<String>::new())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn stop_ends_a_task_waiting_for_an_unlock() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![result("w1", "completed", "The newest note is sent.")],
    )
    .await;
    let _desktop = Desktop::open(0x1A_0004, folder.path(), /*locked*/ true);
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;
    let id = waiting_news(&test).await.delegation_id.unwrap();
    let question = question_after(&test, &id, None).await;

    answer(&test, &id, &question, STOP);
    let record = record_when(&test, &id, |record| {
        record.status == DelegationStatus::Idle && record.pending.is_empty()
    })
    .await;

    assert_eq!(
        (
            record
                .last_message
                .as_deref()
                .is_some_and(|message| message.starts_with(LOCKED_AT_START)),
            task_requests(&server).await.len(),
            driver_log(&log),
        ),
        (true, 0, Vec::<Value>::new())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn the_wait_is_waiting_news_in_the_inbox() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![result("w1", "completed", "The newest note is sent.")],
    )
    .await;
    let desktop = Desktop::open(0x1A_0005, folder.path(), /*locked*/ true);
    let test = delegating(
        &server,
        json!({ "STAND_IN_DRIVER_LOG": log.display().to_string() }),
    )
    .await;

    let news = waiting_news(&test).await;
    let id = news.delegation_id.clone().unwrap();
    assert_eq!(
        (news.title.as_str(), news.resolved),
        ("computer_use waits for you", false)
    );
    assert!(news.body.contains("The Mac is locked"), "{}", news.body);

    // The task goes on once the Mac is unlocked: its waiting news is resolved.
    let question = question_after(&test, &id, None).await;
    desktop.lock(false);
    answer(&test, &id, &question, CONTINUE);
    let resolved = item_when(test.codex_home_path(), |item| {
        item.id == news.id && item.resolved
    })
    .await;
    assert_eq!(resolved.kind, ItemKind::Waiting);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[serial_test::serial(jt_app_driver)]
async fn an_action_refused_for_the_lock_reads_failed() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let folder = TempDir::new().unwrap();
    let log = folder.path().join("driver.log");
    task_steps(
        &server,
        vec![
            // The Mac locks after the task started: the driver refuses the click.
            driver("w1", "click", json!({ "element_token": "send" })),
            result(
                "w2",
                "needs_input",
                "The Mac is locked; unlock it and tell me to go on.",
            ),
        ],
    )
    .await;
    let _desktop = Desktop::open(0x1A_0006, folder.path(), /*locked*/ false);
    let test = delegating(
        &server,
        json!({
            "STAND_IN_DRIVER_LOG": log.display().to_string(),
            "STAND_IN_DRIVER_LOCKED_ON": "click",
        }),
    )
    .await;
    let id = waiting_news(&test).await.delegation_id.unwrap();

    assert_eq!(
        (reached_driver(&log), outcomes(&test, &id)),
        (
            vec!["click".to_string()],
            vec![(Some("click".to_string()), ActionOutcome::Failed)],
        )
    );
    let refused = output_of(&task_requests(&server).await, "call-w1");
    assert!(
        refused
            .as_deref()
            .is_some_and(|output| output.contains("screen_locked")
                && output.contains("Wake and unlock the Mac")),
        "{refused:?}"
    );
}
