use std::sync::Arc;
use std::sync::Mutex;

use codex_login::CodexAuth;
use core_test_support::PathBufExt;
use core_test_support::PathExt;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tempfile::tempdir;
use wiremock::MockServer;

use super::*;
use crate::config::test_config;
use crate::thread_manager::ThreadManager;

const NOW: &str = "2026-10-23 15:00:00 America/New_York";
const GOAL: &str = "Book a table at Rosa's for two on Friday at 7.";

fn judgement(verdict: GoalVerdict, reason: &str) -> Judgement {
    Judgement {
        verdict,
        reason: reason.to_string(),
        parse_failed: false,
        transport_failed: false,
    }
}

fn unreadable(reason: &str) -> Judgement {
    Judgement {
        parse_failed: true,
        ..judgement(GoalVerdict::Continue, reason)
    }
}

fn contract() -> GoalContract {
    GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7.".to_string(),
        verification: "A confirmation number from Rosa's.".to_string(),
        stop_when: "Rosa's is closed on Friday.".to_string(),
        ..GoalContract::default()
    }
}

/// Judges `reply` with a stand-in model that answers `answer`; what the judge asked, and its
/// verdict.
async fn judge_with(
    contract: &GoalContract,
    reply: &str,
    answer: Result<String, AskError>,
) -> (Option<(String, String)>, Judgement) {
    let asked = Mutex::new(None);
    let judgement = judge(GOAL, contract, reply, NOW, |system, user| {
        *asked.lock().unwrap() = Some((system, user));
        async move { answer }
    })
    .await;
    (asked.into_inner().unwrap(), judgement)
}

/// How the judge's answers are read: its verdicts in any case, the older `done` shape, a JSON
/// object inside a code fence or prose, a missing reason, and anything else as an unreadable
/// answer that leaves the goal open.
#[test]
fn verdicts_parse_in_every_shape_a_judge_writes() {
    for (answer, expected) in [
        (
            r#"{"verdict": "done", "reason": "Booked with confirmation R-118."}"#,
            judgement(GoalVerdict::Done, "Booked with confirmation R-118."),
        ),
        (
            r#"{"verdict": " BLOCKED ", "reason": "Rosa's is closed on Friday."}"#,
            judgement(GoalVerdict::Blocked, "Rosa's is closed on Friday."),
        ),
        (
            r#"{"verdict": "continue", "reason": "  No table was booked yet.  "}"#,
            judgement(GoalVerdict::Continue, "No table was booked yet."),
        ),
        (
            r#"{"verdict": "wait", "wait_for_seconds": 600, "reason": "Rate-limited."}"#,
            judgement(GoalVerdict::Wait(GoalWait::Seconds(600)), "Rate-limited."),
        ),
        (
            r#"{"verdict": "wait", "wait_on_session": " proc-7 ", "wait_on_pid": 42, "reason": "CI runs."}"#,
            judgement(
                GoalVerdict::Wait(GoalWait::Session("proc-7".to_string())),
                "CI runs.",
            ),
        ),
        (
            r#"{"verdict": "wait", "pid": "42", "seconds": 5, "reason": "Build runs."}"#,
            judgement(GoalVerdict::Wait(GoalWait::Pid(42)), "Build runs."),
        ),
        (
            r#"{"verdict": "finished", "reason": "Looks fine."}"#,
            judgement(GoalVerdict::Continue, "Looks fine."),
        ),
        (
            r#"{"done": true, "reason": "Booked."}"#,
            judgement(GoalVerdict::Done, "Booked."),
        ),
        (
            r#"{"done": "Yes", "reason": "Booked."}"#,
            judgement(GoalVerdict::Done, "Booked."),
        ),
        (
            r#"{"done": false, "reason": "Not yet."}"#,
            judgement(GoalVerdict::Continue, "Not yet."),
        ),
        (
            r#"{"verdict": "done"}"#,
            judgement(GoalVerdict::Done, "no reason provided"),
        ),
        (
            "```json\n{\"verdict\": \"done\", \"reason\": \"Booked.\"}\n```",
            judgement(GoalVerdict::Done, "Booked."),
        ),
        (
            "Verdict follows. {\"verdict\": \"blocked\", \"reason\": \"Needs a card.\"} Thanks.",
            judgement(GoalVerdict::Blocked, "Needs a card."),
        ),
        ("", unreadable("judge returned empty response")),
        (
            "It is done.",
            unreadable(r#"judge reply was not JSON: "It is done.""#),
        ),
        (
            r#"["done"]"#,
            unreadable(r#"judge reply was not JSON: "[\"done\"]""#),
        ),
    ] {
        assert_eq!(parse_verdict(answer), expected, "{answer}");
    }
}

/// A wait with nothing to wait on is a continue; it is not an unreadable answer.
#[test]
fn a_wait_without_target_is_continue() {
    for answer in [
        r#"{"verdict": "wait", "reason": "CI is running."}"#,
        r#"{"verdict": "wait", "wait_for_seconds": 0, "reason": "CI is running."}"#,
        r#"{"verdict": "wait", "wait_on_pid": "soon", "wait_on_session": "  ", "reason": "CI is running."}"#,
    ] {
        assert_eq!(
            parse_verdict(answer),
            judgement(
                GoalVerdict::Continue,
                "CI is running. (wait verdict had no target — continuing)",
            ),
            "{answer}"
        );
    }
}

/// A judge whose model cannot be reached, or whose call fails, leaves the goal open and says
/// that its call failed, not that its answer was unreadable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_judge_fails_open() {
    let failed = Judgement {
        transport_failed: true,
        ..judgement(GoalVerdict::Continue, "judge error: connection refused")
    };
    let (_, judged) = judge_with(
        &GoalContract::default(),
        "Searching for tables.",
        Err(AskError::Failed("connection refused".to_string())),
    )
    .await;
    assert_eq!(judged, failed);

    let (_, judged) = judge_with(
        &contract(),
        "Searching for tables.",
        Err(AskError::Unavailable("no provider".to_string())),
    )
    .await;
    assert_eq!(
        judged,
        Judgement {
            transport_failed: true,
            ..judgement(GoalVerdict::Continue, "goal judge unavailable: no provider")
        }
    );

    // JT's own judge, whose stand-in model refuses the request.
    let server = start_mock_server().await;
    let (_manager, agent, _home) = judge_agent(&server).await;
    let judged = agent
        .judge("dlg-1", GOAL, &contract(), "Searching for tables.")
        .await;
    assert_eq!(judged.verdict, GoalVerdict::Continue);
    assert!(judged.transport_failed, "{judged:?}");
    assert!(!judged.parse_failed, "{judged:?}");
    assert!(judged.reason.starts_with("judge error: "), "{judged:?}");
}

/// A goal with a completion contract is judged against it with the contract prompt; one
/// without, or with only empty fields, with the plain prompt. Both go under the judge's own
/// instructions.
#[tokio::test]
async fn the_contract_prompt_is_used_when_a_contract_is_set() {
    let reply = "Booked: confirmation R-118.";
    let answer = || Ok(r#"{"verdict": "done", "reason": "Confirmed."}"#.to_string());

    let (asked, judged) = judge_with(&contract(), reply, answer()).await;
    let (system, user) = asked.expect("the judge asks its model");
    assert_eq!(system, codex_prompts::goal::judge_system());
    assert_eq!(
        user,
        codex_prompts::goal::judge_user_contract(
            GOAL,
            "- Outcome: A table for two at Rosa's on Friday at 7.\n- Verification: A confirmation number from Rosa's.\n- Stop when blocked: Rosa's is closed on Friday.",
            reply,
            NOW,
        )
    );
    assert_eq!(judged, judgement(GoalVerdict::Done, "Confirmed."));

    for plain in [
        GoalContract::default(),
        GoalContract {
            outcome: "  ".to_string(),
            ..GoalContract::default()
        },
    ] {
        let (asked, _) = judge_with(&plain, reply, answer()).await;
        let (system, user) = asked.expect("the judge asks its model");
        assert_eq!(system, codex_prompts::goal::judge_system());
        assert_eq!(user, codex_prompts::goal::judge_user(GOAL, reply, NOW));
    }
}

/// An empty reply is not judged: the goal stays open without a call. A long goal, reply or
/// contract is cut, and marked, before the judge reads it.
#[tokio::test]
async fn an_empty_reply_is_not_judged_and_long_text_is_cut() {
    let (asked, judged) = judge_with(
        &contract(),
        " \n ",
        Err(AskError::Failed("unused".to_string())),
    )
    .await;
    assert_eq!(asked, None);
    assert_eq!(
        judged,
        judgement(
            GoalVerdict::Continue,
            "empty response (nothing to evaluate)"
        )
    );

    let long_goal = "g".repeat(2001);
    let long_reply = "r".repeat(4001);
    let long_contract = GoalContract {
        outcome: "o".repeat(2600),
        ..GoalContract::default()
    };
    let asked = Mutex::new(None);
    judge(&long_goal, &long_contract, &long_reply, NOW, |_, user| {
        *asked.lock().unwrap() = Some(user);
        async { Ok(String::new()) }
    })
    .await;
    assert_eq!(
        asked.into_inner().unwrap(),
        Some(codex_prompts::goal::judge_user_contract(
            &format!("{}… [truncated]", "g".repeat(2000)),
            &format!("- Outcome: {}… [truncated]", "o".repeat(2489)),
            &format!("{}… [truncated]", "r".repeat(4000)),
            NOW,
        ))
    );
}

/// JT's judge asks on an ephemeral thread of its own, under the conversation's, with one
/// request that carries the judge's instructions and question and offers no tools.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_judge_asks_once_on_its_own_thread_without_tools() {
    let server = start_mock_server().await;
    let mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_assistant_message(
                "msg-1",
                r#"{"verdict": "done", "reason": "Booked with confirmation R-118."}"#,
            ),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    let (manager, agent, _home) = judge_agent(&server).await;

    let judged = agent
        .judge(
            "dlg-1",
            GOAL,
            &GoalContract::default(),
            "Booked: confirmation R-118.",
        )
        .await;

    assert_eq!(
        judged,
        judgement(GoalVerdict::Done, "Booked with confirmation R-118.")
    );
    let body = mock.single_request().body_json();
    assert_eq!(function_names(&body), Vec::<String>::new());
    assert!(
        body.get("tools")
            .is_none_or(|tools| tools.is_null() || tools == &json!([])),
        "{body}"
    );
    let texts = strings(&body);
    assert!(
        texts
            .iter()
            .any(|text| text.contains(codex_prompts::goal::judge_system())),
        "{body}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with(&format!(
            "Goal:\n{GOAL}\n\nAgent's most recent response:\nBooked: confirmation R-118.\n\nCurrent time: "
        ))),
        "{body}"
    );
    // The judge's thread ended with its answer: nothing is left to shut down.
    let report = manager
        .shutdown_all_threads_bounded(std::time::Duration::from_secs(10))
        .await;
    assert_eq!(report.completed, Vec::new());
}

/// A judgement's model call counts in the usage store as the `goal_judge` job of the goal's
/// delegation's task, under the conversation, not as a conversation of the judge's own. A
/// scheduled run's judgement also counts under its schedule, as the run's other usage does, so
/// it stays when the conversation is deleted; a conversation's goal's judgement goes with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_judgement_records_its_usage() {
    let server = start_mock_server().await;
    let reply = |id: &str, tokens: i64| {
        sse(vec![
            ev_response_created(id),
            ev_assistant_message(
                "msg-1",
                r#"{"verdict": "continue", "reason": "No table yet."}"#,
            ),
            ev_completed_with_tokens(id, tokens),
        ])
    };
    mount_sse_sequence(&server, vec![reply("resp-1", 300), reply("resp-2", 200)]).await;
    let home = tempdir().expect("tempdir");
    let config = judge_config(&server, &home).await;
    let state_db = crate::init_state_db(&config).await.expect("state db");
    let manager = ThreadManager::with_models_provider_home_and_state_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        Some(state_db.clone()),
    );
    let conversation = ThreadId::new();
    let goal_judge = GoalJudgeAgent::new(manager.agent_control(&config), conversation, &config);
    let scheduled_judge =
        GoalJudgeAgent::new(manager.agent_control(&config), conversation, &config)
            .for_schedule("sched-1".to_string());

    for (agent, delegation_id) in [(&goal_judge, "dlg-1"), (&scheduled_judge, "dlg-2")] {
        let judged = agent
            .judge(
                delegation_id,
                GOAL,
                &GoalContract::default(),
                "Searching for tables.",
            )
            .await;
        assert_eq!(judged, judgement(GoalVerdict::Continue, "No table yet."));
    }
    let usage = state_db.usage();
    assert!(usage.flush().await, "the usage writer catches up");
    let stored = || async {
        usage
            .calls_since(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH)
            .await
            .expect("usage calls")
            .iter()
            .map(|call| {
                (
                    call.kind,
                    call.conversation_id,
                    call.agent.clone(),
                    call.delegation_id.clone(),
                    call.schedule_id.clone(),
                    call.auxiliary_task.clone(),
                    call.input_tokens,
                    call.output_tokens,
                )
            })
            .collect::<Vec<_>>()
    };
    let goal_row = (
        codex_state::UsageKind::Task,
        Some(conversation),
        None,
        Some("dlg-1".to_string()),
        None,
        Some("goal_judge".to_string()),
        300,
        0,
    );
    let scheduled_row = (
        codex_state::UsageKind::Task,
        Some(conversation),
        None,
        Some("dlg-2".to_string()),
        Some("sched-1".to_string()),
        Some("goal_judge".to_string()),
        200,
        0,
    );
    assert_eq!(stored().await, vec![goal_row, scheduled_row.clone()]);

    state_db
        .delete_thread(conversation)
        .await
        .expect("delete the conversation");
    assert_eq!(stored().await, vec![scheduled_row]);
}

/// The conversation's settings for a judge whose model is the stand-in `server`, in `home`.
async fn judge_config(server: &MockServer, home: &TempDir) -> Config {
    let mut config = test_config().await;
    config.codex_home = home.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    config.model_provider.base_url = Some(format!("{}/v1", server.uri()));
    config.model_provider.supports_websockets = false;
    config.model_provider.request_max_retries = Some(0);
    config.model_provider.stream_max_retries = Some(0);
    config
}

/// A judge whose model is the stand-in `server`, under a conversation that is never started.
async fn judge_agent(server: &MockServer) -> (ThreadManager, GoalJudgeAgent, TempDir) {
    let home = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = home.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    config.model_provider.base_url = Some(format!("{}/v1", server.uri()));
    config.model_provider.supports_websockets = false;
    config.model_provider.request_max_retries = Some(0);
    config.model_provider.stream_max_retries = Some(0);
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    let agent = GoalJudgeAgent::new(manager.agent_control(&config), ThreadId::new(), &config);
    (manager, agent, home)
}

/// The function tools a request offers, wherever the request carries them.
fn function_names(body: &Value) -> Vec<String> {
    match body {
        Value::Object(object) => {
            let own = (object.get("type") == Some(&json!("function")))
                .then(|| {
                    object
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .flatten();
            own.into_iter()
                .chain(object.values().flat_map(function_names))
                .collect()
        }
        Value::Array(items) => items.iter().flat_map(function_names).collect(),
        _ => Vec::new(),
    }
}

/// Every string in a request.
fn strings(body: &Value) -> Vec<String> {
    match body {
        Value::String(text) => vec![text.clone()],
        Value::Object(object) => object.values().flat_map(strings).collect(),
        Value::Array(items) => items.iter().flat_map(strings).collect(),
        _ => Vec::new(),
    }
}
