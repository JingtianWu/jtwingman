use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::*;

#[test]
fn the_environment_is_what_follows_the_marker() {
    let mut output = b"Welcome back!\n".to_vec();
    output.extend_from_slice(ENVIRONMENT_MARKER);
    output.extend_from_slice(b"PATH=/usr/bin:/bin\0HOME=/Users/someone\0EQUATION=a=b\0\0");
    assert_eq!(
        parse_environment(&output),
        Some(BTreeMap::from([
            ("EQUATION".to_string(), "a=b".to_string()),
            ("HOME".to_string(), "/Users/someone".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]))
    );
    // A shell that printed no environment, or one without a `PATH`, says nothing.
    assert_eq!(parse_environment(b"PATH=/usr/bin\0"), None);
    let mut no_path = ENVIRONMENT_MARKER.to_vec();
    no_path.extend_from_slice(b"HOME=/Users/someone\0");
    assert_eq!(parse_environment(&no_path), None);
}

#[cfg(unix)]
#[tokio::test]
async fn the_users_shell_starts_from_the_session_not_from_jt() {
    let shell = Shell {
        shell_type: ShellType::Sh,
        shell_path: PathBuf::from("/bin/sh"),
    };
    let env = user_environment(&shell)
        .await
        .expect("the shell's environment");
    assert!(env.contains_key("PATH"));
    assert_eq!(env.get("HOME"), std::env::var("HOME").ok().as_ref());
    // Cargo's variables are this process's own, as JT's data folder and keys are JT's.
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    assert!(!env.contains_key("CARGO_PKG_NAME"));
}

fn store_anthropic(data: &Path, credential: ProfileCredential) {
    ProfileStore::new(data)
        .upsert("anthropic:default", credential)
        .expect("store");
}

#[test]
fn claude_code_gets_the_anthropic_credential_saved_in_jt() {
    let token = tempfile::tempdir().expect("data");
    store_anthropic(
        token.path(),
        ProfileCredential::Token {
            provider: "anthropic".to_string(),
            token: "sk-ant-oat01-setup".to_string(),
            expires: None,
            email: None,
            display_name: None,
        },
    );
    let key = tempfile::tempdir().expect("data");
    store_anthropic(
        key.path(),
        ProfileCredential::ApiKey {
            provider: "anthropic".to_string(),
            key: "sk-ant-api03-key".to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    );
    let none = tempfile::tempdir().expect("data");
    let user = BTreeMap::from([("HOME".to_string(), "/Users/someone".to_string())]);
    let with = |variable: &str, value: &str| {
        let mut env = user.clone();
        env.insert(variable.to_string(), value.to_string());
        env
    };
    assert_eq!(
        (
            with_executor_sign_in(token.path(), "claude", user.clone()),
            with_executor_sign_in(key.path(), "claude", user.clone()),
            with_executor_sign_in(none.path(), "claude", user.clone()),
        ),
        (
            with("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-setup"),
            with("ANTHROPIC_API_KEY", "sk-ant-api03-key"),
            user.clone(),
        )
    );
}

#[test]
fn a_sign_in_in_the_environment_or_another_executor_is_left_alone() {
    let data = tempfile::tempdir().expect("data");
    store_anthropic(
        data.path(),
        ProfileCredential::ApiKey {
            provider: "anthropic".to_string(),
            key: "sk-ant-api03-key".to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    );
    for variable in [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        for value in ["sk-ant-oat01-own", "0", "false"] {
            let own = BTreeMap::from([(variable.to_string(), value.to_string())]);
            assert_eq!(
                with_executor_sign_in(data.path(), "claude", own.clone()),
                own
            );
        }
    }
    for executor in ["codex", "gemini", "unknown"] {
        assert_eq!(
            with_executor_sign_in(data.path(), executor, BTreeMap::new()),
            BTreeMap::new()
        );
    }
}

#[test]
fn claude_code_disabled_cloud_providers_allow_the_saved_sign_in() {
    let data = tempfile::tempdir().expect("data");
    store_anthropic(
        data.path(),
        ProfileCredential::ApiKey {
            provider: "anthropic".to_string(),
            key: "sk-ant-api03-key".to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    );
    for variable in [
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        for value in ["", "0", "false", "no", "off", "FALSE", "Off"] {
            let env = BTreeMap::from([(variable.to_string(), value.to_string())]);
            let mut expected = env.clone();
            expected.insert(
                "ANTHROPIC_API_KEY".to_string(),
                "sk-ant-api03-key".to_string(),
            );
            assert_eq!(
                with_executor_sign_in(data.path(), "claude", env),
                expected,
                "{variable}={value}"
            );
        }
        for value in ["1", "true", "yes", "on", "TRUE", "On"] {
            let env = BTreeMap::from([(variable.to_string(), value.to_string())]);
            assert_eq!(
                with_executor_sign_in(data.path(), "claude", env.clone()),
                env,
                "{variable}={value}"
            );
        }
    }
}

#[test]
fn claude_code_sign_in_accepts_the_registry_executor_names() {
    let data = tempfile::tempdir().expect("data");
    store_anthropic(
        data.path(),
        ProfileCredential::ApiKey {
            provider: "anthropic".to_string(),
            key: "sk-ant-api03-key".to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    );
    let expected = BTreeMap::from([(
        "ANTHROPIC_API_KEY".to_string(),
        "sk-ant-api03-key".to_string(),
    )]);
    for executor in ["claude", "Claude", " CLAUDE "] {
        assert_eq!(
            codex_executor::executor(executor).expect("known").id,
            CLAUDE_CODE_EXECUTOR_ID
        );
        assert_eq!(
            with_executor_sign_in(data.path(), executor, BTreeMap::new()),
            expected,
            "{executor}"
        );
    }
}

fn build_log_task(conversation: ThreadId) -> ScheduledTask {
    ScheduledTask {
        instruction: "Summarize the build log".to_string(),
        executor: "claude".to_string(),
        app: None,
        browser: None,
        cwd: PathBuf::from("/work"),
        attachments: vec![PathBuf::from("/work/build.log")],
        conversation_id: conversation.to_string(),
        authority: Authority::Reviewed,
        goal: None,
    }
}

#[test]
fn a_scheduled_task_is_kept_in_jts_own_shape() {
    let conversation = ThreadId::new();
    let task = build_log_task(conversation);
    let kept = serde_json::to_value(&task).expect("serializes");
    assert_eq!(
        kept,
        json!({
            "instruction": "Summarize the build log",
            "executor": "claude",
            "cwd": "/work",
            "attachments": ["/work/build.log"],
            "conversationId": conversation.to_string(),
            "authority": "reviewed",
        })
    );
    assert_eq!(
        serde_json::from_value::<ScheduledTask>(kept).expect("reads back"),
        task
    );
}

#[test]
fn a_scheduled_task_starts_with_its_saved_instruction_and_authority() {
    let conversation = ThreadId::new();
    let run = ScheduledRun {
        schedule_id: "sch_1".to_string(),
        name: "Summarize the build log every morning".to_string(),
        due_at: "2026-10-21 08:00 EDT".to_string(),
        late: false,
    };
    let work = build_log_task(conversation)
        .work(&run)
        .expect("a task to start");
    let arguments: serde_json::Value =
        serde_json::from_str(&work.call_arguments).expect("arguments are JSON");
    assert_eq!(
        Work {
            call_arguments: String::new(),
            ..work
        },
        Work {
            executor: "claude".to_string(),
            // Nobody is there when it runs, so its report is the result, not a plan.
            instruction: format!("Summarize the build log\n\n{UNATTENDED_RUN}"),
            app: None,
            browser: None,
            cwd: PathBuf::from("/work"),
            attachments: vec![PathBuf::from("/work/build.log")],
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: Authority::Reviewed,
            conversation,
            // No model call asked for it, so its news goes by the work's own id.
            call_id: None,
            call_arguments: String::new(),
        }
    );
    assert_eq!(
        arguments,
        json!({
            "instruction": "Summarize the build log",
            "executor": "claude",
            "attachments": ["/work/build.log"],
            "schedule": {
                "id": "sch_1",
                "name": "Summarize the build log every morning",
                "due_at": "2026-10-21 08:00 EDT",
                "late": false,
            },
        })
    );
}

#[test]
fn a_late_task_carries_its_due_time() {
    let run = ScheduledRun {
        schedule_id: "sch_1".to_string(),
        name: "Summarize the build log every morning".to_string(),
        due_at: "2026-10-21 08:00 EDT".to_string(),
        late: true,
    };
    let work = build_log_task(ThreadId::new())
        .work(&run)
        .expect("a task to start");
    let arguments: serde_json::Value =
        serde_json::from_str(&work.call_arguments).expect("arguments are JSON");
    assert_eq!(
        arguments["schedule"],
        json!({
            "id": "sch_1",
            "name": "Summarize the build log every morning",
            "due_at": "2026-10-21 08:00 EDT",
            "late": true,
        })
    );
}

#[test]
fn a_task_kept_for_no_conversation_does_not_start() {
    let task = ScheduledTask {
        conversation_id: "thread-1".to_string(),
        ..build_log_task(ThreadId::new())
    };
    let run = ScheduledRun {
        schedule_id: "sch_1".to_string(),
        name: "Summarize the build log".to_string(),
        due_at: "2026-10-21 08:00 EDT".to_string(),
        late: false,
    };
    assert_eq!(
        task.work(&run),
        Err(WorkError::Invalid(
            "the task's conversation `thread-1` is not a conversation id".to_string()
        ))
    );
}

/// A briefing is written for the day it runs: a late run or a retry is never told the day it
/// was due. The worker is told the time it starts, in the user's zone.
#[test]
fn a_briefing_run_is_told_when_it_runs_not_when_it_was_due() {
    let briefing = ScheduledTask {
        instruction: "A briefing with the weather in Boston and the day's main news.".to_string(),
        executor: "briefing".to_string(),
        ..build_log_task(ThreadId::new())
    };
    let run = ScheduledRun {
        schedule_id: "sch_1".to_string(),
        name: "every morning at 7".to_string(),
        due_at: "2026-10-24 07:00 EDT".to_string(),
        late: true,
    };
    let work = briefing.work(&run).expect("a briefing to start");
    // 2026-10-26 12:15 UTC.
    let monday = 1_793_016_900_000;
    assert_eq!(
        (work.instruction, briefing_clock(monday, "America/New_York"),),
        (
            format!(
                "A briefing with the weather in Boston and the day's main news.\n\n{UNATTENDED_RUN}"
            ),
            "It is now 2026-10-26 08:15 EDT, the user's local time: the briefing is for this \
             day."
                .to_string(),
        )
    );
}

/// A read-only sandbox means no work starts in a mode that writes, whoever decides its
/// requests: the user, or JT's reviewer when the conversation uses one.
#[test]
fn a_read_only_conversations_work_never_changes_anything_without_the_user() {
    let read_only = SandboxPolicy::ReadOnly {
        network_access: false,
    };
    let workspace = SandboxPolicy::new_workspace_write_policy();
    assert_eq!(
        [
            authority_of(
                &read_only,
                AskForApproval::OnRequest,
                /*reviewed*/ false
            ),
            authority_of(
                &read_only,
                AskForApproval::OnRequest,
                /*reviewed*/ true
            ),
            authority_of(&read_only, AskForApproval::Never, /*reviewed*/ false),
            authority_of(
                &workspace,
                AskForApproval::OnRequest,
                /*reviewed*/ false
            ),
            authority_of(
                &workspace,
                AskForApproval::OnRequest,
                /*reviewed*/ true
            ),
            authority_of(
                &SandboxPolicy::DangerFullAccess,
                AskForApproval::Never,
                /*reviewed*/ false
            ),
        ],
        [
            Authority::ReadOnly,
            Authority::ReadOnly,
            Authority::RefuseAll,
            Authority::AskUser,
            Authority::Reviewed,
            Authority::FullAccess,
        ]
    );
}

/// A shell that cannot say gives a minimal environment, never JT's own, and is asked again.
#[tokio::test(start_paused = true)]
async fn a_failed_shell_read_is_never_jts_environment_and_is_retried_after_a_while() {
    let cache = tokio::sync::Mutex::new(EnvironmentCache::default());
    let failed = environment_from(&cache, || async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        None
    })
    .await;
    let users = BTreeMap::from([
        (
            "PATH".to_string(),
            "/Users/someone/bin:/usr/bin".to_string(),
        ),
        ("EDITOR".to_string(), "vim".to_string()),
    ]);
    // Within the minute after a failed read, the shell is not asked again.
    tokio::time::advance(Duration::from_secs(59)).await;
    let probed = std::sync::atomic::AtomicBool::new(false);
    let soon = environment_from(&cache, || async {
        probed.store(true, std::sync::atomic::Ordering::Relaxed);
        Some(users.clone())
    })
    .await;
    let asked_soon = probed.load(std::sync::atomic::Ordering::Relaxed);
    tokio::time::advance(Duration::from_secs(1)).await;
    let asked_again = environment_from(&cache, || async { Some(users.clone()) }).await;
    tokio::time::advance(Duration::from_secs(600)).await;
    let kept = environment_from(&cache, || async { None }).await;

    // This process's own variables, as JT's `.env` keys are JT's, never reach the fallback.
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    assert!(
        failed
            .keys()
            .all(|name| name == "PATH" || SESSION_VARIABLES.contains(&name.as_str())),
        "{failed:?}"
    );
    assert_eq!(
        (
            failed.get("PATH").map(String::as_str),
            asked_soon,
            soon == failed,
            asked_again,
            kept
        ),
        (Some(STANDARD_PATH), false, true, users.clone(), users)
    );
}

/// Once the user leaves the mode that hands approvals to the reviewer, an executor's command
/// goes to the user.
#[tokio::test]
async fn the_reviewer_asks_the_user_once_the_conversation_stops_using_it() {
    let (session, _turn) = crate::session::tests::make_session_and_context().await;
    let session = Arc::new(session);
    let turn = session.new_default_turn().await.expect("turn");
    assert!(!approvals_reviewer::routes_to_reviewer(
        turn.approval_policy(),
        turn.config.approvals_reviewer
    ));

    let verdict = reviewer(&session)(CommandPermission {
        executor: "gemini".to_string(),
        command: vec!["rm".to_string(), "-rf".to_string(), "build".to_string()],
        cwd: PathBuf::from("/work"),
        title: Some("Remove the build folder".to_string()),
    })
    .await;

    assert_eq!(verdict, PermissionVerdict::Ask(REVIEWER_LEFT.to_string()));
}

fn rosas_goal() -> ScheduledGoal {
    ScheduledGoal {
        id: "goal_1".to_string(),
        contract: GoalContract {
            outcome: "A table for two at Rosa's on Friday at 7 is booked.".to_string(),
            verification: "The booking's confirmation.".to_string(),
            ..GoalContract::default()
        },
    }
}

/// A goal kept with a schedule: keep trying for a table at Rosa's.
fn rosas_task(conversation: ThreadId) -> ScheduledTask {
    ScheduledTask {
        instruction: "Book a table for two at Rosa's on Friday at 7".to_string(),
        executor: "codex".to_string(),
        attachments: Vec::new(),
        goal: Some(rosas_goal()),
        ..build_log_task(conversation)
    }
}

fn morning_run() -> ScheduledRun {
    ScheduledRun {
        schedule_id: "sch_1".to_string(),
        name: "Try for a table at Rosa's every morning".to_string(),
        due_at: "2026-10-21 09:00 EDT".to_string(),
        late: false,
    }
}

/// A run of goal `goal_id` of schedule `schedule_id` that stands at `status`, with `report` its
/// executor's last message.
fn goal_run(
    schedule_id: &str,
    goal_id: &str,
    status: DelegationStatus,
    report: Option<&str>,
) -> DelegationRecord {
    let mut record = DelegationRecord::new(
        "codex",
        PathBuf::from("/work"),
        "Book a table".to_string(),
        Strategy::Execute,
    );
    record.call_arguments =
        Some(json!({ "schedule": { "id": schedule_id, "goal": goal_id } }).to_string());
    record.status = status;
    record.last_message = report.map(str::to_string);
    record
}

const NO_TABLE_YET: &str = "No table on Friday at 7 yet; Rosa's is full until 9.";

/// Each run is told the goal's objective with its contract, below the newest report an earlier
/// run of the same goal left; it executes, and its arguments say which goal and which run it is.
#[test]
fn a_goal_run_carries_its_contract_and_the_last_report() {
    let conversation = ThreadId::new();
    let task = rosas_task(conversation);
    // Newest first, as JT lists its delegations.
    let records = vec![
        goal_run("sch_1", "goal_1", DelegationStatus::Idle, Some("  ")),
        goal_run(
            "sch_1",
            "goal_1",
            DelegationStatus::Idle,
            Some(NO_TABLE_YET),
        ),
        goal_run(
            "sch_1",
            "goal_1",
            DelegationStatus::Failed,
            Some("An older report."),
        ),
        goal_run(
            "sch_1",
            "goal_0",
            DelegationStatus::Idle,
            Some("An earlier goal's."),
        ),
        goal_run(
            "sch_2",
            "goal_1",
            DelegationStatus::Idle,
            Some("Another schedule's."),
        ),
    ];
    let runs = GoalRuns::of(&records, "sch_1", "goal_1");
    assert_eq!(
        runs,
        GoalRuns {
            count: 3,
            working: None,
            last_report: Some(NO_TABLE_YET.to_string()),
        }
    );

    let goal = rosas_goal();
    let work = task
        .work_with(
            &morning_run(),
            Some(&GoalRun {
                goal: &goal,
                number: runs.count + 1,
                previous: runs.last_report.as_deref(),
            }),
        )
        .expect("a run to start");
    let objective = "Book a table for two at Rosa's on Friday at 7\n\nCompletion contract:\n\
                     - Outcome: A table for two at Rosa's on Friday at 7 is booked.\n\
                     - Verification: The booking's confirmation.";
    assert_eq!(
        work.instruction,
        format!(
            "## Your previous run's output\nThe following is this job's most recent non-silent \
             output from a previous run. Use it for continuity: avoid repeating what was \
             already reported, and continue where the last run left off.\n\n```\n{NO_TABLE_YET}\n\
             ```\n\n{objective}\n\n{UNATTENDED_RUN}"
        )
    );
    assert_eq!(
        (work.executor.as_str(), work.strategy, work.contract),
        ("codex", Strategy::Execute, None)
    );
    let arguments: serde_json::Value =
        serde_json::from_str(&work.call_arguments).expect("arguments are JSON");
    assert_eq!(
        arguments["schedule"],
        json!({
            "id": "sch_1",
            "name": "Try for a table at Rosa's every morning",
            "due_at": "2026-10-21 09:00 EDT",
            "late": false,
            "goal": "goal_1",
            "run": 4,
        })
    );

    // The first run has no report before it.
    let first = task.work(&morning_run()).expect("a first run");
    assert_eq!(
        first.instruction,
        format!("{objective}\n\n{UNATTENDED_RUN}")
    );
    // The goal is kept with its task, and read back as it was.
    let kept = serde_json::to_value(&task).expect("serializes");
    assert_eq!(kept["goal"]["id"], json!("goal_1"));
    assert_eq!(
        serde_json::from_value::<ScheduledTask>(kept).expect("reads back"),
        task
    );
}

/// While an earlier run of the goal still works, or waits for the user who paused it, no new
/// run starts beside it. A run JT was stopped in the middle of no longer holds the next one
/// back.
#[test]
fn a_goal_run_waits_while_its_last_run_works() {
    for (status, holds) in [
        (DelegationStatus::Starting, true),
        (DelegationStatus::Running, true),
        (DelegationStatus::Waiting, true),
        (DelegationStatus::Paused, true),
        (DelegationStatus::Interrupted, false),
        (DelegationStatus::Idle, false),
        (DelegationStatus::Stopped, false),
        (DelegationStatus::Failed, false),
    ] {
        let earlier = goal_run("sch_1", "goal_1", status, None);
        let records = vec![
            earlier.clone(),
            goal_run(
                "sch_1",
                "goal_1",
                DelegationStatus::Idle,
                Some(NO_TABLE_YET),
            ),
        ];
        let runs = GoalRuns::of(&records, "sch_1", "goal_1");
        assert_eq!(
            (runs.count, runs.working),
            (2, holds.then(|| earlier.id.clone())),
            "{status:?}"
        );
    }
}

fn judged(verdict: GoalVerdict) -> Judgement {
    Judgement {
        verdict,
        reason: "the booking's confirmation is shown".to_string(),
        parse_failed: false,
        transport_failed: false,
    }
}

/// The goal's schedule, kept in a data folder of its own.
struct GoalSchedule {
    home: tempfile::TempDir,
    store: codex_scheduler::JobStore,
    inbox: codex_inbox::Inbox,
    job: codex_scheduler::Job,
}

impl GoalSchedule {
    fn new(goal: ScheduledGoal) -> Self {
        let home = tempfile::tempdir().expect("data folder");
        let store = codex_scheduler::JobStore::new(home.path().join("schedules"));
        let inbox = codex_inbox::Inbox::open(home.path().join("inbox"));
        let task = ScheduledTask {
            goal: Some(goal),
            ..rosas_task(ThreadId::new())
        };
        let job = codex_scheduler::Job::new(
            "Try for a table at Rosa's every morning".to_string(),
            codex_scheduler::Schedule::Cron {
                expr: "0 9 * * *".to_string(),
                tz: None,
            },
            codex_scheduler::Payload::Task {
                task: serde_json::to_value(&task).expect("a task"),
            },
            1_700_000_000_000,
        );
        store.save(&job).expect("kept");
        Self {
            home,
            store,
            inbox,
            job,
        }
    }

    /// Run `number` of goal `goal_1`, ended with `outcome`, told to the schedule.
    fn tell(&self, number: u32, outcome: &GoalRunOutcome) {
        GoalRunEnd {
            codex_home: self.home.path().to_path_buf(),
            schedule_id: self.job.id.clone(),
            goal: rosas_goal(),
            objective: "Book a table for two at Rosa's on Friday at 7".to_string(),
            number,
            delegation_id: "dlg_1".to_string(),
        }
        .tell(outcome, &self.store, &self.inbox, 1_700_000_100_000)
        .expect("told");
    }

    /// The schedule as kept now, and the news of run `number`: its kind and body.
    fn after(&self, number: u32) -> (Option<bool>, Option<(codex_inbox::ItemKind, String)>) {
        let enabled = self
            .store
            .load(&self.job.id)
            .expect("readable")
            .map(|job| job.enabled);
        let news = self
            .inbox
            .get(&codex_inbox::item_id(&goal_run_key(
                &self.job.id,
                "goal_1",
                number,
            )))
            .expect("readable")
            .map(|item| {
                assert_eq!(
                    (item.title.as_str(), item.schedule_id.as_deref()),
                    (self.job.name.as_str(), Some(self.job.id.as_str()))
                );
                (item.kind, item.body)
            });
        (enabled, news)
    }
}

/// After each run the judge decides: done ends the goal and its schedule; blocked pauses the
/// schedule for the user; continue or wait leaves the next run as scheduled, and so does a judge
/// that could not decide. A run the user stopped pauses the schedule unjudged. Each end is one
/// item; a schedule set to another goal meanwhile is left.
#[test]
fn after_a_run_the_judge_ends_pauses_or_keeps_the_goals_schedule() {
    let reason = "the booking's confirmation is shown";
    assert_eq!(
        [
            GoalVerdict::Done,
            GoalVerdict::Blocked,
            GoalVerdict::Continue,
            GoalVerdict::Wait(codex_executor::GoalWait::Seconds(600)),
        ]
        .map(|verdict| GoalRunOutcome::judged(&judged(verdict), 3)),
        [
            GoalRunOutcome::Met(reason.to_string()),
            GoalRunOutcome::Blocked(format!("judged unachievable: {reason}")),
            GoalRunOutcome::Open,
            GoalRunOutcome::Open,
        ]
    );
    // A judge that failed leaves the goal open.
    let unreachable = Judgement {
        verdict: GoalVerdict::Continue,
        reason: "judge error: no answer within 30 seconds".to_string(),
        parse_failed: false,
        transport_failed: true,
    };
    assert_eq!(
        GoalRunOutcome::judged(&unreachable, 3),
        GoalRunOutcome::Open
    );

    let open = GoalSchedule::new(rosas_goal());
    open.tell(3, &GoalRunOutcome::Open);
    assert_eq!(open.after(3), (Some(true), None));

    let met = GoalSchedule::new(rosas_goal());
    met.tell(3, &GoalRunOutcome::Met(reason.to_string()));
    assert_eq!(
        met.after(3),
        (
            None,
            Some((
                codex_inbox::ItemKind::Finished,
                format!("The goal is met: {reason}. Its schedule has ended.")
            ))
        )
    );

    let blocked = GoalSchedule::new(rosas_goal());
    blocked.tell(
        3,
        &GoalRunOutcome::Blocked("judged unachievable: Rosa's is closed on Friday".to_string()),
    );
    assert_eq!(
        blocked.after(3),
        (
            Some(false),
            Some((
                codex_inbox::ItemKind::Attention,
                "The goal is blocked: judged unachievable: Rosa's is closed on Friday. Its \
                 schedule is paused until you resume it."
                    .to_string()
            ))
        )
    );

    let stopped = GoalSchedule::new(rosas_goal());
    stopped.tell(3, &GoalRunOutcome::Stopped);
    assert_eq!(
        stopped.after(3),
        (
            Some(false),
            Some((
                codex_inbox::ItemKind::Attention,
                "You stopped its run, so the goal's schedule is paused until you resume it."
                    .to_string()
            ))
        )
    );

    // The user set the schedule to another goal while the run went.
    let replaced = GoalSchedule::new(ScheduledGoal {
        id: "goal_2".to_string(),
        ..rosas_goal()
    });
    replaced.tell(3, &GoalRunOutcome::Met(reason.to_string()));
    assert_eq!(replaced.after(3), (Some(true), None));
}

/// The backstop: the hundredth run that leaves the goal open ends it blocked, and its schedule
/// pauses for the user; a run before it goes on, and a met goal is met whenever.
#[test]
fn the_hundredth_run_without_done_ends_the_goal_blocked() {
    let budget = GoalRunOutcome::Blocked("run budget exhausted (100/100)".to_string());
    assert_eq!(
        [
            (GoalVerdict::Continue, 99),
            (GoalVerdict::Continue, 100),
            (
                GoalVerdict::Wait(codex_executor::GoalWait::Seconds(600)),
                100
            ),
            (GoalVerdict::Done, 100),
        ]
        .map(|(verdict, number)| GoalRunOutcome::judged(&judged(verdict), number)),
        [
            GoalRunOutcome::Open,
            budget.clone(),
            budget.clone(),
            GoalRunOutcome::Met("the booking's confirmation is shown".to_string()),
        ]
    );

    let schedule = GoalSchedule::new(rosas_goal());
    schedule.tell(100, &budget);
    assert_eq!(
        schedule.after(100),
        (
            Some(false),
            Some((
                codex_inbox::ItemKind::Attention,
                "The goal is blocked: run budget exhausted (100/100). Its schedule is paused \
                 until you resume it."
                    .to_string()
            ))
        )
    );
}

/// A `computer_use` delegation whose app is JT, by name or bundle id, never reaches the executor,
/// whoever asks for it; another app starts as before.
#[tokio::test]
async fn computer_use_for_jt_is_refused_before_it_starts() {
    let host = WorkHost {
        config: crate::config::test_config().await,
        agent_control: AgentControl::default(),
        shell: Arc::new(crate::shell::default_user_shell()),
        session: None,
    };
    let coding_agent = Caller::CodingAgent {
        executor: CLAUDE_CODE_EXECUTOR_ID.to_string(),
        delegation: "dlg_jt".to_string(),
        steps: crate::workers::CODING_AGENT_STEPS,
        work_time: crate::workers::CODING_AGENT_WORK_TIME,
    };
    let request = |app: &str, caller: &Caller| {
        let work = Work {
            executor: COMPUTER_USE_EXECUTOR_ID.to_string(),
            instruction: "Open the settings".to_string(),
            app: Some(app.to_string()),
            browser: None,
            cwd: PathBuf::from("/work"),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: Authority::AskUser,
            conversation: ThreadId::new(),
            call_id: None,
            call_arguments: "{}".to_string(),
        };
        worker_request(&host, work, WorkerProfile::ComputerUse, Vec::new(), caller)
            .map(|request| request.instruction)
    };
    let refused = |app: &str| {
        Err(WorkError::Refused(format!(
            "{app} is JT itself, and computer_use never acts on JT: give another app"
        )))
    };
    assert_eq!(
        [
            request("JT", &Caller::SlowThinking),
            request("/Applications/JT.app", &Caller::SlowThinking),
            request("com.jtwingman.jt", &Caller::SlowThinking),
            request("com.jtwingman.jt", &coding_agent),
            request("Notes", &Caller::SlowThinking),
        ],
        [
            refused("JT"),
            refused("/Applications/JT.app"),
            refused("com.jtwingman.jt"),
            refused("com.jtwingman.jt"),
            Ok("Application: Notes\n\nOpen the settings".to_string()),
        ]
    );
}

/// A data folder's settings and a thread manager on it, for starting work outside a turn.
async fn data_folder(folder: &std::path::Path) -> (Config, ThreadManager) {
    use core_test_support::PathBufExt;
    let mut config = crate::config::test_config().await;
    config.codex_home = folder.join("codex-home").abs();
    config.cwd = config.codex_home.clone();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    let threads = ThreadManager::with_models_provider_and_home_for_tests(
        codex_login::CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    (config, threads)
}

fn work(executor: &str, conversation: ThreadId) -> Work {
    Work {
        executor: executor.to_string(),
        instruction: "Fix the build".to_string(),
        app: (executor == COMPUTER_USE_EXECUTOR_ID).then(|| "Notes".to_string()),
        browser: None,
        cwd: PathBuf::from("/work"),
        attachments: Vec::new(),
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        conversation,
        call_id: None,
        call_arguments: "{}".to_string(),
    }
}

#[tokio::test]
async fn no_work_starts_while_everything_is_paused() {
    let folder = tempfile::tempdir().expect("tempdir");
    let (config, threads) = data_folder(folder.path()).await;
    codex_scheduler::pause(&config.codex_home, Some("going out"), /*now_ms*/ 1_000).expect("pause");

    let mut refusals = Vec::new();
    for executor in ["claude", COMPUTER_USE_EXECUTOR_ID, BROWSER_USE_EXECUTOR_ID] {
        refusals.push(start_work(&threads, &config, work(executor, ThreadId::new())).await);
    }

    let refused = Err(WorkError::Refused(PAUSED_REFUSAL.to_string()));
    assert_eq!(refusals, vec![refused.clone(), refused.clone(), refused]);
    assert_eq!(
        PAUSED_REFUSAL,
        "JT is paused; new work is on hold until you resume everything."
    );
    // Nothing was recorded as started.
    assert_eq!(
        manager(&config.codex_home, None)
            .list()
            .expect("delegations"),
        Vec::new()
    );
}

#[tokio::test]
async fn a_retry_is_refused_while_everything_is_paused() {
    let folder = tempfile::tempdir().expect("tempdir");
    let (config, threads) = data_folder(folder.path()).await;
    let store = DelegationStore::new(config.codex_home.join(DELEGATIONS_FOLDER).to_path_buf());
    let mut failed = DelegationRecord::new(
        COMPUTER_USE_EXECUTOR_ID,
        PathBuf::from("/work"),
        "Open the newest note".to_string(),
        Strategy::Execute,
    );
    failed.status = DelegationStatus::Failed;
    failed.conversation_id = Some(ThreadId::new().to_string());
    store.save(&failed).expect("save");
    codex_scheduler::pause(&config.codex_home, None, /*now_ms*/ 1_000).expect("pause");

    let retried = retry_work(&threads, &config, &failed.id, DelegationStatus::Failed).await;

    assert_eq!(
        (
            retried,
            manager(&config.codex_home, None)
                .get(&failed.id)
                .expect("record")
        ),
        (Err(WorkError::Refused(PAUSED_REFUSAL.to_string())), failed)
    );
}

/// Adapters whose Claude Code is core's stand-in agent.
fn stand_in_adapters() -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("adapters");
    let agent = codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_acp_agent.py")
        .expect("stand-in agent");
    let claude = folder.path().join("claude-agent-acp");
    std::fs::write(
        &claude,
        format!("#!/bin/sh\nexec python3 -I '{}'\n", agent.display()),
    )
    .expect("adapter");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    folder
}

/// Delegation `id` once `done` holds for it.
async fn record_when(
    manager: &ExecutorManager,
    id: &str,
    done: impl Fn(&DelegationRecord) -> bool,
) -> DelegationRecord {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let record = manager.get(id).expect("record");
            if done(&record) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the delegation got there")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pausing_everything_pauses_work_in_flight_and_resume_resumes_only_that() {
    let folder = tempfile::tempdir().expect("tempdir");
    let adapters = stand_in_adapters();
    let (mut config, _threads) = data_folder(folder.path()).await;
    config.executor_adapters_dir = Some(adapters.path().to_path_buf());
    let manager = manager(&config.codex_home, config.executor_adapters_dir.as_deref());
    let request = |instruction: &str| DelegateRequest {
        executor: "claude".to_string(),
        conversation_id: Some(ThreadId::new().to_string()),
        call_id: None,
        call_arguments: None,
        cwd: folder.path().to_path_buf(),
        instruction: instruction.to_string(),
        attachments: Vec::new(),
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        env: BTreeMap::from([(
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_default(),
        )]),
        agent: None,
    };
    // Waiting for the user's answer: in flight.
    let waiting = manager.delegate(request("Run ls")).await.expect("delegate");
    record_when(&manager, &waiting.id, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    // Paused by the user before everything was.
    let users = manager
        .delegate(request("Run pwd"))
        .await
        .expect("delegate");
    record_when(&manager, &users.id, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    manager
        .control(
            &users.id,
            UserControl::Pause,
            DelegationStatus::Waiting,
            &BTreeMap::new(),
        )
        .await
        .expect("the user's pause");
    // Done already.
    let done = manager.delegate(request("Fix it")).await.expect("delegate");
    record_when(&manager, &done.id, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    let (state, not_paused) = pause_everything(&config, Some("going out"))
        .await
        .expect("pause everything");
    let paused =
        [&waiting.id, &users.id, &done.id].map(|id| manager.get(id).expect("record").status);
    // Pausing again keeps the pause as it was.
    let again = pause_everything(&config, Some("again"))
        .await
        .expect("again");
    let resumed = resume_everything(&config).await.expect("resume everything");
    let goes_on = record_when(&manager, &waiting.id, |record| {
        record.status != DelegationStatus::Paused
    })
    .await;

    assert_eq!(
        (
            state.reason.as_deref(),
            state.paused_work.clone(),
            not_paused,
            paused,
        ),
        (
            Some("going out"),
            vec![waiting.id.clone()],
            Vec::<String>::new(),
            [
                DelegationStatus::Paused,
                DelegationStatus::Paused,
                DelegationStatus::Idle
            ],
        )
    );
    assert_eq!(again, (state.clone(), Vec::new()));
    assert_eq!(resumed, Some(state));
    assert_ne!(goes_on.status, DelegationStatus::Paused);
    // Only the switch's own pause was resumed.
    assert_eq!(
        (
            manager.get(&users.id).expect("record").status,
            manager.get(&done.id).expect("record").status,
            codex_scheduler::is_paused(&config.codex_home),
        ),
        (DelegationStatus::Paused, DelegationStatus::Idle, false)
    );
    for id in [&waiting.id, &users.id, &done.id] {
        let _ = manager
            .control(
                id,
                UserControl::Stop,
                manager.get(id).expect("record").status,
                &BTreeMap::new(),
            )
            .await;
    }
}

#[tokio::test]
async fn pausing_everything_includes_work_still_starting() {
    let folder = tempfile::tempdir().expect("tempdir");
    let adapters = stand_in_adapters();
    let (mut config, threads) = data_folder(folder.path()).await;
    config.executor_adapters_dir = Some(adapters.path().to_path_buf());
    let adapter = adapters.path().join("claude-agent-acp");
    let original = std::fs::read_to_string(&adapter).expect("adapter");
    let starting = folder.path().join("starting");
    let release = folder.path().join("release");
    std::fs::write(
        &adapter,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\n{}",
            starting.display(),
            release.display(),
            original.trim_start_matches("#!/bin/sh\n"),
        ),
    )
    .expect("delayed adapter");
    let mut request = work("claude", ThreadId::new());
    request.cwd = folder.path().to_path_buf();
    request.instruction = "Run ls".to_string();
    let start = start_work(&threads, &config, request);
    tokio::pin!(start);
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::select! {
            result = &mut start => panic!("work finished starting before release: {result:?}"),
            () = async {
                while !starting.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
        // Poll the pause while the adapter has not yet answered initialize. It must include
        // this admitted work even though the manager has no record of it yet.
        let pause = pause_everything(&config, None);
        tokio::pin!(pause);
        let early = tokio::select! {
            biased;
            result = &mut pause => Some(result),
            () = std::future::ready(()) => None,
        };
        std::fs::write(&release, "").expect("release startup");
        let record = start.await.expect("started");
        let (state, failed) = match early {
            Some(result) => result,
            None => pause.await,
        }
        .expect("pause");
        let manager = manager(&config.codex_home, config.executor_adapters_dir.as_deref());
        let status = manager.get(&record.id).expect("record").status;
        let _ = manager
            .control(&record.id, UserControl::Stop, status, &BTreeMap::new())
            .await;
        assert_eq!(
            (status, state.paused_work, failed),
            (DelegationStatus::Paused, vec![record.id], Vec::new())
        );
    })
    .await
    .expect("start and pause finish");
}

#[tokio::test]
async fn a_failed_resume_keeps_the_switch_and_reports_the_task() {
    let folder = tempfile::tempdir().expect("tempdir");
    let adapters = stand_in_adapters();
    let (mut config, _threads) = data_folder(folder.path()).await;
    config.executor_adapters_dir = Some(adapters.path().to_path_buf());
    std::fs::write(
        adapters.path().join("claude-agent-acp"),
        "#!/bin/sh\nexit 1\n",
    )
    .expect("unavailable adapter");
    let mut record = DelegationRecord::new(
        "claude",
        folder.path().to_path_buf(),
        "Finish the work".to_string(),
        Strategy::Execute,
    );
    record.status = DelegationStatus::Paused;
    record.session_id = Some("earlier-session".to_string());
    DelegationStore::new(config.codex_home.join(DELEGATIONS_FOLDER).to_path_buf())
        .save(&record)
        .expect("paused work");
    codex_scheduler::pause(&config.codex_home, None, /*now_ms*/ 1_000).expect("pause");
    codex_scheduler::keep_paused_work(&config.codex_home, vec![record.id.clone()])
        .expect("keep work");
    let state = codex_scheduler::pause_state(&config.codex_home);

    let result = resume_everything(&config).await;

    assert!(matches!(result, Err(WorkError::Failed(message)) if message.contains(&record.id)));
    assert_eq!(codex_scheduler::pause_state(&config.codex_home), state);
}

#[tokio::test]
async fn resuming_everything_leaves_a_task_the_user_paused_again() {
    let folder = tempfile::tempdir().expect("tempdir");
    let (config, _threads) = data_folder(folder.path()).await;
    let store = DelegationStore::new(config.codex_home.join(DELEGATIONS_FOLDER).to_path_buf());
    let mut paused = DelegationRecord::new(
        "claude",
        PathBuf::from("/work"),
        "Fix the build".to_string(),
        Strategy::Execute,
    );
    paused.status = DelegationStatus::Paused;
    store.save(&paused).expect("save");
    let manager = manager(&config.codex_home, None);
    // The switch paused it; then the user resumed it and paused it again, on their own.
    codex_scheduler::pause(&config.codex_home, None, now_ms() - 1_000).expect("pause");
    codex_scheduler::keep_paused_work(&config.codex_home, vec![paused.id.clone()]).expect("keep");
    for action in [
        codex_executor::ControlAction::Pause,
        codex_executor::ControlAction::Resume,
        codex_executor::ControlAction::Pause,
    ] {
        manager.record_control(&paused.id, action, codex_executor::ControlBy::User);
    }

    let resumed = resume_everything(&config).await;

    assert_eq!(
        (
            resumed.map(|state| state.map(|state| state.paused_work)),
            manager.get(&paused.id).expect("record").status,
            codex_scheduler::is_paused(&config.codex_home),
        ),
        (
            Ok(Some(vec![paused.id.clone()])),
            DelegationStatus::Paused,
            false
        )
    );
}

#[test]
fn a_paused_list_that_cannot_be_kept_is_reported_and_the_switch_stays() {
    let folder = tempfile::tempdir().expect("tempdir");
    codex_scheduler::pause(folder.path(), None, /*now_ms*/ 1_000).expect("pause");
    let paused = vec!["dlg_a".to_string(), "dlg_b".to_string()];

    let kept = kept_or_reported(
        folder.path(),
        &paused,
        Err(std::io::Error::other("disk full")),
    );

    assert_eq!(
        (kept, codex_scheduler::is_paused(folder.path())),
        (
            Err(WorkError::Failed(
                "everything is paused, but the list of the tasks it paused could not be kept \
                 (disk full); resume these yourself when you resume everything: dlg_a, dlg_b"
                    .to_string()
            )),
            true
        )
    );
    // Kept, the list is in the switch.
    assert_eq!(kept_or_reported(folder.path(), &paused, Ok(())), Ok(()));
    assert_eq!(
        codex_scheduler::pause_state(folder.path()).map(|state| state.paused_work),
        Some(paused)
    );
}
