//! Long calls: a start or a wait answers when its task ends, when it starts waiting for the
//! user, or after a bound under every client's call limit, with the task's handle and status;
//! the caller waits again with the handle. Only an explicit cancellation of a start whose
//! handle has not been returned cancels its task; a cancelled or dropped wait, or a dropped
//! connection, never does.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;
use tokio::time::sleep_until;
use tokio_util::sync::CancellationToken;

use crate::grants::GrantScope;

/// The longest a call holds before it answers with the task's status: under Codex's 300 s,
/// Gemini CLI's 600 s and Claude Code's 300 s idle limit.
pub const CALL_BOUND: Duration = Duration::from_secs(240);
/// How often a call that was given a progress token reports while nothing changes.
pub(crate) const PROGRESS_INTERVAL: Duration = Duration::from_secs(30);

/// A boxed future the host returns.
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// JT's handle for a task, which the caller passes back to wait for or cancel it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskId(pub String);

impl fmt::Display for TaskId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Which browser a `browser_use` task drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    /// JT's own browser.
    Jt,
    /// The user's signed-in Chrome, only with the user's consent through JT.
    User,
}

/// One bounded objective, composed by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskRequest {
    ComputerUse { app: String, objective: String },
    BrowserUse { objective: String, browser: Browser },
}

impl TaskRequest {
    pub fn objective(&self) -> &str {
        match self {
            Self::ComputerUse { objective, .. } | Self::BrowserUse { objective, .. } => objective,
        }
    }
}

/// Who cancelled a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelledBy {
    /// The user, through JT.
    User,
    /// The coding agent that started it.
    Caller,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    /// Waiting for the desktop, behind `holder` at `position` (1 is next).
    Queued {
        position: usize,
        holder: Option<String>,
    },
    Running,
    /// A confirmation or hand-off is waiting for the user's answer through JT.
    WaitingForUser,
    Completed,
    NeedsInput,
    Failed,
    Cancelled(CancelledBy),
}

impl TaskStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::NeedsInput | Self::Failed | Self::Cancelled(_)
        )
    }

    /// The status's name in a result's structured content.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Queued { .. } => "queued",
            Self::Running => "running",
            Self::WaitingForUser => "waiting_for_user",
            Self::Completed => "completed",
            Self::NeedsInput => "needs_input",
            Self::Failed => "failed",
            Self::Cancelled(CancelledBy::User) => "cancelled_by_user",
            Self::Cancelled(CancelledBy::Caller) => "cancelled_by_caller",
        }
    }
}

/// What the host knows of a task: its status, and once it ended, the agent's message and the
/// receipt of what it did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskState {
    pub status: TaskStatus,
    pub message: Option<String>,
    pub receipt: Option<String>,
}

/// What runs the tasks: JT's backend, which starts each as a child delegation of the caller.
pub trait TaskHost: Send + Sync + 'static {
    /// Starts `request` for `caller`, or says why not, in words for the caller.
    fn start(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
    ) -> HostFuture<'_, Result<TaskId, String>>;
    /// The state of `caller`'s task `task`, kept current; or why there is none, such as a task of
    /// another caller or one from before JT restarted.
    fn watch(
        &self,
        caller: &GrantScope,
        task: &TaskId,
    ) -> Result<watch::Receiver<TaskState>, String>;
    /// Cancels `task`. Its state then ends as cancelled by `by`.
    fn cancel(&self, task: &TaskId, by: CancelledBy) -> HostFuture<'_, ()>;
}

/// Reports a call's progress to the client that asked for it.
pub(crate) trait Progress: Send + Sync {
    fn report(&self, progress: u32, message: String) -> HostFuture<'_, ()>;
}

/// How a call answered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CallOutcome {
    /// The task's handle and its state when the call answered.
    Answered(TaskId, TaskState),
    /// Nothing was started or looked up, for the reason given.
    Refused(String),
    /// The client cancelled the call or its session ended; nobody reads the answer.
    Interrupted,
}

/// A start call's claim on its task until the handle is returned: an explicit cancellation
/// before then cancels the task, one after it does not.
#[derive(Clone, Default)]
pub(crate) struct StartTicket(Arc<Mutex<Ticket>>);

#[derive(Default)]
struct Ticket {
    /// The task this start created; a start that found its identical twin owns none.
    task: Option<TaskId>,
    cancelled: bool,
    returned: bool,
}

impl StartTicket {
    fn lock(&self) -> std::sync::MutexGuard<'_, Ticket> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the task this start created; whether it was cancelled already.
    fn own(&self, task: TaskId) -> bool {
        let mut ticket = self.lock();
        ticket.task = Some(task);
        ticket.cancelled
    }

    fn returned(&self) {
        self.lock().returned = true;
    }

    /// The client cancelled the start: the task to cancel, if its handle was not returned.
    fn cancel(&self) -> Option<TaskId> {
        let mut ticket = self.lock();
        ticket.cancelled = true;
        if ticket.returned {
            None
        } else {
            ticket.task.clone()
        }
    }
}

/// A task started through this server, kept while it is unfinished.
struct Started {
    request: TaskRequest,
    task: TaskId,
    state: watch::Receiver<TaskState>,
}

/// When a call answers before its bound.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    /// The task ends or starts waiting for the user. A wait that finds the task already waiting
    /// answers only once it changes, so a caller waiting again is not answered at once each time.
    Pause { already_waiting_holds: bool },
    /// The task ends.
    End,
}

pub(crate) struct Calls {
    host: Arc<dyn TaskHost>,
    /// Unfinished tasks by calling delegation. Starts are serialized, so an identical start
    /// finds the first one's task.
    started: tokio::sync::Mutex<HashMap<String, Vec<Started>>>,
}

impl Calls {
    pub(crate) fn new(host: Arc<dyn TaskHost>) -> Self {
        Self {
            host,
            started: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Starts `request` for `caller`, or joins the identical start's unfinished task, then
    /// follows it within the bound.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "starts are serialized so an identical start finds the first one's task"
    )]
    pub(crate) async fn start(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
        ticket: &StartTicket,
        cancelled: &CancellationToken,
        progress: Option<&dyn Progress>,
    ) -> CallOutcome {
        let (task, state) = {
            let mut started = self.started.lock().await;
            let mine = started.entry(caller.delegation.clone()).or_default();
            mine.retain(|task| !task.state.borrow().status.is_terminal());
            if let Some(same) = mine.iter().find(|task| task.request == request) {
                (same.task.clone(), same.state.clone())
            } else {
                if matches!(request, TaskRequest::ComputerUse { .. })
                    && let Some(first) = mine
                        .iter()
                        .find(|task| matches!(task.request, TaskRequest::ComputerUse { .. }))
                {
                    return CallOutcome::Refused(format!(
                        "Your computer_use task {} (\"{}\") has not finished. Wait for it with \
                         task_wait or stop it with task_cancel before starting another.",
                        first.task,
                        first.request.objective()
                    ));
                }
                if cancelled.is_cancelled() {
                    return CallOutcome::Interrupted;
                }
                let task = match self.host.start(caller, request.clone()).await {
                    Ok(task) => task,
                    Err(refusal) => return CallOutcome::Refused(refusal),
                };
                let state = match self.host.watch(caller, &task) {
                    Ok(state) => state,
                    Err(refusal) => return CallOutcome::Refused(refusal),
                };
                mine.push(Started {
                    request,
                    task: task.clone(),
                    state: state.clone(),
                });
                if ticket.own(task.clone()) {
                    self.host.cancel(&task, CancelledBy::Caller).await;
                }
                (task, state)
            }
        };
        let until = Until::Pause {
            already_waiting_holds: false,
        };
        let outcome = self.follow(task, state, cancelled, progress, until).await;
        if outcome != CallOutcome::Interrupted {
            ticket.returned();
        }
        outcome
    }

    /// The client cancelled a start: its task is cancelled unless its handle was returned.
    pub(crate) async fn start_cancelled(&self, ticket: &StartTicket) {
        if let Some(task) = ticket.cancel() {
            self.host.cancel(&task, CancelledBy::Caller).await;
        }
    }

    /// Follows `caller`'s task within the bound.
    pub(crate) async fn wait(
        &self,
        caller: &GrantScope,
        task: TaskId,
        cancelled: &CancellationToken,
        progress: Option<&dyn Progress>,
    ) -> CallOutcome {
        match self.host.watch(caller, &task) {
            Ok(state) => {
                let until = Until::Pause {
                    already_waiting_holds: true,
                };
                self.follow(task, state, cancelled, progress, until).await
            }
            Err(refusal) => CallOutcome::Refused(refusal),
        }
    }

    /// Cancels `caller`'s task and answers once it has ended, within the bound.
    pub(crate) async fn cancel(
        &self,
        caller: &GrantScope,
        task: TaskId,
        cancelled: &CancellationToken,
    ) -> CallOutcome {
        let state = match self.host.watch(caller, &task) {
            Ok(state) => state,
            Err(refusal) => return CallOutcome::Refused(refusal),
        };
        if !state.borrow().status.is_terminal() {
            self.host.cancel(&task, CancelledBy::Caller).await;
        }
        self.follow(task, state, cancelled, None, Until::End).await
    }

    async fn follow(
        &self,
        task: TaskId,
        mut state: watch::Receiver<TaskState>,
        cancelled: &CancellationToken,
        progress: Option<&dyn Progress>,
        until: Until,
    ) -> CallOutcome {
        let deadline = Instant::now() + CALL_BOUND;
        let mut waiting_before = matches!(
            until,
            Until::Pause {
                already_waiting_holds: true
            }
        ) && state.borrow().status == TaskStatus::WaitingForUser;
        let mut reported: Option<TaskStatus> = None;
        let mut reports = 0;
        let mut next_report = Instant::now() + PROGRESS_INTERVAL;
        loop {
            let current = state.borrow_and_update().clone();
            if current.status != TaskStatus::WaitingForUser {
                waiting_before = false;
            }
            let pauses = until != Until::End
                && current.status == TaskStatus::WaitingForUser
                && !waiting_before;
            if current.status.is_terminal() || pauses {
                return CallOutcome::Answered(task, current);
            }
            if let Some(progress) = progress
                && reported.as_ref() != Some(&current.status)
            {
                reports += 1;
                progress
                    .report(reports, crate::tools::status_line(&task, &current))
                    .await;
                reported = Some(current.status.clone());
                next_report = Instant::now() + PROGRESS_INTERVAL;
            }
            tokio::select! {
                biased;
                () = cancelled.cancelled() => return CallOutcome::Interrupted,
                changed = state.changed() => {
                    if changed.is_err() {
                        // The host no longer tracks the task: answer with what it last said.
                        return CallOutcome::Answered(task, state.borrow().clone());
                    }
                }
                () = sleep_until(deadline) => {
                    return CallOutcome::Answered(task, state.borrow().clone());
                }
                () = sleep_until(next_report), if progress.is_some() => {
                    if let Some(progress) = progress {
                        reports += 1;
                        let current = state.borrow().clone();
                        progress
                            .report(reports, crate::tools::status_line(&task, &current))
                            .await;
                    }
                    next_report = Instant::now() + PROGRESS_INTERVAL;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "calls_tests.rs"]
pub(crate) mod tests;
