#![allow(clippy::unwrap_used)]
//! A background agent's task works within its time: slow thinking's task ends once it has worked
//! ten minutes, as having run out of time; the time the user holds it paused is not work, and
//! once resumed its clock goes on. The task's clock is tokio's, so the tests pause it once the
//! task is at work and move it on by hand.
//!
//! Each test runs on the current-thread runtime, whose clock can be paused. While paused, the
//! test keeps the runtime busy and waits on the real clock, so the paused clock moves only when
//! the test moves it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use codex_executor::DelegationStatus;
use codex_executor::UserControl;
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

/// Slow thinking's tasks' work time.
const TEN_MINUTES: Duration = Duration::from_secs(10 * 60);
/// What a task that ran out of time says.
const RAN_OUT: &str = "The task ran out of time before it was done.";

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// The task's steps: a click the stand-in driver takes minutes over, so the task is at work
/// while the test moves its clock, then a result it never gets to.
async fn slow_click_steps(server: &MockServer) {
    let click = sse(vec![
        ev_response_created("w1"),
        ev_function_call_with_namespace(
            "call-w1",
            "mcp__cua_driver",
            "click",
            &json!({ "element_token": "note-1", "sleep_ms": 300_000 }).to_string(),
        ),
        ev_completed("w1"),
    ]);
    let result = sse(vec![
        ev_response_created("w2"),
        ev_function_call(
            "call-w2",
            "computer_use_result",
            &json!({ "state": "completed", "message": "Opened." }).to_string(),
        ),
        ev_completed("w2"),
    ]);
    mount_sse_once_match(server, FromTask(true), click).await;
    mount_sse_once_match(server, FromTask(true), result).await;
}

/// A conversation that hands Notes to `computer_use`, with the stand-in driver, whose calls may
/// take as long as they need.
async fn delegating(server: &MockServer) -> TestCodex {
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Open the newest note.",
    });
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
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
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\ntool_timeout_sec = 7200\n\n\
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

/// The conversation's one delegation record, as kept on disk.
fn record(home: &Path) -> Option<Value> {
    let records = std::fs::read_dir(home.join("delegations"))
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
    match records.as_slice() {
        [record] => Some(record.clone()),
        _ => None,
    }
}

/// Whether the stand-in driver has the click.
fn clicked(home: &Path) -> bool {
    std::fs::read_to_string(home.join("driver.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|call| call["tool"] == "click")
}

/// Waits, before the clock is paused, until the task is at work in its click.
async fn at_work(home: &Path) -> String {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(record) = record(home)
                && clicked(home)
            {
                return record["id"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the task is at work")
}

/// With the clock paused: waits on the real clock until `done`, keeping the runtime busy, and
/// moves the paused clock on by `step` each time round (none when `step` is zero).
async fn on_real_clock(step: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        if step.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::time::advance(step).await;
        }
    }
}

/// With the clock paused: lets the runtime run for a while of real time without moving the
/// paused clock.
async fn settle() {
    let until = std::time::Instant::now() + Duration::from_millis(500);
    on_real_clock(Duration::ZERO, "settled", || {
        std::time::Instant::now() >= until
    })
    .await;
}

/// With the clock paused: runs `future` to its end while keeping the runtime busy, so the paused
/// clock does not jump to the next timer while it waits.
async fn busy<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(std::time::Instant::now() < deadline, "the call ends");
        tokio::select! {
            biased;
            output = &mut future => return output,
            () = tokio::task::yield_now() => {}
        }
    }
}

/// The seconds of work the task's receipt counts.
fn work_seconds(record: &Value) -> u64 {
    record["lastMessage"]
        .as_str()
        .unwrap_or_default()
        .split(" steps, ")
        .nth(1)
        .and_then(|rest| rest.split("s of work").next())
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(u64::MAX)
}

fn ran_out(home: &Path) -> bool {
    record(home).is_some_and(|record| {
        record["lastMessage"]
            .as_str()
            .is_some_and(|message| message.contains(RAN_OUT))
    })
}

#[tokio::test]
async fn a_task_ends_having_run_out_of_time_once_it_has_worked_ten_minutes() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    slow_click_steps(&server).await;
    let test = delegating(&server).await;
    let home = test.codex_home_path().to_path_buf();
    at_work(&home).await;

    tokio::time::pause();
    // Just short of its ten minutes, the task is still at work.
    tokio::time::advance(TEN_MINUTES - Duration::from_secs(5)).await;
    settle().await;
    let before = record(&home).unwrap();
    // Past them, it ends as having run out of time.
    tokio::time::advance(Duration::from_secs(10)).await;
    on_real_clock(
        Duration::from_millis(1),
        "the task runs out of time",
        || ran_out(&home),
    )
    .await;
    let ended = record(&home).unwrap();

    assert_eq!(
        (before["status"].clone(), ran_out_in(&before)),
        (json!("running"), false)
    );
    let message = ended["lastMessage"].as_str().unwrap();
    assert!(
        message.starts_with(RAN_OUT) && message.contains("Receipt: failed;"),
        "{message}"
    );
    assert!((595..900).contains(&work_seconds(&ended)), "{message}");
}

#[tokio::test]
async fn time_held_paused_is_not_work_and_the_clock_goes_on_after_resume() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    slow_click_steps(&server).await;
    let test = delegating(&server).await;
    let home = test.codex_home_path().to_path_buf();
    let id = at_work(&home).await;
    let manager = codex_core::executor_manager(&home, None);
    let paused = manager
        .control(
            &id,
            UserControl::Pause,
            DelegationStatus::Running,
            &BTreeMap::new(),
        )
        .await
        .unwrap();

    tokio::time::pause();
    // Twice its work time held paused: it does not run out.
    tokio::time::advance(2 * TEN_MINUTES).await;
    settle().await;
    let held = record(&home).unwrap();
    let resumed = busy(manager.control(
        &id,
        UserControl::Resume,
        DelegationStatus::Paused,
        &BTreeMap::new(),
    ))
    .await
    .unwrap();
    // Resumed, its clock goes on from where it stopped and runs out.
    settle().await;
    tokio::time::advance(TEN_MINUTES + Duration::from_secs(5)).await;
    on_real_clock(
        Duration::from_millis(1),
        "the task runs out of time",
        || ran_out(&home),
    )
    .await;
    let ended = record(&home).unwrap();

    assert_eq!(
        (
            paused.status,
            held["status"].clone(),
            ran_out_in(&held),
            resumed.status
        ),
        (
            DelegationStatus::Paused,
            json!("paused"),
            false,
            DelegationStatus::Running
        )
    );
    // The twenty minutes it was held paused are not in its work.
    let message = ended["lastMessage"].as_str().unwrap();
    assert!(message.starts_with(RAN_OUT), "{message}");
    assert!((595..900).contains(&work_seconds(&ended)), "{message}");
}

fn ran_out_in(record: &Value) -> bool {
    record["lastMessage"]
        .as_str()
        .is_some_and(|message| message.contains(RAN_OUT))
}
