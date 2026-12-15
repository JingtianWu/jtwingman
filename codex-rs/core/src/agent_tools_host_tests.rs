use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::*;

fn record(status: DelegationStatus, last_message: Option<&str>) -> DelegationRecord {
    let mut record = DelegationRecord::new(
        COMPUTER_USE_EXECUTOR_ID,
        PathBuf::from("/work"),
        "Application: Numbers\n\nSum column B".to_string(),
        Strategy::Execute,
    );
    record.status = status;
    record.last_message = last_message.map(str::to_string);
    record
}

fn state(status: TaskStatus, message: Option<&str>, receipt: Option<&str>) -> TaskState {
    TaskState {
        status,
        message: message.map(str::to_string),
        receipt: receipt.map(str::to_string),
    }
}

#[test]
fn a_tasks_record_reads_as_its_callers_status() {
    let finished = |text: &str| record(DelegationStatus::Idle, Some(text));
    let mut failed = record(DelegationStatus::Failed, None);
    failed.last_error = Some("the executor exited".to_string());
    assert_eq!(
        [
            state_of(&record(DelegationStatus::Starting, None), false, None),
            state_of(&record(DelegationStatus::Running, None), false, None),
            state_of(&record(DelegationStatus::Waiting, None), false, None),
            state_of(&record(DelegationStatus::Paused, None), false, None),
            state_of(
                &finished("The sum is 42.\n\nReceipt: completed; 3 of 100 steps"),
                false,
                None
            ),
            state_of(
                &finished("Sign in.\n\nReceipt: needs input; 2 of 100 steps"),
                false,
                None
            ),
            state_of(
                &finished("Numbers quit.\n\nReceipt: failed; 4 of 100 steps"),
                false,
                None
            ),
            state_of(&failed, false, None),
            state_of(&record(DelegationStatus::Stopped, None), false, None),
            state_of(&record(DelegationStatus::Stopped, None), true, None),
            state_of(&record(DelegationStatus::Interrupted, None), false, None),
        ],
        [
            state(TaskStatus::Running, None, None),
            state(TaskStatus::Running, None, None),
            state(TaskStatus::WaitingForUser, None, None),
            state(TaskStatus::WaitingForUser, None, None),
            state(
                TaskStatus::Completed,
                Some("The sum is 42."),
                Some("completed; 3 of 100 steps")
            ),
            state(
                TaskStatus::NeedsInput,
                Some("Sign in."),
                Some("needs input; 2 of 100 steps")
            ),
            state(
                TaskStatus::Failed,
                Some("Numbers quit."),
                Some("failed; 4 of 100 steps")
            ),
            state(TaskStatus::Failed, Some("the executor exited"), None),
            state(TaskStatus::Cancelled(CancelledBy::User), None, None),
            state(TaskStatus::Cancelled(CancelledBy::Caller), None, None),
            state(TaskStatus::Failed, Some(RESTARTED), None),
        ]
    );
}

#[test]
fn no_desktop_tasks_while_the_caller_plans() {
    let mut caller = DelegationRecord::new(
        CLAUDE_CODE_EXECUTOR_ID,
        PathBuf::from("/work"),
        "Fix the app".to_string(),
        Strategy::Plan,
    );
    let desktop = TaskRequest::ComputerUse {
        app: "Numbers".to_string(),
        objective: "Sum column B".to_string(),
    };
    let web = TaskRequest::BrowserUse {
        objective: "Find the invoice".to_string(),
        browser: Browser::Jt,
    };
    assert_eq!(
        [
            refusal(&caller, &desktop, /*desktop_engine*/ true),
            refusal(&caller, &web, /*desktop_engine*/ true),
        ],
        [Some(PLANNING), Some(PLANNING)]
    );

    caller.strategy = Strategy::Execute;
    assert_eq!(
        [
            refusal(&caller, &desktop, /*desktop_engine*/ true),
            refusal(&caller, &web, /*desktop_engine*/ true),
        ],
        [None, None]
    );
}

#[test]
fn computer_use_without_a_desktop_engine_is_unavailable_while_browser_use_works() {
    let caller = DelegationRecord::new(
        CODEX_EXECUTOR_ID,
        PathBuf::from("/work"),
        "Fix the app".to_string(),
        Strategy::Execute,
    );
    assert_eq!(
        [
            refusal(
                &caller,
                &TaskRequest::ComputerUse {
                    app: "Numbers".to_string(),
                    objective: "Sum column B".to_string(),
                },
                /*desktop_engine*/ false,
            ),
            refusal(
                &caller,
                &TaskRequest::BrowserUse {
                    objective: "Find the invoice".to_string(),
                    browser: Browser::User,
                },
                /*desktop_engine*/ false,
            ),
        ],
        [Some(NO_DESKTOP), None]
    );
}

#[test]
fn a_task_waiting_for_the_desktop_reads_as_queued_behind_its_holder() {
    let holder = "computer_use task dlg_first for slow thinking (\"Tidy Notes.\")".to_string();
    assert_eq!(
        [
            state_of(
                &record(DelegationStatus::Running, None),
                false,
                Some((2, Some(holder.clone())))
            ),
            state_of(
                &record(DelegationStatus::Starting, None),
                false,
                Some((1, None))
            ),
            // Once it waits for the user or has ended, its record says so.
            state_of(
                &record(DelegationStatus::Waiting, None),
                false,
                Some((1, Some(holder.clone())))
            ),
        ],
        [
            state(
                TaskStatus::Queued {
                    position: 2,
                    holder: Some(holder),
                },
                None,
                None
            ),
            state(
                TaskStatus::Queued {
                    position: 1,
                    holder: None,
                },
                None,
                None
            ),
            state(TaskStatus::WaitingForUser, None, None),
        ]
    );
}

#[test]
fn a_caller_that_is_stopped_paused_or_ended_starts_nothing() {
    let web = TaskRequest::BrowserUse {
        objective: "Find the invoice".to_string(),
        browser: Browser::Jt,
    };
    let caller = |status| {
        let mut caller = DelegationRecord::new(
            CLAUDE_CODE_EXECUTOR_ID,
            PathBuf::from("/work"),
            "Fix the app".to_string(),
            Strategy::Execute,
        );
        caller.status = status;
        caller
    };
    // Authorization reads the caller's record at each call, whatever events were missed.
    assert_eq!(
        [
            DelegationStatus::Starting,
            DelegationStatus::Running,
            DelegationStatus::Waiting,
            DelegationStatus::Idle,
            DelegationStatus::Paused,
            DelegationStatus::Stopped,
            DelegationStatus::Failed,
            DelegationStatus::Interrupted,
        ]
        .map(|status| refusal(&caller(status), &web, /*desktop_engine*/ true)),
        [
            None,
            None,
            None,
            Some(TURN_ENDED),
            Some(NOT_WORKING),
            Some(NOT_WORKING),
            Some(NOT_WORKING),
            Some(NOT_WORKING),
        ]
    );
}

#[test]
fn between_its_turns_a_coding_agent_starts_nothing_and_keeps_its_grant_until_it_ends() {
    let desktop = TaskRequest::ComputerUse {
        app: "Numbers".to_string(),
        objective: "Sum column B".to_string(),
    };
    let web = TaskRequest::BrowserUse {
        objective: "Find the invoice".to_string(),
        browser: Browser::Jt,
    };
    let refusals = |caller: &DelegationRecord| {
        [&desktop, &web].map(|request| refusal(caller, request, /*desktop_engine*/ true))
    };
    // A turn, the time after it, the next turn, and the delegation's end: stopped, failed, or
    // closed with JT.
    let ends = [
        DelegationStatus::Stopped,
        DelegationStatus::Failed,
        DelegationStatus::Interrupted,
    ];
    let grants = Grants::default();
    let turn = ends.map(|_| coding_agent(DelegationStatus::Running));
    let tokens = turn.clone().map(|caller| grants.mint(grant_scope(&caller)));
    let mut seen = seen(turn.clone());
    let between = turn
        .clone()
        .map(|caller| saved_again(&caller, DelegationStatus::Idle));
    let next = between
        .clone()
        .map(|caller| saved_again(&caller, DelegationStatus::Running));
    let live = |grants: &Grants| {
        tokens
            .each_ref()
            .map(|token| grants.resolve(token.as_str()).is_some())
    };

    let during = turn.each_ref().map(refusals);
    for caller in &between {
        settle_grants(&grants, &mut seen, caller, Some(caller));
    }
    let after = (between.each_ref().map(refusals), live(&grants));
    for caller in &next {
        settle_grants(&grants, &mut seen, caller, Some(caller));
    }
    let again = (next.each_ref().map(refusals), live(&grants));
    for (caller, end) in next.iter().zip(ends) {
        let ended = saved_again(caller, end);
        settle_grants(&grants, &mut seen, &ended, Some(&ended));
    }

    assert_eq!(
        (during, after, again, live(&grants)),
        (
            [[None, None]; 3],
            ([[Some(TURN_ENDED), Some(TURN_ENDED)]; 3], [true; 3]),
            ([[None, None]; 3], [true; 3]),
            [false; 3],
        )
    );
}

#[test]
fn a_late_event_never_ends_a_newer_grant() {
    let caller = |status, attempt| {
        let mut caller = DelegationRecord::new(
            CLAUDE_CODE_EXECUTOR_ID,
            PathBuf::from("/work"),
            "Fix the app".to_string(),
            Strategy::Execute,
        );
        caller.status = status;
        caller.attempt = attempt;
        caller
    };
    let failed = caller(DelegationStatus::Failed, 1);
    let stopped = caller(DelegationStatus::Stopped, 1);
    let retried = caller(DelegationStatus::Running, 2);
    assert_eq!(
        [
            // The change is judged by the record as it is now, not as the event carried it.
            grant_change(&failed, Some(&retried)),
            grant_change(&stopped, Some(&retried)),
            grant_change(&failed, Some(&failed)),
            grant_change(&stopped, Some(&stopped)),
            grant_change(&stopped, None),
            grant_change(&caller(DelegationStatus::Idle, 1), None),
            grant_change(&caller(DelegationStatus::Interrupted, 1), None),
        ],
        [
            GrantChange::Resume,
            GrantChange::Resume,
            GrantChange::Revoke,
            GrantChange::Suspend,
            GrantChange::Suspend,
            GrantChange::Keep,
            GrantChange::Revoke,
        ]
    );
}

fn coding_agent(status: DelegationStatus) -> DelegationRecord {
    let mut record = DelegationRecord::new(
        CLAUDE_CODE_EXECUTOR_ID,
        PathBuf::from("/work"),
        "Fix the app".to_string(),
        Strategy::Execute,
    );
    record.status = status;
    record
}

/// The record as saved again later in `status`.
fn saved_again(record: &DelegationRecord, status: DelegationStatus) -> DelegationRecord {
    DelegationRecord {
        status,
        updated_at: record.updated_at + 1,
        ..record.clone()
    }
}

#[test]
fn a_failure_read_after_a_retry_ends_the_failed_run_s_grant() {
    let grants = Grants::default();
    let running = coding_agent(DelegationStatus::Running);
    let failed = saved_again(&running, DelegationStatus::Failed);
    let retried = DelegationRecord {
        attempt: 2,
        ..saved_again(&failed, DelegationStatus::Starting)
    };
    // The failed run's grant is still live, beside the retry's, when the failure is read.
    let failed_run = grants.mint(grant_scope(&running));
    let retry = grants.mint(grant_scope(&retried));
    let mut seen = seen([running]);

    let stop_tasks = settle_grants(&grants, &mut seen, &failed, Some(&retried));

    assert_eq!(
        (
            stop_tasks,
            [&failed_run, &retry].map(|token| grants.resolve(token.as_str()).is_some()),
        ),
        (Some(1), [false, true])
    );
}

#[test]
fn records_read_again_after_missed_events_act_only_where_they_changed() {
    let grants = Grants::default();
    // One coding agent failed long ago; another worked until the events were missed.
    let past = coding_agent(DelegationStatus::Failed);
    let working = coding_agent(DelegationStatus::Running);
    let failed = saved_again(&working, DelegationStatus::Failed);
    let grant = grants.mint(grant_scope(&working));
    let mut seen = seen([past.clone(), working]);

    let first =
        [&past, &failed].map(|record| settle_grants(&grants, &mut seen, record, Some(record)));
    let again =
        [&past, &failed].map(|record| settle_grants(&grants, &mut seen, record, Some(record)));

    assert_eq!(
        (first, again, grants.resolve(grant.as_str()).is_some()),
        ([None, Some(1)], [None, None], false)
    );
}

#[test]
fn a_revoke_or_suspend_leaves_the_grant_of_a_run_started_since_the_record_was_read() {
    let grants = Grants::default();
    let failing = coding_agent(DelegationStatus::Running);
    let failed = saved_again(&failing, DelegationStatus::Failed);
    let stopping = coding_agent(DelegationStatus::Running);
    let stopped = saved_again(&stopping, DelegationStatus::Stopped);
    // Each later run's grant is minted after its record was read as ended.
    let failed_run = grants.mint(grant_scope(&failing));
    let retry = grants.mint(grant_scope(&DelegationRecord {
        attempt: 2,
        ..failing.clone()
    }));
    let stopped_run = grants.mint(grant_scope(&stopping));
    let later_run = grants.mint(grant_scope(&DelegationRecord {
        attempt: 2,
        ..stopping.clone()
    }));
    let mut seen = seen([failing, stopping]);

    settle_grants(&grants, &mut seen, &failed, Some(&failed));
    settle_grants(&grants, &mut seen, &stopped, Some(&stopped));

    assert_eq!(
        [&failed_run, &retry, &stopped_run, &later_run]
            .map(|token| grants.resolve(token.as_str()).is_some()),
        [false, true, false, true]
    );
}

#[test]
fn an_ended_run_s_tasks_stop_however_late_its_end_is_read() {
    let grants = Grants::default();
    let caller = coding_agent(DelegationStatus::Running);
    let retried = DelegationRecord {
        attempt: 2,
        ..saved_again(&caller, DelegationStatus::Running)
    };
    // The events were missed: the records read again show only the retry.
    let mut seen = seen([caller.clone()]);
    let stop = settle_grants(&grants, &mut seen, &retried, Some(&retried));

    let task = |status| {
        let mut task = record(status, None);
        task.parent_id = Some(caller.id.clone());
        task
    };
    let first_run_s = task(DelegationStatus::Running);
    let finished = task(DelegationStatus::Idle);
    let retry_s = task(DelegationStatus::Running);
    let not_its = record(DelegationStatus::Running, None);
    let runs = HashMap::from([
        (first_run_s.id.clone(), 1),
        (finished.id.clone(), 1),
        (retry_s.id.clone(), 2),
        (not_its.id.clone(), 1),
    ])
    .into_iter()
    .map(|(id, caller)| {
        (
            id,
            TaskRun {
                caller,
                paused: false,
            },
        )
    })
    .collect();
    let records = [first_run_s.clone(), finished, retry_s, not_its];

    assert_eq!(
        (stop, tasks_to_stop(&records, &caller.id, 1, &runs)),
        (Some(1), vec![first_run_s.id])
    );
}

fn host(store: codex_executor::DelegationStore) -> Arc<Host> {
    let host = Arc::new(Host {
        manager: ExecutorManager::new(store, None, Default::default(), None),
        grants: Grants::default(),
        contexts: Mutex::default(),
        tasks: Mutex::default(),
        cancelled_by_caller: Mutex::default(),
        task_runs: TaskRuns::default(),
    });
    host.observe_task_runs();
    host
}

/// The runs `caller`'s tasks were registered with, while JT keeps any.
fn runs_of(host: &Host, caller: &str) -> Option<HashMap<String, u32>> {
    lock(&host.task_runs.0).get(caller).map(|tasks| {
        lock(&tasks.runs)
            .iter()
            .map(|(id, run)| (id.clone(), run.caller))
            .collect()
    })
}

fn register(host: &Host, caller: &str, task: &str, run: u32) {
    let tasks = host.task_runs.of(caller);
    lock(&tasks.runs).insert(
        task.to_string(),
        TaskRun {
            caller: run,
            paused: false,
        },
    );
}

#[tokio::test]
async fn ended_run_cleanup_waits_for_task_start_registration() {
    let data = tempfile::tempdir().unwrap();
    let host = host(codex_executor::DelegationStore::new(
        data.path().to_path_buf(),
    ));
    // A start holds this until the executor has published its task and its caller's run is
    // registered. Cleanup must not read an incomplete list or classify an unregistered task.
    let tasks = host.task_runs.of("caller");
    let starting = tasks.starting.lock().await;
    let cleanup = host.stop_children("caller", 1);
    tokio::pin!(cleanup);
    assert!(cleanup.as_mut().now_or_never().is_none());
    drop(starting);
    tokio::time::timeout(std::time::Duration::from_secs(1), cleanup)
        .await
        .expect("cleanup finishes once startup is registered");
}

#[tokio::test]
async fn a_queued_start_from_an_earlier_run_is_refused_after_retry() {
    let data = tempfile::tempdir().unwrap();
    let store = codex_executor::DelegationStore::new(data.path().to_path_buf());
    let caller = coding_agent(DelegationStatus::Running);
    store.save(&caller).unwrap();
    let host = host(store.clone());
    let scope = grant_scope(&caller);
    let tasks = host.task_runs.of(&caller.id);
    let starting = tasks.starting.lock().await;
    let start = host.start_task(
        &scope,
        TaskRequest::BrowserUse {
            objective: "Find the invoice".to_string(),
            browser: Browser::Jt,
        },
    );
    tokio::pin!(start);
    assert!(start.as_mut().now_or_never().is_none());
    store
        .save(&DelegationRecord {
            attempt: 2,
            ..caller
        })
        .unwrap();
    drop(starting);

    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(1), start)
            .await
            .expect("the queued start finishes"),
        Err(NOT_WORKING.to_string())
    );
}

#[tokio::test]
async fn one_coding_agent_s_start_never_holds_another_s_cleanup() {
    let data = tempfile::tempdir().unwrap();
    let host = host(codex_executor::DelegationStore::new(
        data.path().to_path_buf(),
    ));
    // Another coding agent's task is starting: its executor and MCP servers may take a while.
    let other = host.task_runs.of("other-caller");
    let _starting = other.starting.lock().await;

    let cleanup = host.stop_children("caller", 1);

    assert!(cleanup.now_or_never().is_some());
}

#[test]
fn a_task_s_run_is_forgotten_once_the_task_ends_and_its_caller_with_the_last() {
    let data = tempfile::tempdir().unwrap();
    let host = host(codex_executor::DelegationStore::new(
        data.path().to_path_buf(),
    ));
    let task = |id: &str, status| {
        let mut task = record(status, None);
        task.id = id.to_string();
        task.parent_id = Some("caller".to_string());
        task
    };
    register(&host, "caller", "finished", 1);
    register(&host, "caller", "working", 1);

    host.forget_ended(&task("finished", DelegationStatus::Idle));
    host.forget_ended(&task("working", DelegationStatus::Running));
    let one_left = runs_of(&host, "caller");
    host.forget_ended(&task("working", DelegationStatus::Failed));

    assert_eq!(
        (one_left, runs_of(&host, "caller")),
        (Some(HashMap::from([("working".to_string(), 1)])), None)
    );
}

#[tokio::test]
async fn an_ended_run_s_cleanup_forgets_that_run_s_tasks() {
    let data = tempfile::tempdir().unwrap();
    let host = host(codex_executor::DelegationStore::new(
        data.path().to_path_buf(),
    ));
    register(&host, "caller", "first-run-s", 1);
    register(&host, "caller", "retry-s", 2);

    host.stop_children("caller", 1).await;

    assert_eq!(
        runs_of(&host, "caller"),
        Some(HashMap::from([("retry-s".to_string(), 2)]))
    );
}

#[test]
fn an_unknown_task_is_never_taken_for_its_caller_s_earliest_run() {
    let mut task = record(DelegationStatus::Running, None);
    task.parent_id = Some("caller".to_string());

    assert_eq!(
        tasks_to_stop(&[task], "caller", 1, &HashMap::new()),
        Vec::<String>::new()
    );
}

#[test]
fn a_task_that_runs_again_belongs_to_its_caller_s_run_then() {
    let data = tempfile::tempdir().unwrap();
    let store = codex_executor::DelegationStore::new(data.path().to_path_buf());
    // The coding agent's first run started the task, which finished; then the agent was retried.
    let caller = DelegationRecord {
        attempt: 2,
        ..coding_agent(DelegationStatus::Running)
    };
    store.save(&caller).unwrap();
    let host = host(store);
    let mut task = record(DelegationStatus::Idle, None);
    task.parent_id = Some(caller.id.clone());
    register(&host, &caller.id, &task.id, 1);
    host.forget_ended(&task);

    // The user steers the finished task, so it runs again.
    task.status = DelegationStatus::Running;
    host.register_again(&task);
    let tasks = host.task_runs.of(&caller.id);
    let to_stop = tasks_to_stop(
        std::slice::from_ref(&task),
        &caller.id,
        1,
        &lock(&tasks.runs),
    );

    assert_eq!(
        (runs_of(&host, &caller.id).unwrap_or_default(), to_stop),
        (HashMap::from([(task.id, 2)]), Vec::<String>::new())
    );
}

#[test]
fn a_resumed_task_moves_to_the_current_caller_run_before_old_cleanup() {
    let data = tempfile::tempdir().unwrap();
    let store = codex_executor::DelegationStore::new(data.path().to_path_buf());
    let mut caller = coding_agent(DelegationStatus::Running);
    store.save(&caller).unwrap();
    let host = host(store.clone());
    let mut task = record(DelegationStatus::Paused, None);
    task.parent_id = Some(caller.id.clone());
    register(&host, &caller.id, &task.id, 1);
    host.register_again(&task);

    // The caller is retrying, but its old run's cleanup has not run yet.
    caller.attempt = 2;
    store.save(&caller).unwrap();
    task.status = DelegationStatus::Running;
    host.register_again(&task);

    assert_eq!(
        runs_of(&host, &caller.id),
        Some(HashMap::from([(task.id, 2)]))
    );
}

#[test]
fn an_uninterrupted_task_keeps_its_original_caller_run() {
    let data = tempfile::tempdir().unwrap();
    let store = codex_executor::DelegationStore::new(data.path().to_path_buf());
    let caller = DelegationRecord {
        attempt: 2,
        ..coding_agent(DelegationStatus::Running)
    };
    store.save(&caller).unwrap();
    let host = host(store);
    let mut task = record(DelegationStatus::Running, None);
    task.parent_id = Some(caller.id.clone());
    register(&host, &caller.id, &task.id, 1);

    host.register_again(&task);

    assert_eq!(
        runs_of(&host, &caller.id),
        Some(HashMap::from([(task.id, 1)]))
    );
}

#[tokio::test]
async fn a_task_end_is_forgotten_without_an_event_listener() {
    let data = tempfile::tempdir().unwrap();
    let store = codex_executor::DelegationStore::new(data.path().to_path_buf());
    let mut task = record(DelegationStatus::Running, None);
    task.parent_id = Some("caller".to_string());
    store.save(&task).unwrap();
    let host = host(store);
    register(&host, "caller", &task.id, 1);

    host.manager.stop(&task.id).await.unwrap();

    assert_eq!(runs_of(&host, "caller"), None);
}

/// A coding agent's tasks work within thirty minutes, its grant's and its retries' alike, three
/// times slow thinking's ten; `suite::worker_time_caps` shows a task's budget ending it as
/// having run out of time.
#[test]
fn a_coding_agents_tasks_get_thirty_minutes_of_work() {
    let mut caller = record(DelegationStatus::Running, None);
    caller.executor = CLAUDE_CODE_EXECUTOR_ID.to_string();
    let folder = tempfile::tempdir().expect("data folder");
    let manager = ExecutorManager::new(
        codex_executor::DelegationStore::new(folder.path().join("delegations")),
        None,
        std::collections::BTreeMap::new(),
        None,
    );
    let retried = crate::agent_tools_host::caller(&manager, &caller.id).budget();

    assert_eq!(
        (
            grant_scope(&caller).budget.work_time,
            retried.work_time,
            Caller::SlowThinking.budget().work_time,
        ),
        (
            std::time::Duration::from_secs(30 * 60),
            std::time::Duration::from_secs(30 * 60),
            std::time::Duration::from_secs(10 * 60),
        )
    );
}
