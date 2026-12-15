//! The user asks for schedules by voice: voice hands the request to slow thinking, which checks
//! the list and proposes each schedule in the user's time zone, keeping nothing until the user
//! agrees.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use anyhow::Result;
use codex_core::CodexThread;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_scheduler::JobStore;
use codex_scheduler::Schedule;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

const DAY_MS: i64 = 86_400_000;

/// Voice's reply to the user's input: a call of the hand-over tool.
fn hand_over(call_id: &str) -> Vec<Value> {
    vec![
        json!({"type":"response.created", "response":{"id":format!("r_{call_id}")}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":format!("item_{call_id}"), "call_id":call_id, "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":format!("r_{call_id}")}}),
    ]
}

async fn say_to_voice(thread: &CodexThread, text: &str) -> Result<()> {
    thread
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: text.to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    Ok(())
}

/// The names of the functions a request offers, wherever they sit among its tools (the tools
/// come grouped under their namespaces).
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

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_request_proposes_a_reminder_and_a_weekday_task_in_the_users_zone() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let zone = codex_scheduler::user_zone();
    // Tomorrow at 5 pm, as the user's clock shows it.
    let tomorrow = codex_scheduler::local_label(now_ms() + DAY_MS, &zone).expect("a date");
    let at = format!(
        "{} 17:00",
        tomorrow.split(' ').next().expect("the date comes first")
    );
    let reminder = json!({
        "action": "create",
        "name": "Call Sam tomorrow at 5",
        "when": { "kind": "at", "at": at },
        "reminder": "Call Sam",
    });
    let weekdays = json!({
        "action": "create",
        "name": "Summarize my inbox every weekday at 8",
        "when": { "kind": "cron", "expr": "0 8 * * 1-5" },
        "task": { "instruction": "Summarize my inbox" },
    });
    let api = start_mock_server().await;
    let reasoning = mount_sse_sequence(
        &api,
        vec![
            sse(vec![
                ev_response_created("step-1"),
                ev_function_call("listed", "schedule", r#"{"action":"list"}"#),
                ev_completed("step-1"),
            ]),
            sse(vec![
                ev_response_created("step-2"),
                ev_function_call("remind", "schedule", &reminder.to_string()),
                ev_completed("step-2"),
            ]),
            sse(vec![
                ev_response_created("step-3"),
                ev_function_call("weekdays", "schedule", &weekdays.to_string()),
                ev_completed("step-3"),
            ]),
            sse(vec![
                ev_response_created("step-4"),
                ev_assistant_message(
                    "answer",
                    "I'll remind you to call Sam tomorrow at 5 pm, and summarize your inbox \
                     every weekday at 8 am. Shall I set them up?",
                ),
                ev_completed("step-4"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(
        &test.codex,
        "Remind me to call Sam tomorrow at 5, and summarize my inbox every weekday at 8.",
    )
    .await?;
    wait_for_event(
        &test.codex,
        |event| matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some()),
    )
    .await;

    let requests = reasoning.requests();
    assert_eq!(requests.len(), 4);
    // Slow thinking was offered the tool.
    let offered = function_names(&requests[0].body_json());
    assert!(
        offered.iter().any(|name| name == "schedule"),
        "schedule offered: {offered:?}"
    );
    let output = |call_id: &str| -> Value {
        serde_json::from_str(
            &reasoning
                .function_call_output_text(call_id)
                .unwrap_or_else(|| panic!("{call_id} has a result")),
        )
        .expect("a JSON result")
    };
    // It checked the list first: nothing is kept yet.
    assert_eq!(output("listed"), json!([]));

    let remind = output("remind");
    let due = codex_scheduler::local_time_ms(&at, &zone).expect("a local time");
    assert_eq!(
        (
            &remind["proposal_id"],
            &remind["kept"],
            &remind["kind"],
            &remind["time_zone"],
            &remind["next_runs"],
        ),
        (
            &json!("remind"),
            &json!(false),
            &json!("reminder"),
            &json!(zone),
            &json!([codex_scheduler::local_label(due, &zone)]),
        )
    );

    let weekly = output("weekdays");
    let cron = Schedule::Cron {
        expr: "0 8 * * 1-5".to_string(),
        tz: None,
    };
    let first = codex_scheduler::next_run_at(&cron, now_ms()).expect("a next run");
    let next_runs: Vec<String> =
        std::iter::successors(Some(first), |&at| codex_scheduler::next_run_at(&cron, at))
            .take(3)
            .filter_map(|at| codex_scheduler::local_label(at, &zone))
            .collect();
    assert_eq!(
        (
            &weekly["kept"],
            &weekly["kind"],
            &weekly["schedule"],
            &weekly["time_zone"],
            &weekly["next_runs"],
            &weekly["what"]["task"]["instruction"],
        ),
        (
            &json!(false),
            &json!("task"),
            &json!("cron 0 8 * * 1-5"),
            &json!(zone),
            &json!(next_runs),
            &json!("Summarize my inbox"),
        )
    );

    // Nothing is kept until the user agrees.
    let kept = JobStore::new(test.config.codex_home.as_path().join("schedules")).list()?;
    assert_eq!(kept, Vec::new());
    close(&test.codex).await
}

/// The client message on voice's connection that asks for the report's reply: after the
/// session's updates, the hand-over's result, the reply that speaks slow thinking's answer, and
/// the work's news.
const REPORT_REQUEST: usize = 9;

/// A turn a report started is not the user's words: a report that tries to confirm the
/// proposal is refused, and nothing is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_a_report_started_cannot_confirm_a_schedule() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let reminder = json!({
        "action": "create",
        "name": "Stretch in an hour",
        "when": { "kind": "in", "duration": "1h" },
        "reminder": "Stretch",
    });
    let api = start_mock_server().await;
    let reasoning = mount_sse_sequence(
        &api,
        vec![
            sse(vec![
                ev_response_created("step-1"),
                ev_function_call("remind", "schedule", &reminder.to_string()),
                ev_completed("step-1"),
            ]),
            sse(vec![
                ev_response_created("step-2"),
                ev_assistant_message("answer", "I'll remind you to stretch in an hour. Shall I?"),
                ev_completed("step-2"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_report"}}),
    ]);
    connection[1] = hand_over("hand_over_1");
    // Voice speaks slow thinking's answer.
    connection[REPORT_REQUEST - 3] = vec![
        json!({"type":"response.created", "response":{"id":"r_answer"}}),
        json!({"type":"response.done", "response":{"id":"r_answer"}}),
    ];
    // The report's reply tries to keep the proposal.
    connection[REPORT_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r_report"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_confirm", "call_id":"confirm_call", "name":"schedule", "arguments":json!({"action":"confirm","proposal_id":"remind"}).to_string()}}),
        json!({"type":"response.done", "response":{"id":"r_report"}}),
    ];
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters_path);
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    say_to_voice(&test.codex, "Remind me to stretch in an hour.").await?;
    wait_for_event(
        &test.codex,
        |event| matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some()),
    )
    .await;

    // Background work finishes while voice runs: its report starts voice's turn.
    let manager = codex_core::executor_manager(test.home.path(), Some(adapters.path()));
    manager
        .delegate(codex_executor::DelegateRequest {
            call_id: None,
            call_arguments: None,
            executor: "codex".to_string(),
            conversation_id: Some(test.session_configured.thread_id.to_string()),
            cwd: test.cwd_path().to_path_buf(),
            instruction: "Fix the build".to_string(),
            attachments: Vec::new(),
            strategy: codex_executor::Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::RefuseAll,
            env: Default::default(),
            agent: None,
        })
        .await?;
    super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "the work's news",
        |request| {
            request.body_json()["item"]["output"]
                .as_str()
                .is_some_and(|output| output.starts_with("Background work's news"))
        },
    )
    .await;
    let refused = super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "the result of the report's confirm",
        |request| request.body_json()["item"]["call_id"] == "confirm_call",
    )
    .await;
    // Nothing more may follow: no turn of slow thinking starts from the report.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let kept = JobStore::new(test.config.codex_home.as_path().join("schedules")).list()?;
    let report = &ws.single_connection()[REPORT_REQUEST];
    assert_eq!(
        (
            (
                report.body_json()["type"].clone(),
                report.body_json()["response"]["tool_choice"].clone(),
            ),
            refused.body_json()["item"]["output"]
                .as_str()
                .unwrap_or_default()
                .contains("calls no tools, so this call was not run"),
            reasoning.requests().len(),
            kept,
        ),
        (
            (json!("response.create"), json!("none")),
            true,
            2,
            Vec::new()
        )
    );
    close(&test.codex).await
}
