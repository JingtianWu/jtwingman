use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use pretty_assertions::assert_eq;

use super::*;
use crate::grants::TaskBudget;

/// A host that records what it is asked and whose tasks change only when a test says so.
pub(crate) struct StandInHost {
    /// Each task's caller delegation and state.
    tasks: Mutex<HashMap<TaskId, (String, watch::Sender<TaskState>)>>,
    starts: Mutex<Vec<(GrantScope, TaskRequest)>>,
    cancels: Mutex<Vec<(TaskId, CancelledBy)>>,
    next: AtomicUsize,
    /// The status a task starts in.
    initial: TaskStatus,
}

impl StandInHost {
    pub(crate) fn new(initial: TaskStatus) -> Arc<Self> {
        Arc::new(Self {
            tasks: Mutex::default(),
            starts: Mutex::default(),
            cancels: Mutex::default(),
            next: AtomicUsize::new(0),
            initial,
        })
    }

    pub(crate) fn set(&self, task: &TaskId, state: TaskState) {
        if let Some((_, sender)) = self.tasks.lock().expect("tasks").get(task) {
            sender.send_replace(state);
        }
    }

    pub(crate) fn starts(&self) -> Vec<(GrantScope, TaskRequest)> {
        self.starts.lock().expect("starts").clone()
    }

    pub(crate) fn cancels(&self) -> Vec<(TaskId, CancelledBy)> {
        self.cancels.lock().expect("cancels").clone()
    }
}

pub(crate) fn state(status: TaskStatus) -> TaskState {
    TaskState {
        status,
        message: None,
        receipt: None,
    }
}

impl TaskHost for StandInHost {
    fn start(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
    ) -> HostFuture<'_, Result<TaskId, String>> {
        let number = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let task = TaskId(format!("task-{number}"));
        let (sender, _) = watch::channel(state(self.initial.clone()));
        self.tasks
            .lock()
            .expect("tasks")
            .insert(task.clone(), (caller.delegation.clone(), sender));
        self.starts
            .lock()
            .expect("starts")
            .push((caller.clone(), request));
        Box::pin(async move { Ok(task) })
    }

    fn watch(
        &self,
        caller: &GrantScope,
        task: &TaskId,
    ) -> Result<watch::Receiver<TaskState>, String> {
        match self.tasks.lock().expect("tasks").get(task) {
            Some((delegation, sender)) if *delegation == caller.delegation => {
                Ok(sender.subscribe())
            }
            _ => Err(format!("You have no task {task}.")),
        }
    }

    fn cancel(&self, task: &TaskId, by: CancelledBy) -> HostFuture<'_, ()> {
        self.cancels
            .lock()
            .expect("cancels")
            .push((task.clone(), by));
        self.set(task, state(TaskStatus::Cancelled(by)));
        Box::pin(async {})
    }
}

pub(crate) fn scope(delegation: &str) -> GrantScope {
    GrantScope {
        delegation: delegation.to_string(),
        attempt: 1,
        conversation: "conversation-1".to_string(),
        caller_executor: "claude-code".to_string(),
        budget: TaskBudget {
            steps: 100,
            work_time: Duration::from_secs(30 * 60),
        },
    }
}

fn computer_use(objective: &str) -> TaskRequest {
    TaskRequest::ComputerUse {
        app: "Numbers".to_string(),
        objective: objective.to_string(),
    }
}

fn task(number: usize) -> TaskId {
    TaskId(format!("task-{number}"))
}

#[derive(Default)]
struct RecordedProgress(Mutex<Vec<(u32, String)>>);

impl Progress for RecordedProgress {
    fn report(&self, progress: u32, message: String) -> HostFuture<'_, ()> {
        self.0.lock().expect("progress").push((progress, message));
        Box::pin(async {})
    }
}

#[tokio::test(start_paused = true)]
async fn a_start_answers_within_the_bound_with_the_handle_and_status() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Calls::new(host.clone());
    let started = Instant::now();

    let outcome = calls
        .start(
            &scope("delegation-1"),
            computer_use("Sum column B"),
            &StartTicket::default(),
            &CancellationToken::new(),
            None,
        )
        .await;

    assert_eq!(
        outcome,
        CallOutcome::Answered(task(1), state(TaskStatus::Running))
    );
    assert_eq!(started.elapsed(), CALL_BOUND);
    assert_eq!(
        host.starts(),
        vec![(scope("delegation-1"), computer_use("Sum column B"))]
    );
}

#[tokio::test(start_paused = true)]
async fn task_wait_returns_the_final_result() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Arc::new(Calls::new(host.clone()));
    let caller = scope("delegation-1");
    calls
        .start(
            &caller,
            computer_use("Sum column B"),
            &StartTicket::default(),
            &CancellationToken::new(),
            None,
        )
        .await;
    let finished = TaskState {
        status: TaskStatus::Completed,
        message: Some("The sum is 42.".to_string()),
        receipt: Some("completed; 3 of 100 steps".to_string()),
    };
    let finishing = Arc::clone(&host);
    let result = finished.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(100)).await;
        finishing.set(&task(1), result);
    });
    let started = Instant::now();

    let outcome = calls
        .wait(&caller, task(1), &CancellationToken::new(), None)
        .await;

    assert_eq!(outcome, CallOutcome::Answered(task(1), finished));
    assert_eq!(started.elapsed(), Duration::from_secs(100));
}

#[tokio::test(start_paused = true)]
async fn a_call_answers_when_its_task_starts_waiting_for_the_user_but_a_later_wait_does_not() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Arc::new(Calls::new(host.clone()));
    let caller = scope("delegation-1");
    let asking = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        asking.set(&task(1), state(TaskStatus::WaitingForUser));
    });
    let started = Instant::now();

    let outcome = calls
        .start(
            &caller,
            computer_use("Send the invoice"),
            &StartTicket::default(),
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(
        (outcome, started.elapsed()),
        (
            CallOutcome::Answered(task(1), state(TaskStatus::WaitingForUser)),
            Duration::from_secs(10)
        )
    );

    // Waiting again while the user has not answered holds until the task moves on.
    let answering = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        answering.set(&task(1), state(TaskStatus::Completed));
    });
    let waited = Instant::now();
    let outcome = calls
        .wait(&caller, task(1), &CancellationToken::new(), None)
        .await;
    assert_eq!(
        (outcome, waited.elapsed()),
        (
            CallOutcome::Answered(task(1), state(TaskStatus::Completed)),
            Duration::from_secs(60)
        )
    );
}

#[tokio::test(start_paused = true)]
async fn progress_goes_out_on_each_change_and_while_nothing_changes_only_when_asked() {
    let host = StandInHost::new(TaskStatus::Queued {
        position: 1,
        holder: Some("task-0".to_string()),
    });
    let calls = Arc::new(Calls::new(host.clone()));
    let running = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        running.set(&task(1), state(TaskStatus::Running));
    });
    let progress = RecordedProgress::default();

    calls
        .start(
            &scope("delegation-1"),
            computer_use("Sum column B"),
            &StartTicket::default(),
            &CancellationToken::new(),
            Some(&progress),
        )
        .await;

    // Queued at 0 s, running at 10 s, then every 30 s until the bound at 240 s.
    let reports = progress.0.lock().expect("progress").clone();
    assert_eq!(
        reports
            .iter()
            .map(|(number, _)| *number)
            .collect::<Vec<_>>(),
        (1..=9).collect::<Vec<_>>()
    );
    assert_eq!(
        (reports[0].1.as_str(), reports[1].1.as_str()),
        (
            "Task task-1 is queued for the desktop at position 1, behind task-0.",
            "Task task-1 is running."
        )
    );

    // Without a progress token nothing is reported, and the call still answers.
    let quiet = calls
        .wait(
            &scope("delegation-1"),
            task(1),
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(
        quiet,
        CallOutcome::Answered(task(1), state(TaskStatus::Running))
    );
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_start_before_its_handle_is_returned_cancels_the_task() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Arc::new(Calls::new(host.clone()));
    let ticket = StartTicket::default();
    let cancelled = CancellationToken::new();
    let starting = Arc::clone(&calls);
    let start_ticket = ticket.clone();
    let start_cancelled = cancelled.clone();
    let start = tokio::spawn(async move {
        starting
            .start(
                &scope("delegation-1"),
                computer_use("Sum column B"),
                &start_ticket,
                &start_cancelled,
                None,
            )
            .await
    });
    tokio::time::sleep(Duration::from_secs(5)).await;

    // The client's `notifications/cancelled`: the request's token fires and the start is
    // cancelled.
    cancelled.cancel();
    calls.start_cancelled(&ticket).await;

    assert_eq!(start.await.expect("start"), CallOutcome::Interrupted);
    assert_eq!(host.cancels(), vec![(task(1), CancelledBy::Caller)]);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_or_dropped_wait_and_a_cancel_after_the_handle_cancel_nothing() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Arc::new(Calls::new(host.clone()));
    let caller = scope("delegation-1");
    let ticket = StartTicket::default();
    // The start answers at the bound: its handle is returned.
    calls
        .start(
            &caller,
            computer_use("Sum column B"),
            &ticket,
            &CancellationToken::new(),
            None,
        )
        .await;
    calls.start_cancelled(&ticket).await;

    // A wait whose client cancels it.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        calls.wait(&caller, task(1), &cancelled, None).await,
        CallOutcome::Interrupted
    );

    // A wait whose connection drops: its future is dropped.
    let waiting = Arc::clone(&calls);
    let waiter = caller.clone();
    let wait = tokio::spawn(async move {
        waiting
            .wait(&waiter, task(1), &CancellationToken::new(), None)
            .await
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    wait.abort();
    let _ = wait.await;

    assert_eq!(host.cancels(), Vec::new());
    assert_eq!(
        calls
            .wait(&caller, task(1), &CancellationToken::new(), None)
            .await,
        CallOutcome::Answered(task(1), state(TaskStatus::Running))
    );
}

#[tokio::test(start_paused = true)]
async fn reissued_start_returns_the_same_task() {
    let host = StandInHost::new(TaskStatus::Running);
    let calls = Arc::new(Calls::new(host.clone()));
    let caller = scope("delegation-1");
    let start = |calls: Arc<Calls>, caller: GrantScope, request: TaskRequest| async move {
        calls
            .start(
                &caller,
                request,
                &StartTicket::default(),
                &CancellationToken::new(),
                None,
            )
            .await
    };

    let first = tokio::spawn(start(
        Arc::clone(&calls),
        caller.clone(),
        computer_use("Sum column B"),
    ));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let again = start(
        Arc::clone(&calls),
        caller.clone(),
        computer_use("Sum column B"),
    )
    .await;
    assert_eq!(
        (first.await.expect("first"), again),
        (
            CallOutcome::Answered(task(1), state(TaskStatus::Running)),
            CallOutcome::Answered(task(1), state(TaskStatus::Running))
        )
    );
    assert_eq!(host.starts().len(), 1);

    // Once the task has ended, the same objective is a new task.
    host.set(&task(1), state(TaskStatus::Completed));
    let finishing = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        finishing.set(&task(2), state(TaskStatus::Completed));
    });
    assert_eq!(
        start(calls, caller, computer_use("Sum column B")).await,
        CallOutcome::Answered(task(2), state(TaskStatus::Completed))
    );
    assert_eq!(host.starts().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn one_caller_has_one_desktop_task_at_a_time() {
    let host = StandInHost::new(TaskStatus::WaitingForUser);
    let calls = Calls::new(host.clone());
    let start = |caller: GrantScope, request: TaskRequest| {
        let calls = &calls;
        async move {
            calls
                .start(
                    &caller,
                    request,
                    &StartTicket::default(),
                    &CancellationToken::new(),
                    None,
                )
                .await
        }
    };

    start(scope("delegation-1"), computer_use("Sum column B")).await;
    assert_eq!(
        start(scope("delegation-1"), computer_use("Chart column B")).await,
        CallOutcome::Refused(
            "Your computer_use task task-1 (\"Sum column B\") has not finished. Wait for it with \
             task_wait or stop it with task_cancel before starting another."
                .to_string()
        )
    );
    // Its web tasks, and other callers' desktop tasks (which queue for the desktop), still start.
    let browser = TaskRequest::BrowserUse {
        objective: "Find the invoice".to_string(),
        browser: Browser::Jt,
    };
    start(scope("delegation-1"), browser.clone()).await;
    start(scope("delegation-2"), computer_use("Chart column B")).await;
    assert_eq!(
        host.starts(),
        vec![
            (scope("delegation-1"), computer_use("Sum column B")),
            (scope("delegation-1"), browser),
            (scope("delegation-2"), computer_use("Chart column B")),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_caller_reaches_only_its_own_tasks_and_cancels_them_as_the_caller() {
    let host = StandInHost::new(TaskStatus::WaitingForUser);
    let calls = Calls::new(host.clone());
    calls
        .start(
            &scope("delegation-1"),
            computer_use("Sum column B"),
            &StartTicket::default(),
            &CancellationToken::new(),
            None,
        )
        .await;

    assert_eq!(
        calls
            .wait(
                &scope("delegation-2"),
                task(1),
                &CancellationToken::new(),
                None
            )
            .await,
        CallOutcome::Refused("You have no task task-1.".to_string())
    );
    assert_eq!(
        calls
            .cancel(&scope("delegation-2"), task(1), &CancellationToken::new())
            .await,
        CallOutcome::Refused("You have no task task-1.".to_string())
    );
    assert_eq!(
        calls
            .cancel(&scope("delegation-1"), task(1), &CancellationToken::new())
            .await,
        CallOutcome::Answered(task(1), state(TaskStatus::Cancelled(CancelledBy::Caller)))
    );
    assert_eq!(host.cancels(), vec![(task(1), CancelledBy::Caller)]);
}
