use std::sync::Arc;
use std::time::Duration;

use codex_scheduler::Job;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;

use super::*;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;

/// A conversation whose data folder is a folder of the test's own.
struct Conversation {
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    home: tempfile::TempDir,
}

impl Conversation {
    async fn new() -> Self {
        let (session, mut turn) = crate::session::tests::make_session_and_context().await;
        let home = tempfile::tempdir().expect("data folder");
        let mut config = (*turn.config).clone();
        config.codex_home =
            AbsolutePathBuf::from_absolute_path(home.path()).expect("an absolute path");
        turn.config = Arc::new(config);
        Self {
            session: Arc::new(session),
            turn: Arc::new(turn),
            home,
        }
    }

    /// Calls slow thinking's copy of the tool as the model's call `call_id`.
    fn call(&self, call_id: &str, arguments: Value) -> Result<Value, String> {
        self.call_copy(&ScheduleHandler::new(), call_id, arguments)
    }

    /// Calls fast thinking's copy of the tool as the model's call `call_id`.
    fn call_fast(&self, call_id: &str, arguments: Value) -> Result<Value, String> {
        self.call_copy(&ScheduleHandler::for_fast_thinking(), call_id, arguments)
    }

    /// Calls slow thinking's copy of the tool as the model's call `call_id`, at `now_ms`.
    fn call_at(&self, now_ms: i64, call_id: &str, arguments: Value) -> Result<Value, String> {
        self.call_copy_at(&ScheduleHandler::new(), now_ms, call_id, arguments)
    }

    /// Calls fast thinking's copy of the tool as the model's call `call_id`, at `now_ms`.
    fn call_fast_at(&self, now_ms: i64, call_id: &str, arguments: Value) -> Result<Value, String> {
        self.call_copy_at(
            &ScheduleHandler::for_fast_thinking(),
            now_ms,
            call_id,
            arguments,
        )
    }

    fn call_copy(
        &self,
        handler: &ScheduleHandler,
        call_id: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        self.call_copy_at(handler, SystemClock.now_ms(), call_id, arguments)
    }

    fn call_copy_at(
        &self,
        handler: &ScheduleHandler,
        now_ms: i64,
        call_id: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        let invocation = ToolInvocation {
            session: Arc::clone(&self.session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                &self.turn,
            )),
            turn: Arc::clone(&self.turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: call_id.to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        };
        let args: ScheduleArgs = serde_json::from_value(arguments).map_err(|e| e.to_string())?;
        handler
            .act_at(&invocation, args, now_ms)
            .map_err(|error| error.to_string())
    }

    /// The ids of the proposals open at `now_ms`.
    fn open_at(&self, now_ms: i64) -> Vec<String> {
        ScheduleHandler::open_proposals_at(&self.session, now_ms)
            .into_iter()
            .map(|proposal| proposal.proposal_id)
            .collect()
    }

    fn kept(&self) -> Vec<Job> {
        JobStore::new(self.home.path().join("schedules"))
            .list()
            .expect("the schedules can be read")
    }

    /// Proposes a change of what a schedule runs or when, and keeps it after the user agrees;
    /// the kept schedule.
    fn update_agreed(&self, call_id: &str, arguments: Value) -> Value {
        let proposed = self.call(call_id, arguments).expect("a proposal");
        assert_eq!(proposed["kept"], json!(false), "{proposed}");
        self.user_speaks();
        self.call(
            &format!("{call_id}-agreed"),
            json!({ "action": "confirm", "proposal_id": call_id }),
        )
        .expect("kept")["schedule"]
            .clone()
    }

    /// The user says something, while no background work waits.
    fn user_speaks(&self) {
        UserAnswers::of(&self.session).user_spoke(Vec::new());
    }
}

const HOUR_MS: i64 = 60 * 60 * 1000;

fn confirm(proposal_id: &str) -> Value {
    json!({ "action": "confirm", "proposal_id": proposal_id })
}

fn reminder_in_an_hour() -> Value {
    json!({
        "action": "create",
        "name": "Stretch in an hour",
        "when": { "kind": "in", "duration": "1h" },
        "reminder": "Stretch",
    })
}

#[tokio::test]
async fn create_stores_nothing_and_returns_the_definition() {
    let conversation = Conversation::new().await;
    let proposed = conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");

    assert_eq!(conversation.kept(), Vec::new());
    assert_eq!(
        (
            &proposed["proposal_id"],
            &proposed["kept"],
            &proposed["name"],
            &proposed["kind"],
            &proposed["time_zone"],
            &proposed["what"],
        ),
        (
            &json!("create-1"),
            &json!(false),
            &json!("Stretch in an hour"),
            &json!("reminder"),
            &json!(codex_scheduler::user_zone()),
            &json!({ "kind": "reminder", "text": "Stretch" }),
        )
    );
    assert_eq!(
        proposed["next_runs"].as_array().map(Vec::len),
        Some(1),
        "a one-shot runs once: {proposed}"
    );
    assert!(
        proposed["next_step"]
            .as_str()
            .is_some_and(|step| step.contains("agrees"))
    );
}

#[tokio::test]
async fn confirm_without_the_users_words_is_refused() {
    let conversation = Conversation::new().await;
    // The user asked before the proposal; those words do not agree to it.
    conversation.user_speaks();
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");

    // As in a turn a report started: no words from the user since the proposal.
    let refused = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect_err("refused");
    assert!(refused.contains("has not agreed"), "{refused}");
    assert_eq!(conversation.kept(), Vec::new());

    let unknown = conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "create-9" }),
        )
        .expect_err("no such proposal");
    assert!(unknown.contains("no proposal"), "{unknown}");
}

/// Fast thinking's copy keeps the guard: only the user's words since the proposal agree to it,
/// as in a turn a report started, and words before it never do.
#[tokio::test]
async fn a_fast_confirm_without_words_since_is_refused() {
    let conversation = Conversation::new().await;
    conversation.user_speaks();
    conversation
        .call_fast("create-1", reminder_in_an_hour())
        .expect("a proposal");

    let refused = conversation
        .call_fast(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect_err("refused");
    assert!(refused.contains("has not agreed"), "{refused}");
    assert_eq!(conversation.kept(), Vec::new());

    // Once the user has agreed since, fast thinking keeps it.
    conversation.user_speaks();
    let confirmed = conversation
        .call_fast(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    assert_eq!(confirmed["kept"], json!(true));
    assert_eq!(conversation.kept().len(), 1);
}

/// Fast thinking's copy refuses pausing, resuming and removing, which act at once, and changes
/// nothing; slow thinking's copy still does them.
#[tokio::test]
async fn the_fast_copy_refuses_actions_it_does_not_offer() {
    let conversation = Conversation::new().await;
    conversation
        .call_fast("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call_fast(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    let id = conversation.kept()[0].id.clone();

    for action in ["pause", "resume", "remove"] {
        let refused = conversation
            .call_fast(
                &format!("{action}-1"),
                json!({ "action": action, "schedule_id": id }),
            )
            .expect_err("refused");
        assert!(
            refused.contains("not available here"),
            "{action}: {refused}"
        );
        assert!(refused.contains("Think deeper"), "{action}: {refused}");
    }
    let kept = conversation.kept();
    assert_eq!(
        (kept.len(), kept[0].id.as_str(), kept[0].enabled),
        (1, id.as_str(), true)
    );
    let listed = conversation
        .call_fast("list-1", json!({ "action": "list" }))
        .expect("listed");
    assert_eq!(listed[0]["id"], json!(id));

    conversation
        .call("pause-2", json!({ "action": "pause", "schedule_id": id }))
        .expect("paused by slow thinking");
    assert!(!conversation.kept()[0].enabled);
}

#[tokio::test]
async fn confirm_after_the_user_speaks_stores_the_job() {
    let conversation = Conversation::new().await;
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();

    let confirmed = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    let kept = conversation.kept();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (
            kept[0].name.as_str(),
            &kept[0].payload,
            kept[0].enabled,
            &confirmed["kept"],
            &confirmed["schedule"]["id"],
        ),
        (
            "Stretch in an hour",
            &Payload::Reminder {
                text: "Stretch".to_string()
            },
            true,
            &json!(true),
            &json!(kept[0].id),
        )
    );
    assert!(matches!(kept[0].schedule, Schedule::At { .. }));

    // A proposal is kept once.
    let again = conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect_err("already kept");
    assert!(again.contains("no proposal"), "{again}");
    assert_eq!(conversation.kept().len(), 1);
}

/// A kept proposal, a new schedule or a change of one, is no longer open: the user's later words
/// are not taken as an answer to it, and their next input no longer carries its key.
#[tokio::test]
async fn a_kept_proposal_leaves_the_open_requests() {
    let conversation = Conversation::new().await;
    let answers = UserAnswers::of(&conversation.session);
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    assert!(answers.answered_request(&request_key("create-1")));
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    conversation.user_speaks();
    assert!(!answers.answered_request(&request_key("create-1")));

    let id = conversation.kept()[0].id.clone();
    conversation
        .call(
            "update-1",
            json!({
                "action": "update",
                "schedule_id": id,
                "when": { "kind": "every", "duration": "2h" },
            }),
        )
        .expect("a proposed change");
    conversation.user_speaks();
    assert!(answers.answered_request(&request_key("update-1")));
    conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "update-1" }),
        )
        .expect("kept");
    conversation.user_speaks();
    assert!(!answers.answered_request(&request_key("update-1")));
    assert_eq!(
        ScheduleHandler::open_proposals(&conversation.session),
        Vec::new()
    );
}

#[tokio::test]
async fn a_task_keeps_the_turns_folder_conversation_and_authority() {
    let conversation = Conversation::new().await;
    conversation
        .call(
            "create-1",
            json!({
                "action": "create",
                "name": "Summarize my inbox every weekday at 8",
                "when": { "kind": "cron", "expr": "0 8 * * 1-5" },
                "task": { "instruction": "Summarize my inbox", "attachments": ["notes.md"] },
            }),
        )
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");

    let kept = conversation.kept();
    let Payload::Task { task } = &kept[0].payload else {
        panic!("a task: {:?}", kept[0].payload);
    };
    let task: ScheduledTask = serde_json::from_value(task.clone()).expect("a kept task");
    #[allow(deprecated)]
    let cwd: PathBuf = conversation
        .turn
        .environments
        .local_environment_cwd()
        .unwrap_or_else(|| conversation.turn.cwd.clone())
        .into();
    assert_eq!(
        task,
        ScheduledTask {
            instruction: "Summarize my inbox".to_string(),
            executor: "codex".to_string(),
            app: None,
            browser: None,
            attachments: vec![cwd.join("notes.md")],
            cwd,
            conversation_id: conversation.session.thread_id.to_string(),
            authority: crate::executors::authority(&conversation.turn),
            goal: None,
        }
    );
    assert_eq!(
        kept[0].schedule,
        Schedule::Cron {
            expr: "0 8 * * 1-5".to_string(),
            tz: None,
        }
    );
}

/// A goal the user asked JT to keep trying for every morning, with its contract.
fn table_at_rosas_every_morning(task: Value) -> Value {
    json!({
        "action": "create",
        "name": "Try for a table at Rosa's every morning",
        "when": { "kind": "cron", "expr": "0 9 * * *" },
        "task": task,
    })
}

fn rosas_contract() -> GoalContract {
    GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7 is booked.".to_string(),
        verification: "The booking's confirmation.".to_string(),
        ..GoalContract::default()
    }
}

/// A goal's schedule goes through the same proposal as any task: nothing is kept until the
/// user agrees in their own words, and then it keeps the goal's objective and contract.
#[tokio::test]
async fn a_goal_task_is_proposed_and_kept_only_after_the_user_agrees() {
    let conversation = Conversation::new().await;
    let proposed = conversation
        .call(
            "create-1",
            table_at_rosas_every_morning(json!({
                "instruction": "  Book a table for two at Rosa's on Friday at 7  ",
                "strategy": "goal",
                "contract": serde_json::to_value(rosas_contract()).expect("a contract"),
            })),
        )
        .expect("a proposal");
    assert_eq!(
        (&proposed["kept"], conversation.kept()),
        (&json!(false), Vec::new())
    );
    let refused = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect_err("not agreed to");
    assert!(refused.contains("has not agreed"), "{refused}");
    assert_eq!(conversation.kept(), Vec::new());

    conversation.user_speaks();
    conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");

    let kept = conversation.kept();
    let Payload::Task { task } = &kept[0].payload else {
        panic!("a task: {:?}", kept[0].payload);
    };
    let task: ScheduledTask = serde_json::from_value(task.clone()).expect("a kept task");
    let goal = task.goal.clone().expect("a goal");
    assert_eq!(
        (
            task.instruction.as_str(),
            task.executor.as_str(),
            &goal.contract
        ),
        (
            "Book a table for two at Rosa's on Friday at 7",
            "codex",
            &rosas_contract()
        )
    );
    // What was put to the user is what is kept.
    let shown: ScheduledTask =
        serde_json::from_value(proposed["what"]["task"].clone()).expect("the proposed task");
    assert_eq!(shown, task);
}

/// A goal is for the coding agents, whose runs JT judges; JT's own agents only execute. A
/// contract belongs to a goal.
#[tokio::test]
async fn a_goal_is_for_a_coding_agent_and_a_contract_for_a_goal() {
    let conversation = Conversation::new().await;
    for (task, refusal) in [
        (
            json!({ "instruction": "Book Rosa's", "executor": "browser_use", "strategy": "goal" }),
            "browser_use only executes: leave out strategy",
        ),
        (
            json!({ "instruction": "Book Rosa's", "executor": "computer_use", "app": "Safari",
                    "strategy": "goal" }),
            "computer_use only executes: leave out strategy",
        ),
        (
            json!({ "instruction": "Book Rosa's",
                    "contract": serde_json::to_value(rosas_contract()).expect("a contract") }),
            "contract is only for strategy goal",
        ),
        (
            json!({ "instruction": "Book Rosa's", "strategy": "plan" }),
            "unknown strategy `plan`: use execute or goal",
        ),
        (
            json!({ "instruction": "   ", "strategy": "goal" }),
            "a task needs its instruction",
        ),
    ] {
        let refused = conversation
            .call("create-1", table_at_rosas_every_morning(task.clone()))
            .expect_err("refused");
        assert!(refused.contains(refusal), "{task}: {refused}");
    }
    assert_eq!(conversation.kept(), Vec::new());
}

#[tokio::test]
async fn a_briefing_is_a_scheduled_task_for_the_briefing_agent() {
    let conversation = Conversation::new().await;
    let instruction = "A briefing with the weather in Boston and the day's main news.";
    conversation
        .call(
            "create-1",
            json!({
                "action": "create",
                "name": "Morning briefing at 7",
                "when": { "kind": "cron", "expr": "0 7 * * *" },
                "task": { "instruction": instruction, "executor": "briefing" },
            }),
        )
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");

    let kept = conversation.kept();
    let Payload::Task { task } = &kept[0].payload else {
        panic!("a task: {:?}", kept[0].payload);
    };
    let task: ScheduledTask = serde_json::from_value(task.clone()).expect("a kept task");
    assert_eq!(
        (
            kept.len(),
            task.executor.as_str(),
            task.instruction.as_str(),
        ),
        (1, "briefing", instruction)
    );
}

#[tokio::test]
async fn a_briefing_with_an_app_or_a_browser_is_refused_when_proposed() {
    let conversation = Conversation::new().await;
    let briefing = |extra: Value| {
        let mut task = json!({
            "instruction": "A briefing with the weather in Boston and the news.",
            "executor": "briefing",
        });
        for (key, value) in extra.as_object().unwrap() {
            task[key] = value.clone();
        }
        conversation.call(
            "create-1",
            json!({
                "action": "create",
                "name": "Morning briefing at 7",
                "when": { "kind": "cron", "expr": "0 7 * * *" },
                "task": task,
            }),
        )
    };
    assert_eq!(
        (
            briefing(json!({ "app": "Weather" })),
            briefing(json!({ "browser": "user" })),
            briefing(json!({})).map(|proposal| proposal["kept"].clone()),
        ),
        (
            Err(
                "failed to parse function arguments: a briefing operates no app and no \
                 browser: leave out app and browser"
                    .to_string()
            ),
            Err(
                "failed to parse function arguments: a briefing operates no app and no \
                 browser: leave out app and browser"
                    .to_string()
            ),
            Ok(json!(false)),
        )
    );
}

#[tokio::test]
async fn an_update_of_what_runs_or_when_waits_for_the_users_words() {
    let conversation = Conversation::new().await;
    conversation
        .call(
            "create-1",
            json!({
                "action": "create",
                "name": "Summarize my inbox every weekday at 8",
                "when": { "kind": "cron", "expr": "0 8 * * 1-5" },
                "task": { "instruction": "Summarize my inbox" },
            }),
        )
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    let before = conversation.kept();
    let id = before[0].id.clone();

    // The task becomes a briefing every five minutes: a new spend, proposed and not kept.
    let proposed = conversation
        .call(
            "update-1",
            json!({
                "action": "update",
                "schedule_id": id,
                "when": { "kind": "cron", "expr": "*/5 * * * *" },
                "task": {
                    "instruction": "A briefing with the weather in Boston and the news.",
                    "executor": "briefing",
                },
            }),
        )
        .expect("a proposal");
    let unchanged = conversation.kept();
    let refused = conversation.call(
        "confirm-2",
        json!({ "action": "confirm", "proposal_id": "update-1" }),
    );
    conversation.user_speaks();
    conversation
        .call(
            "confirm-3",
            json!({ "action": "confirm", "proposal_id": "update-1" }),
        )
        .expect("changed");
    let changed = conversation.kept();
    let Payload::Task { task } = &changed[0].payload else {
        panic!("a task: {:?}", changed[0].payload);
    };
    // A new name alone is kept at once.
    let renamed = conversation
        .call(
            "update-2",
            json!({ "action": "update", "schedule_id": id, "name": "Briefing" }),
        )
        .expect("renamed");

    assert_eq!(
        (
            &proposed["kept"],
            &proposed["proposal_id"],
            unchanged == before,
            refused.is_err(),
            &task["executor"],
            &changed[0].schedule,
            &renamed["name"],
        ),
        (
            &json!(false),
            &json!("update-1"),
            true,
            true,
            &json!("briefing"),
            &Schedule::Cron {
                expr: "*/5 * * * *".to_string(),
                tz: None,
            },
            &json!("Briefing"),
        )
    );
}

#[tokio::test]
async fn list_update_pause_resume_remove() {
    let conversation = Conversation::new().await;
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    let id = conversation.kept()[0].id.clone();

    let listed = conversation
        .call("list-1", json!({ "action": "list" }))
        .expect("a list");
    assert_eq!(
        (
            listed.as_array().map(Vec::len),
            &listed[0]["id"],
            &listed[0]["kind"],
            &listed[0]["paused"],
        ),
        (Some(1), &json!(id), &json!("reminder"), &json!(false))
    );

    let updated = conversation.update_agreed(
        "update-1",
        json!({
            "action": "update",
            "schedule_id": id,
            "name": "Stretch every two hours",
            "when": { "kind": "every", "duration": "2h" },
        }),
    );
    assert_eq!(
        (&updated["name"], &updated["schedule"]),
        (&json!("Stretch every two hours"), &json!("every 2h"))
    );

    let paused = conversation
        .call("pause-1", json!({ "action": "pause", "schedule_id": id }))
        .expect("paused");
    assert_eq!(paused["paused"], json!(true));
    assert!(!conversation.kept()[0].enabled);

    let resumed = conversation
        .call("resume-1", json!({ "action": "resume", "schedule_id": id }))
        .expect("resumed");
    assert_eq!(resumed["paused"], json!(false));
    assert!(conversation.kept()[0].enabled);

    let removed = conversation
        .call("remove-1", json!({ "action": "remove", "schedule_id": id }))
        .expect("removed");
    assert_eq!(removed, json!({ "removed": id }));
    assert_eq!(conversation.kept(), Vec::new());

    let missing = conversation
        .call("pause-2", json!({ "action": "pause", "schedule_id": id }))
        .expect_err("gone");
    assert!(missing.contains("no schedule"), "{missing}");
}

#[tokio::test]
async fn each_watch_kind_can_be_created() {
    let conversation = Conversation::new().await;
    let folder = conversation.home.path().join("inbox");
    let watches = [
        json!({ "kind": "pageChange", "url": "https://example.com/news" }),
        json!({ "kind": "textAppears", "url": "https://example.com/shop", "text": "In stock" }),
        json!({ "kind": "textDisappears", "url": "https://example.com/shop", "text": "Sold out" }),
        json!({ "kind": "priceBelow", "url": "https://example.com/shop", "price": 20.0 }),
        json!({ "kind": "priceChange", "url": "https://example.com/shop", "percent": 10.0 }),
        json!({ "kind": "newFiles", "folder": folder }),
    ];
    for (n, watch) in watches.into_iter().enumerate() {
        let call_id = format!("create-{n}");
        let proposed = conversation
            .call(
                &call_id,
                json!({ "action": "create", "name": format!("Watch {n}"), "watch": watch }),
            )
            .unwrap_or_else(|error| panic!("{watch}: {error}"));
        assert_eq!(
            (&proposed["kind"], &proposed["schedule"], &proposed["what"]),
            (
                &json!("watch"),
                // Every 15 minutes when the user names no interval.
                &json!("every 15m"),
                &json!({ "kind": "watch", "check": watch }),
            )
        );
    }
    let every_hour = conversation
        .call(
            "create-hourly",
            json!({
                "action": "create",
                "name": "Watch the news hourly",
                "watch": { "kind": "pageChange", "url": "https://example.com/news" },
                "interval_minutes": 60,
            }),
        )
        .expect("a proposal");
    assert_eq!(every_hour["schedule"], json!("every 1h"));
}

#[tokio::test]
async fn watch_updates_keep_valid_intervals() {
    let conversation = Conversation::new().await;
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "create-1" }),
        )
        .expect("kept");
    let id = conversation.kept()[0].id.clone();
    let before = conversation.kept();
    conversation
        .call(
            "update-reminder",
            json!({ "action": "update", "schedule_id": id, "interval_minutes": 30 }),
        )
        .expect_err("interval_minutes is only for watches");
    assert_eq!(conversation.kept(), before);

    // A newly made watch needs repeated checks, even if the old job ran only once.
    let converted = conversation
        .call(
            "convert",
            json!({
                "action": "update", "schedule_id": id,
                "watch": { "kind": "pageChange", "url": "https://example.com/news" },
            }),
        )
        .expect("a watch");
    assert_eq!(converted["schedule"], json!("every 15m"));

    let before = conversation.kept();
    for when in [
        json!({ "kind": "in", "duration": "1h" }),
        json!({ "kind": "every", "duration": "1s" }),
    ] {
        conversation
            .call(
                "invalid-timing",
                json!({ "action": "update", "schedule_id": id, "when": when }),
            )
            .expect_err("watches use validated interval_minutes");
        assert_eq!(conversation.kept(), before);
    }

    conversation
        .call(
            "interval",
            json!({ "action": "update", "schedule_id": id, "interval_minutes": 60 }),
        )
        .expect("a new interval");
    let schedule = conversation.kept()[0].schedule.clone();
    let changed = conversation
        .call(
            "change-watch",
            json!({
                "action": "update", "schedule_id": id,
                "watch": { "kind": "pageChange", "url": "https://example.com/other" },
            }),
        )
        .expect("a changed watch with the same interval");
    assert_eq!(changed["schedule"], json!("every 1h"));
    assert_eq!(conversation.kept()[0].schedule, schedule);

    let converted = conversation.update_agreed(
        "convert-back",
        json!({
            "action": "update", "schedule_id": id,
            "reminder": "Stretch", "when": { "kind": "in", "duration": "1h" },
        }),
    );
    assert_eq!(converted["kind"], json!("reminder"));
    assert!(matches!(
        conversation.kept()[0].schedule,
        Schedule::At { .. }
    ));
}

#[tokio::test]
async fn a_watch_is_validated_by_the_watches_crate() {
    let conversation = Conversation::new().await;
    let refused = |watch: Value, interval: Option<u32>| {
        let mut arguments = json!({ "action": "create", "name": "A watch", "watch": watch });
        if let Some(interval) = interval {
            arguments["interval_minutes"] = json!(interval);
        }
        conversation
            .call("create-1", arguments)
            .expect_err("refused")
    };
    let page = json!({ "kind": "pageChange", "url": "https://example.com" });
    let cases = [
        (
            refused(
                json!({ "kind": "pageChange", "url": "http://127.0.0.1/" }),
                None,
            ),
            codex_watches::InvalidWatch::Url.to_string(),
        ),
        (
            refused(
                json!({ "kind": "textAppears", "url": "https://example.com", "text": " " }),
                None,
            ),
            codex_watches::InvalidWatch::Text.to_string(),
        ),
        (
            refused(
                json!({ "kind": "priceBelow", "url": "https://example.com", "price": -1.0 }),
                None,
            ),
            codex_watches::InvalidWatch::Price.to_string(),
        ),
        (
            refused(json!({ "kind": "newFiles", "folder": "Downloads" }), None),
            codex_watches::InvalidWatch::Folder.to_string(),
        ),
        (
            refused(page.clone(), Some(0)),
            codex_watches::InvalidWatch::Interval.to_string(),
        ),
        (
            refused(json!({ "kind": "stockPrice", "symbol": "JT" }), None),
            "not a watch".to_string(),
        ),
    ];
    for (error, reason) in cases {
        assert!(error.contains(&reason), "{error} should say {reason}");
    }
    // A watch runs on its interval, not at a time.
    let timed = conversation
        .call(
            "create-2",
            json!({
                "action": "create",
                "name": "A watch",
                "watch": page,
                "when": { "kind": "in", "duration": "1h" },
            }),
        )
        .expect_err("refused");
    assert!(timed.contains("leave out when"), "{timed}");
    assert_eq!(conversation.kept(), Vec::new());
}

/// Unanswered, a proposal stays open until its first run time: just before it, the user's words
/// still answer it and keep it.
#[tokio::test]
async fn a_proposal_stays_open_before_its_first_run_time() {
    let conversation = Conversation::new().await;
    let answers = UserAnswers::of(&conversation.session);
    let proposed_at = SystemClock.now_ms();
    conversation
        .call_at(proposed_at, "create-1", reminder_in_an_hour())
        .expect("a proposal");
    let before = proposed_at + HOUR_MS - 1;

    let open = conversation.open_at(before);
    conversation.user_speaks();
    let answered = answers.answered_request(&request_key("create-1"));
    let confirmed = conversation
        .call_at(before, "confirm-1", confirm("create-1"))
        .expect("kept");

    assert_eq!(
        (
            open,
            answered,
            &confirmed["kept"],
            conversation.kept().len()
        ),
        (vec!["create-1".to_string()], true, &json!(true), 1)
    );
}

/// At its first run time and after it, an unanswered proposal has expired: it is no longer open,
/// the user's next words don't carry its key, and a yes can't keep it.
#[tokio::test]
async fn a_proposal_expires_at_its_first_run_time() {
    for late_ms in [0, 1, HOUR_MS] {
        let conversation = Conversation::new().await;
        let answers = UserAnswers::of(&conversation.session);
        let proposed_at = SystemClock.now_ms();
        conversation
            .call_at(proposed_at, "create-1", reminder_in_an_hour())
            .expect("a proposal");
        let now = proposed_at + HOUR_MS + late_ms;

        let open = conversation.open_at(now);
        conversation.user_speaks();
        let answered = answers.answered_request(&request_key("create-1"));
        let refused = conversation
            .call_at(now, "confirm-1", confirm("create-1"))
            .expect_err("expired");

        assert_eq!(
            (open, answered, conversation.kept()),
            (Vec::<String>::new(), false, Vec::new()),
            "{late_ms} ms after the first run time"
        );
        assert!(refused.contains("lapsed"), "{late_ms} ms: {refused}");
    }
}

/// A yes the user gave while the proposal was open can't keep it once its first run time has
/// come, by either copy of the tool.
#[tokio::test]
async fn a_yes_cannot_keep_a_proposal_after_its_first_run_time() {
    for fast in [false, true] {
        let conversation = Conversation::new().await;
        let proposed_at = SystemClock.now_ms();
        conversation
            .call_at(proposed_at, "create-1", reminder_in_an_hour())
            .expect("a proposal");
        conversation.user_speaks();
        let first_run = proposed_at + HOUR_MS;
        let refused = if fast {
            conversation.call_fast_at(first_run, "confirm-1", confirm("create-1"))
        } else {
            conversation.call_at(first_run, "confirm-1", confirm("create-1"))
        }
        .expect_err("expired");

        assert!(refused.contains("lapsed"), "fast {fast}: {refused}");
        assert_eq!(conversation.kept(), Vec::new(), "fast {fast}");
        assert_eq!(conversation.open_at(proposed_at), Vec::<String>::new());
    }
}

/// A proposed change expires when the schedule would first run with it kept.
#[tokio::test]
async fn a_proposed_change_expires_at_the_changed_schedules_first_run() {
    let conversation = Conversation::new().await;
    conversation
        .call("create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call("confirm-1", confirm("create-1"))
        .expect("kept");
    let id = conversation.kept()[0].id.clone();
    let proposed_at = SystemClock.now_ms();
    conversation
        .call_at(
            proposed_at,
            "update-1",
            json!({
                "action": "update",
                "schedule_id": id,
                "when": { "kind": "every", "duration": "2h" },
            }),
        )
        .expect("a proposed change");

    assert_eq!(
        (
            conversation.open_at(proposed_at + 2 * HOUR_MS - 1),
            conversation.open_at(proposed_at + 2 * HOUR_MS),
        ),
        (vec!["update-1".to_string()], Vec::new())
    );
}

/// Left unanswered, a proposal leaves what waits for the user at its first run time by itself:
/// voice is no longer asked to confirm it, and the user's next words don't carry its key.
#[tokio::test]
async fn an_unanswered_proposal_leaves_what_waits_at_its_first_run_time_by_itself() {
    let conversation = Conversation::new().await;
    let answers = UserAnswers::of(&conversation.session);
    // Proposed almost an hour ago, so its first run is two seconds away.
    let proposed_at = SystemClock.now_ms() - HOUR_MS + 2_000;
    conversation
        .call_at(proposed_at, "create-1", reminder_in_an_hour())
        .expect("a proposal");
    let confirming = |awaiting: &[crate::awaiting_user::AwaitingUser]| {
        awaiting
            .iter()
            .any(crate::awaiting_user::AwaitingUser::is_approval)
    };
    let confirming_before =
        confirming(&crate::awaiting_user::awaiting_user_in(&conversation.session, &[]).await);

    tokio::time::sleep(Duration::from_secs(4)).await;
    // Read without expiring anything: only the timer has dropped it.
    let open = conversation.open_at(proposed_at);
    conversation.user_speaks();
    let answered = answers.answered_request(&request_key("create-1"));
    let confirming_after =
        confirming(&crate::awaiting_user::awaiting_user_in(&conversation.session, &[]).await);

    assert_eq!(
        (confirming_before, open, answered, confirming_after),
        (true, Vec::<String>::new(), false, false)
    );
}

/// Fast thinking's update keeps a schedule's kind: turning a task into a reminder or a watch is
/// refused with a word to think deeper and changes nothing, while a change within its kind still
/// goes to the user. Slow thinking's copy changes the kind.
#[tokio::test]
async fn the_fast_copy_keeps_a_schedules_kind() {
    let conversation = Conversation::new().await;
    conversation
        .call(
            "create-1",
            json!({
                "action": "create",
                "name": "Summarize my inbox every weekday at 8",
                "when": { "kind": "cron", "expr": "0 8 * * 1-5" },
                "task": { "instruction": "Summarize my inbox" },
            }),
        )
        .expect("a proposal");
    conversation.user_speaks();
    conversation
        .call("confirm-1", confirm("create-1"))
        .expect("kept");
    let before = conversation.kept();
    let id = before[0].id.clone();

    let into_reminder = conversation
        .call_fast(
            "update-1",
            json!({ "action": "update", "schedule_id": id, "reminder": "Check your inbox" }),
        )
        .expect_err("refused");
    let into_watch = conversation
        .call_fast(
            "update-2",
            json!({
                "action": "update",
                "schedule_id": id,
                "watch": { "kind": "pageChange", "url": "https://example.com/news" },
            }),
        )
        .expect_err("refused");
    let unchanged = conversation.kept() == before;
    let open_after_refusals = conversation.open_at(SystemClock.now_ms());
    let same_kind = conversation
        .call_fast(
            "update-3",
            json!({
                "action": "update",
                "schedule_id": id,
                "task": { "instruction": "Summarize my inbox and my calendar" },
            }),
        )
        .expect("a proposed change");
    let by_slow_thinking = conversation
        .call(
            "update-4",
            json!({ "action": "update", "schedule_id": id, "reminder": "Check your inbox" }),
        )
        .expect("changed");

    for refused in [&into_reminder, &into_watch] {
        assert!(refused.contains("Think deeper"), "{refused}");
        assert!(refused.contains("kind"), "{refused}");
    }
    assert_eq!(
        (
            unchanged,
            open_after_refusals,
            &same_kind["kept"],
            &by_slow_thinking["kind"],
            &conversation.kept()[0].payload,
        ),
        (
            true,
            Vec::<String>::new(),
            &json!(false),
            &json!("reminder"),
            &Payload::Reminder {
                text: "Check your inbox".to_string()
            },
        )
    );
}

/// A yes for a proposal that lapsed at its first run time is told so, whether the read that
/// expired it or the timer dropped it; an id that was never proposed, or a proposal the user
/// declined, keeps the plain refusal.
#[tokio::test]
async fn a_yes_after_a_proposal_lapsed_is_told_it_lapsed() {
    let conversation = Conversation::new().await;
    let proposed_at = SystemClock.now_ms();
    conversation
        .call_at(proposed_at, "create-1", reminder_in_an_hour())
        .expect("a proposal");
    conversation.user_speaks();
    let lapsed = conversation
        .call_at(proposed_at + HOUR_MS, "confirm-1", confirm("create-1"))
        .expect_err("lapsed");

    // Dropped by its timer: first run two seconds away.
    let timed_at = SystemClock.now_ms() - HOUR_MS + 2_000;
    conversation
        .call_at(timed_at, "create-2", reminder_in_an_hour())
        .expect("a proposal");
    tokio::time::sleep(Duration::from_secs(4)).await;
    conversation.user_speaks();
    let lapsed_by_timer = conversation
        .call_at(timed_at, "confirm-2", confirm("create-2"))
        .expect_err("lapsed");

    conversation
        .call("create-3", reminder_in_an_hour())
        .expect("a proposal");
    assert!(ScheduleHandler::drop_proposal(
        &conversation.session,
        "create-3"
    ));
    conversation.user_speaks();
    let declined = conversation
        .call("confirm-3", confirm("create-3"))
        .expect_err("declined");
    let unknown = conversation
        .call("confirm-4", confirm("create-9"))
        .expect_err("unknown");

    assert_eq!(
        (lapsed.as_str(), lapsed_by_timer.as_str()),
        (
            "That proposal lapsed at its first run time: create it again.",
            "That proposal lapsed at its first run time: create it again.",
        )
    );
    assert_eq!(
        (declined.as_str(), unknown.as_str()),
        (
            "no proposal has the id create-3: create it again",
            "no proposal has the id create-9: create it again",
        )
    );
    assert_eq!(conversation.kept(), Vec::new());
}
