#![allow(clippy::unwrap_used)]
//! A background agent's actions are recorded in its task's journal before they are sent: the
//! journal on disk has each action under way when the desktop driver receives it, and the task's
//! receipt and outcomes come from that journal.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use codex_executor::ActionOutcome;
use codex_executor::DelegationStore;
use codex_executor::ExecutorManager;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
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

/// The conversation's one delegation record once its task has ended.
async fn ended(folder: &Path) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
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
                && record["status"] == "idle"
            {
                return record.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the task ended")
}

/// The journal's lines about call `call_id`.
fn lines_about(journal: &str, call_id: &str) -> Vec<Value> {
    journal
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["entry"] == "action" && line["id"] == call_id)
        .collect()
}

/// The task's actions as JT reads them from the journals in `folder`, where JT does not run the
/// work: each by its id, title and outcome.
fn actions(folder: &Path, id: &str) -> Vec<(String, Option<String>, ActionOutcome)> {
    ExecutorManager::new(
        DelegationStore::new(folder.to_path_buf()),
        None,
        BTreeMap::new(),
        None,
    )
    .journal(id)
    .unwrap()
    .actions
    .into_iter()
    .map(|action| (action.id, action.title, action.outcome))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_action_is_recorded_before_it_is_sent() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let result = json!({ "state": "completed", "message": "Both notes are open." });
    for body in [
        driver("w1", "get_window_state", json!({})),
        driver("w2", "click", json!({ "element_token": "note-1" })),
        // The driver answers after the call's one-second timeout.
        driver(
            "w3",
            "click",
            json!({ "element_token": "note-2", "sleep_ms": 1_500 }),
        ),
        driver("w4", "get_window_state", json!({})),
        call("w5", "computer_use_result", result),
    ] {
        mount_sse_once_match(&server, FromTask(true), body).await;
    }
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Open the two newest notes.",
    });
    mount_sse_once_match(&server, FromTask(false), call("m1", "delegate", delegate)).await;
    mount_sse_once_match(&server, FromTask(false), answer("m2", "On it.")).await;
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\ntool_timeout_sec = 1\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n\
                 STAND_IN_DRIVER_JOURNALS = {:?}\n",
                stand_in.display().to_string(),
                home.join("driver.log").display().to_string(),
                home.join("delegations").display().to_string(),
            );
            std::fs::write(home.join("config.toml"), config).expect("write config.toml");
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Open my two newest notes.").await.unwrap();

    let delegations = test.home.path().join("delegations");
    let record = ended(&delegations).await;
    let id = record["id"].as_str().unwrap();
    let journal_file = format!("{id}.jsonl");
    // Each call as the driver received it, with the task's journal as it was on disk then; JT's
    // own check of the grants, and its look-up of the task's app, are left out.
    let calls = std::fs::read_to_string(test.home.path().join("driver.log"))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect::<Vec<_>>();
    let received: Vec<(String, String, String)> = calls
        .iter()
        .filter(|call| !core_test_support::is_jts_own_driver_call(call))
        .map(|call| {
            (
                call["tool"].as_str().unwrap_or_default().to_string(),
                call["arguments"]["element_token"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                call["journals"][&journal_file]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect();
    let under_way_when_sent = received
        .iter()
        .map(|(tool, token, journal)| {
            let own = match token.as_str() {
                "note-1" => "call-w2",
                "note-2" => "call-w3",
                _ => "",
            };
            let outcome = lines_about(journal, own)
                .last()
                .map(|line| line["outcome"].clone());
            (tool.clone(), outcome)
        })
        .collect::<Vec<_>>();
    // The looks are not actions; each click was in the journal, under way, when it arrived.
    assert_eq!(
        under_way_when_sent,
        vec![
            ("get_window_state".to_string(), None),
            ("click".to_string(), Some(json!("running"))),
            ("click".to_string(), Some(json!("running"))),
            ("get_window_state".to_string(), None),
        ]
    );

    // Afterwards: one entry per action, kept from JT's own records and the task's reports, with
    // the receipt counted from them.
    let journal = std::fs::read_to_string(delegations.join(&journal_file)).unwrap();
    assert_eq!(
        (
            actions(&delegations, id),
            lines_about(&journal, "call-w2").len(),
            lines_about(&journal, "call-w3").len(),
            // The wait for the driver is work time, so the seconds vary.
            record["lastMessage"].as_str().is_some_and(|message| {
                message.starts_with("Both notes are open.\n\nReceipt: completed; 5 of 30 steps, ")
                    && message.ends_with("actions 1 succeeded, 0 failed, 1 unknown.")
            }),
        ),
        (
            vec![
                (
                    "call-w2".to_string(),
                    Some("click".to_string()),
                    ActionOutcome::Succeeded
                ),
                (
                    "call-w3".to_string(),
                    Some("click".to_string()),
                    ActionOutcome::Unknown
                ),
            ],
            3,
            3,
            true,
        )
    );

    // Had JT stopped just as the second click was sent, its journal then reads that click unknown.
    let stopped = tempfile::tempdir().unwrap();
    let record_file = format!("{id}.json");
    std::fs::copy(
        delegations.join(&record_file),
        stopped.path().join(&record_file),
    )
    .unwrap();
    std::fs::write(stopped.path().join(&journal_file), &received[2].2).unwrap();
    assert_eq!(
        actions(stopped.path(), id),
        vec![
            (
                "call-w2".to_string(),
                Some("click".to_string()),
                ActionOutcome::Succeeded
            ),
            (
                "call-w3".to_string(),
                Some("click".to_string()),
                ActionOutcome::Unknown
            ),
        ]
    );

    // Steering a finished task starts another internal thread but keeps its executor session.
    // Its actions must still reach the same journal before the driver sees them.
    for body in [
        driver("w6", "click", json!({ "element_token": "note-3" })),
        driver("w7", "get_window_state", json!({})),
        call(
            "w8",
            "computer_use_result",
            json!({ "state": "completed", "message": "The third note is open." }),
        ),
    ] {
        mount_sse_once_match(&server, FromTask(true), body).await;
    }
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    assert_eq!(
        manager
            .steer(
                id,
                "Open the third note too.".to_string(),
                /*strategy*/ None,
                &BTreeMap::new()
            )
            .await
            .unwrap(),
        codex_executor::SteerOutcome::Started
    );
    let continued = ended(&delegations).await;
    assert!(
        continued["lastMessage"]
            .as_str()
            .unwrap()
            .starts_with("The third note is open.")
    );
    assert_eq!(continued["sessionId"], record["sessionId"]);
    let third = std::fs::read_to_string(test.home.path().join("driver.log"))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|call| call["arguments"]["element_token"] == "note-3")
        .expect("the third click reached the driver");
    let before_send = lines_about(
        third["journals"][&journal_file].as_str().unwrap(),
        "call-w6",
    );
    assert_eq!(
        before_send
            .iter()
            .map(|entry| entry["outcome"].clone())
            .collect::<Vec<_>>(),
        vec![json!("running")]
    );
    assert_eq!(
        manager
            .journal(id)
            .unwrap()
            .actions
            .last()
            .map(|action| (action.id.as_str(), action.outcome)),
        Some(("call-w6", ActionOutcome::Succeeded))
    );
}
