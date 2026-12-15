#![allow(clippy::unwrap_used)]
//! A background agent asks the user to approve the exact content it would send: the draft
//! reaches the delegation whole, the user approves it by its hash, and only that text goes out.

use std::path::Path;
use std::time::Duration;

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
use wiremock::MockServer;

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// A call of the task's to tool `name`.
fn call(id: &str, name: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(&format!("call-{id}"), name, &arguments.to_string()),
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

/// A conversation that hands Mail to `computer_use`, with the stand-in driver logging each call
/// it receives.
async fn delegating(server: &MockServer) -> TestCodex {
    let delegate = json!({
        "executor": "computer_use",
        "app": "Mail",
        "instruction": "Reply to Ana that we meet at 6 and she should bring the keys.",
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
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_computer_use_task_sends_only_the_approved_draft() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let body = "See you at 6.\nBring the keys.";
    let confirm = json!({
        "authorization_class": "session_approvable_action",
        "message": "Send this reply to Ana?",
        "draft": {
            "kind": "message",
            "target": "Ana in Mail",
            "fields": [{ "name": "body", "value": body }],
        },
    });
    for step in [
        call("w1", "request_confirmation", confirm),
        // After the approval, the model types a changed text: it never reaches the driver.
        driver(
            "w2",
            "type_text",
            json!({ "text": "See you at 7.\nBring the keys.\n" }),
        ),
        // The approved text with its line break goes out without a second question.
        driver("w3", "type_text", json!({ "text": format!("{body}\n") })),
        driver("w4", "get_window_state", json!({})),
        call(
            "w5",
            "computer_use_result",
            json!({ "state": "completed", "message": "I sent the reply to Ana." }),
        ),
    ] {
        mount_sse_once_match(&server, FromTask(true), step).await;
    }
    let test = delegating(&server).await;
    let delegations = test.codex_home_path().join("delegations");
    let manager = codex_core::executor_manager(test.codex_home_path(), None);

    // The draft reaches the delegation whole, and the user approves it by its hash.
    let asked = record_once(&delegations, |record| {
        !record["pending"][0]["draft"].is_null()
    })
    .await;
    let draft = &asked["pending"][0]["draft"];
    assert_eq!(
        (
            draft["kind"].clone(),
            draft["target"].clone(),
            draft["fields"].clone()
        ),
        (
            json!("message"),
            json!("Ana in Mail"),
            json!([{ "name": "body", "value": body }])
        )
    );
    let id = asked["id"].as_str().unwrap().to_string();
    manager
        .respond(
            &id,
            asked["pending"][0]["id"].as_str().unwrap(),
            "1",
            draft["hash"].as_str(),
        )
        .unwrap();
    let ended = record_once(&delegations, |record| record["status"] == "idle").await;

    let requests = task_requests(&server).await;
    assert_eq!(
        reached_driver(test.codex_home_path()),
        vec![
            (
                "type_text".to_string(),
                json!({ "text": format!("{body}\n") })
            ),
            ("get_window_state".to_string(), json!({})),
        ]
    );
    let approved = output_of(&requests, "call-w1").unwrap_or_default();
    assert!(approved.contains("approved"), "{approved}");
    let refused = output_of(&requests, "call-w2").unwrap_or_default();
    assert!(
        refused.contains("This text is not the draft the user approved, so it was not sent"),
        "{refused}"
    );
    // No second question was put to the user.
    assert_eq!(ended["pending"], json!([]));
    assert!(
        ended["lastMessage"]
            .as_str()
            .unwrap_or_default()
            .contains("Receipt: completed;"),
        "{}",
        ended["lastMessage"]
    );
}
