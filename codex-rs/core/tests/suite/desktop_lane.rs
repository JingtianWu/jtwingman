#![allow(clippy::unwrap_used)]
//! One gatekeeper in front of the desktop: two `computer_use` tasks never drive the user's apps
//! at once. The second waits its turn and says where it stands; a task waiting for the user lets
//! the next one act.

use std::time::Duration;

use codex_agent_tools::TaskId;
use codex_agent_tools::lane::DesktopLane;
use codex_agent_tools::lane::LaneHold;
use codex_agent_tools::lane::LaneTask;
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
use wiremock::ResponseTemplate;

/// How long a task's model takes over a step answered slowly: the desktop stays with the task
/// that long.
const SLOW_ANSWER: Duration = Duration::from_secs(2);

/// Requests from the task on `app` (`Some`), or from the conversation (`None`): only a task
/// offers its result tool, and its input names its application.
struct From(Option<&'static str>);

impl wiremock::Match for From {
    fn matches(&self, request: &wiremock::Request) -> bool {
        let body = String::from_utf8_lossy(&request.body);
        let task = body.contains("_use_result\"");
        match self.0 {
            Some(app) => task && body.contains(&format!("Application: {app}")),
            None => !task,
        }
    }
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(&format!("call-{id}"), name, &arguments.to_string()),
        ev_completed(id),
    ])
}

fn answer(id: &str, text: &str) -> String {
    sse(vec![
        ev_response_created(id),
        ev_assistant_message(&format!("msg-{id}"), text),
        ev_completed(id),
    ])
}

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

/// A task's steps on `app`: two clicks that take a while, a look, and its result.
fn clicks_then_done(app: &'static str, tag: &str) -> Vec<String> {
    vec![
        driver(
            &format!("{tag}1"),
            "click",
            json!({"element_token": format!("{tag}-1"), "sleep_ms": 300}),
        ),
        driver(
            &format!("{tag}2"),
            "click",
            json!({"element_token": format!("{tag}-2"), "sleep_ms": 300}),
        ),
        driver(&format!("{tag}3"), "get_window_state", json!({})),
        call(
            &format!("{tag}4"),
            "computer_use_result",
            json!({"state": "completed", "message": format!("Done in {app}.")}),
        ),
    ]
}

/// The data folder's conversation, whose model answers with `conversation` in turn, and whose
/// tasks' models answer with their steps by application. The stand-in driver answers for all.
async fn conversation(
    tasks: Vec<(&'static str, Vec<String>)>,
    conversation: Vec<String>,
) -> (MockServer, TestCodex) {
    let tasks = tasks
        .into_iter()
        .map(|(app, steps)| (app, steps.into_iter().map(sse_response).collect()))
        .collect();
    answered(tasks, conversation).await
}

/// As `conversation`, with the tasks' steps as the model's responses.
async fn answered(
    tasks: Vec<(&'static str, Vec<ResponseTemplate>)>,
    conversation: Vec<String>,
) -> (MockServer, TestCodex) {
    let server = start_mock_server().await;
    for (app, steps) in tasks {
        for response in steps {
            mount_response_once_match(&server, From(Some(app)), response).await;
        }
    }
    for body in conversation {
        mount_sse_once_match(&server, From(None), body).await;
    }
    let driver =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\ntool_timeout_sec = 1\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n\
                 STAND_IN_DRIVER_GRANTS = \"all\"\n",
                driver.display().to_string(),
                home.join("driver.log").display().to_string(),
            );
            std::fs::write(home.join("config.toml"), config).unwrap();
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    (server, test)
}

/// Slow thinking's call that delegates tidying `app` to `computer_use`.
fn delegate(id: &str, app: &str) -> String {
    call(
        id,
        "delegate",
        json!({
            "executor": "computer_use",
            "app": app,
            "instruction": format!("Tidy {app}."),
        }),
    )
}

/// The record of the task on `app` once `ready` holds for it, as the executor holds it now.
///
/// The executor saves a record when its status changes, not for each message, so a running
/// task's latest message (its place in the desktop queue, say) is only in the live record.
async fn task_when(test: &TestCodex, app: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let instruction = format!("Application: {app}\n\nTidy {app}.");
    any_task_when(test, |record| {
        record["instruction"] == instruction && ready(record)
    })
    .await
}

/// The record of the first task, on any application, for which `ready` holds, as the executor
/// holds it now.
async fn any_task_when(test: &TestCodex, ready: impl Fn(&Value) -> bool) -> Value {
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let found = manager
                .list()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|record| serde_json::to_value(record).ok())
                .find(|record| ready(record));
            if let Some(record) = found {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task's record")
}

fn finished(record: &Value) -> bool {
    record["status"] == "idle"
}

/// The clicks that reached the stand-in driver, by their element, in the order they arrived.
fn clicks(test: &TestCodex) -> Vec<String> {
    std::fs::read_to_string(test.home.path().join("driver.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|call| call["tool"] == "click")
        .filter_map(|call| {
            call["arguments"]["element_token"]
                .as_str()
                .map(str::to_string)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_callers_never_act_at_once() {
    skip_if_no_network!();
    // Each task's first step is answered slowly, so the task with the desktop keeps it while
    // the other waits, and the other then holds it for a while once it has it.
    let slowly = |app: &'static str, tag: &str| {
        let mut steps: Vec<ResponseTemplate> = clicks_then_done(app, tag)
            .into_iter()
            .map(sse_response)
            .collect();
        steps[0] = steps[0].clone().set_delay(SLOW_ANSWER);
        (app, steps)
    };
    // Slow thinking delegates both in the same turn.
    let (_server, test) = answered(
        vec![slowly("Notes", "notes"), slowly("Mail", "mail")],
        vec![
            delegate("m1", "Notes"),
            delegate("m2", "Mail"),
            answer("m3", "Both are on it."),
        ],
    )
    .await;
    test.submit_turn("Tidy my notes and my mail.")
        .await
        .unwrap();

    // The second waits its turn and says behind whom, while it waits.
    let waiting = any_task_when(&test, |record| {
        record["lastMessage"]
            .as_str()
            .is_some_and(|text| text.contains("Queued for the desktop"))
    })
    .await;
    let (first_app, second_app) = if waiting["instruction"] == "Application: Mail\n\nTidy Mail." {
        ("Notes", "Mail")
    } else {
        ("Mail", "Notes")
    };
    let first = task_when(&test, first_app, |_| true).await;
    let waited = waiting["lastMessage"].as_str().unwrap();
    assert!(
        waited.starts_with(&format!(
            "Queued for the desktop at position 1, behind computer_use task {} for slow thinking \
             (\"Tidy ",
            first["id"].as_str().unwrap()
        )),
        "{waited}"
    );
    // Then it says it has the desktop, while its own first step is answered.
    task_when(&test, second_app, |record| {
        record["lastMessage"] == "The task has the desktop now.\n"
    })
    .await;

    let first = task_when(&test, first_app, finished).await;
    task_when(&test, second_app, finished).await;
    // One task's actions all came before the other's.
    let tag = |app: &str| app.to_lowercase();
    assert_eq!(
        clicks(&test),
        vec![
            format!("{}-1", tag(first_app)),
            format!("{}-2", tag(first_app)),
            format!("{}-1", tag(second_app)),
            format!("{}-2", tag(second_app)),
        ]
    );
    assert!(
        !first["lastMessage"]
            .as_str()
            .unwrap()
            .contains("Queued for the desktop"),
        "{first}"
    );
}

async fn queued_notes_task() -> (LaneHold, MockServer, TestCodex, Value) {
    let hold = DesktopLane::process()
        .join(LaneTask {
            task: TaskId("holder".to_string()),
            caller: "slow thinking".to_string(),
            objective: "Keep the desktop until the correction is queued.".to_string(),
        })
        .acquire()
        .await;
    let (server, test) = conversation(
        vec![("Notes", clicks_then_done("Notes", "notes"))],
        vec![delegate("m1", "Notes"), answer("m2", "On it.")],
    )
    .await;
    test.submit_turn("Tidy my notes.").await.unwrap();
    let queued = task_when(&test, "Notes", |record| {
        record["lastMessage"]
            .as_str()
            .is_some_and(|text| text.contains("Queued for the desktop"))
    })
    .await;
    (hold, server, test, queued)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steering_a_queued_task_waits_for_the_desktop() {
    skip_if_no_network!();
    let (hold, server, test, queued) = queued_notes_task().await;
    let correction = "Keep the shopping list.";
    mount_sse_once_match(
        &server,
        From(None),
        call(
            "m3",
            "manage_delegation",
            json!({
                "action": "steer", "delegation_id": queued["id"], "instruction": correction,
            }),
        ),
    )
    .await;
    mount_sse_once_match(&server, From(None), answer("m4", "Understood.")).await;
    test.submit_turn(correction).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Steering may not start even a model turn before the desktop is available.
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|request| { !String::from_utf8_lossy(&request.body).contains("_use_result\"") })
    );
    assert_eq!(clicks(&test), Vec::<String>::new());

    drop(hold);
    task_when(&test, "Notes", finished).await;
    let requests = server.received_requests().await.unwrap();
    let first = requests
        .iter()
        .find(|request| wiremock::Match::matches(&From(Some("Notes")), request))
        .unwrap();
    let body = String::from_utf8_lossy(&first.body);
    assert!(body.contains(correction), "{body}");
    assert_eq!(
        clicks(&test),
        vec!["notes-1".to_string(), "notes-2".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_waiter_can_queue_again() {
    skip_if_no_network!();
    let (hold, server, test, queued) = queued_notes_task().await;
    // Stopping removes this attempt from the queue. Starting it again must wait anew,
    // without inheriting the earlier attempt's stop signal.
    mount_sse_once_match(
        &server,
        From(None),
        call(
            "m5",
            "manage_delegation",
            json!({
                "action": "stop", "delegation_id": queued["id"],
            }),
        ),
    )
    .await;
    mount_sse_once_match(&server, From(None), answer("m6", "Stopped.")).await;
    test.submit_turn("Stop tidying my notes.").await.unwrap();
    task_when(&test, "Notes", |record| {
        record["lastStopReason"] == "cancelled"
    })
    .await;
    let task_id = TaskId(queued["id"].as_str().unwrap().to_string());
    assert_eq!(DesktopLane::process().queued(&task_id), None);
    let correction = "Keep the shopping list.";
    mount_sse_once_match(
        &server,
        From(None),
        call(
            "m7",
            "manage_delegation",
            json!({
                "action": "steer", "delegation_id": queued["id"],
                "instruction": format!("Application: Notes\n\nTidy Notes. {correction}"),
            }),
        ),
    )
    .await;
    mount_sse_once_match(&server, From(None), answer("m8", "Restarted.")).await;
    test.submit_turn("Tidy the notes after all, but keep the shopping list.")
        .await
        .unwrap();
    // The stopped attempt's record still ends with its queue line; wait for the new attempt's.
    task_when(&test, "Notes", |record| {
        record["status"] == "running"
            && record["lastMessage"]
                .as_str()
                .is_some_and(|text| text.contains("Queued for the desktop"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(DesktopLane::process().queued(&task_id).is_some());
    drop(hold);
    let finished = task_when(&test, "Notes", finished).await;
    assert!(
        finished["lastMessage"]
            .as_str()
            .unwrap()
            .contains("Done in Notes.")
    );
    let requests = server.received_requests().await.unwrap();
    let first = requests
        .iter()
        .find(|request| wiremock::Match::matches(&From(Some("Notes")), request))
        .unwrap();
    let body = String::from_utf8_lossy(&first.body);
    assert!(body.contains(correction), "{body}");
    assert_eq!(
        clicks(&test),
        vec!["notes-1".to_string(), "notes-2".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_tasks_result_is_its_last_message_alone() {
    skip_if_no_network!();
    let (hold, _server, test, _queued) = queued_notes_task().await;
    drop(hold);
    let finished = task_when(&test, "Notes", finished).await;
    // Its queue lines were its latest words while it waited; its result replaces them.
    let message = finished["lastMessage"].as_str().unwrap();
    assert!(
        message.starts_with("Done in Notes.\n\nReceipt: completed;"),
        "{message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_waiting_for_the_user_lets_the_next_task_act() {
    skip_if_no_network!();
    let confirm = json!({
        "authorization_class": "protected_action",
        "message": "Archive every note?",
    });
    let notes = vec![
        call("n1", "request_confirmation", confirm),
        driver("n2", "get_window_state", json!({})),
        call(
            "n3",
            "computer_use_result",
            json!({"state": "completed", "message": "The notes are archived."}),
        ),
    ];
    let respond_later = vec![
        delegate("m1", "Notes"),
        answer("m2", "On it."),
        delegate("m3", "Mail"),
        answer("m4", "On it too."),
    ];
    let (server, test) = conversation(
        vec![("Notes", notes), ("Mail", clicks_then_done("Mail", "mail"))],
        respond_later,
    )
    .await;
    // The Notes task takes the desktop, then asks the user.
    test.submit_turn("Archive my notes.").await.unwrap();
    let waiting = task_when(&test, "Notes", |record| record["status"] == "waiting").await;
    // Meanwhile the Mail task gets the desktop and finishes.
    test.submit_turn("And tidy my mail.").await.unwrap();
    let mail = task_when(&test, "Mail", finished).await;
    assert_eq!(
        (
            task_when(&test, "Notes", |_| true).await["status"].clone(),
            mail["lastMessage"]
                .as_str()
                .unwrap()
                .contains("Done in Mail.\n\nReceipt: completed;"),
            clicks(&test),
        ),
        (
            json!("waiting"),
            true,
            vec!["mail-1".to_string(), "mail-2".to_string()]
        ),
        "{mail}"
    );

    // The user approves; the Notes task takes the desktop again and finishes.
    let respond = json!({
        "action": "respond",
        "delegation_id": waiting["id"],
        "interaction_id": waiting["pending"][0]["id"],
        "option_id": "1",
    });
    mount_sse_once_match(
        &server,
        From(None),
        call("m5", "manage_delegation", respond),
    )
    .await;
    mount_sse_once_match(&server, From(None), answer("m6", "Done.")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    test.submit_turn("Yes, archive them.").await.unwrap();
    let notes = task_when(&test, "Notes", finished).await;
    assert!(
        notes["lastMessage"]
            .as_str()
            .unwrap()
            .contains("The notes are archived.\n\nReceipt: completed;"),
        "{notes}"
    );
}
