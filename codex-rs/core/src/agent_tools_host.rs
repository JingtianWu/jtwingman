//! JT's own agents as tools for the coding agents JT delegates to. Each data folder has one `jt`
//! MCP server; every coding agent JT starts or takes up gets a fresh grant for it, bound to its
//! delegation and JT's cap for coding agents. A call starts the task as a child delegation of the
//! caller, in the caller's conversation, on the model and settings that conversation delegated
//! with, so its records, waits, answers, news and stops are every task's.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::Weak;

use codex_agent_tools::AgentToolsServer;
use codex_agent_tools::Browser;
use codex_agent_tools::CancelledBy;
use codex_agent_tools::GrantScope;
use codex_agent_tools::Grants;
use codex_agent_tools::HostFuture;
use codex_agent_tools::TaskBudget;
use codex_agent_tools::TaskHost;
use codex_agent_tools::TaskId;
use codex_agent_tools::TaskRequest;
use codex_agent_tools::TaskState;
use codex_agent_tools::TaskStatus;
use codex_agent_tools::lane::DesktopLane;
use codex_executor::Authority;
use codex_executor::BROWSER_USE_EXECUTOR_ID;
use codex_executor::CLAUDE_CODE_EXECUTOR_ID;
use codex_executor::CODEX_EXECUTOR_ID;
use codex_executor::COMPUTER_USE_EXECUTOR_ID;
use codex_executor::DelegationEvent;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::ExecutorManager;
use codex_executor::GEMINI_CLI_EXECUTOR_ID;
use codex_executor::JtServer;
use codex_executor::Receipt;
use codex_executor::Strategy;
use codex_protocol::ThreadId;
use futures::FutureExt;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tracing::warn;

use crate::agent::AgentControl;
use crate::config::Config;
use crate::executors::Work;
use crate::executors::WorkHost;
use crate::session::session::Session;
use crate::shell::Shell;
use crate::tools::thinking_modes::CUA_DRIVER_SERVER;
use crate::workers::CODING_AGENT_STEPS;
use crate::workers::CODING_AGENT_WORK_TIME;
use crate::workers::Caller;

/// The executors that get JT's own server: the coding agents.
const CODING_AGENTS: [&str; 3] = [
    CODEX_EXECUTOR_ID,
    CLAUDE_CODE_EXECUTOR_ID,
    GEMINI_CLI_EXECUTOR_ID,
];

pub(crate) const PLANNING: &str = "Your delegation is planning. JT's agents act on the user's \
     apps and the web, so they start only once your work executes.";
pub(crate) const NO_DESKTOP: &str = "computer_use is unavailable: JT has no desktop engine running \
     (JT.app is closed or its desktop driver is not running). browser_use still works.";
pub(crate) const BROWSER_APP: &str = "computer_use does not operate browsers for a coding \
     agent: use browser_use for the web.";
pub(crate) const NOT_SINCE_RESTART: &str = "JT cannot start its agents for this task: JT has \
     restarted since the task began. Ask JT in its conversation to continue the work.";
pub(crate) const NOT_WORKING: &str = "Your delegation is stopped, paused or ended, so JT's agents \
     take no calls from it.";
pub(crate) const TURN_ENDED: &str = "Your turn has ended, so JT's agents start no new tasks for \
     you until your next turn.";
pub(crate) const RESTARTED: &str = "JT restarted while this task ran; look again before retrying.";

/// Where a conversation's tasks start from: the settings it delegated with, its agents and shell,
/// and its session while it is loaded.
#[derive(Clone)]
struct WorkerContext {
    config: Config,
    agent_control: AgentControl,
    shell: Arc<Shell>,
    session: Weak<Session>,
}

/// One data folder's agent tools: its server, once started, and the host behind it.
pub(crate) struct AgentTools {
    host: Arc<Host>,
    server: Mutex<Option<AgentToolsServer>>,
}

struct Host {
    manager: ExecutorManager,
    grants: Grants,
    /// By conversation.
    contexts: Mutex<HashMap<String, WorkerContext>>,
    /// Each watched task's state, kept current from the manager's news.
    tasks: Mutex<HashMap<String, watch::Sender<TaskState>>>,
    /// Tasks their caller cancelled; any other stop is the user's.
    cancelled_by_caller: Mutex<HashSet<String>>,
    /// Each coding agent's tasks and the runs of it that started them.
    task_runs: TaskRuns,
}

/// One coding agent's tasks, by the run of it that started each.
#[derive(Default)]
struct CallerTasks {
    /// Held from before a task starts until its run is registered, and while an ended run's
    /// tasks are chosen, so that cleanup never sees a partially registered start.
    starting: tokio::sync::Mutex<()>,
    /// The run of the caller each task started by, by task, until the task ends.
    runs: Mutex<HashMap<String, TaskRun>>,
}

#[derive(Clone, Copy)]
struct TaskRun {
    caller: u32,
    paused: bool,
}

/// Each coding agent's tasks, by its delegation: one agent's start never holds another's
/// cleanup. An agent is kept while it has a task's run or someone uses it.
#[derive(Default)]
struct TaskRuns(Mutex<HashMap<String, Arc<CallerTasks>>>);

impl TaskRuns {
    /// The tasks of the coding agent whose delegation is `caller`.
    fn of(&self, caller: &str) -> Arc<CallerTasks> {
        Arc::clone(lock(&self.0).entry(caller.to_string()).or_default())
    }

    /// Keeps only the task runs of `caller` that `keep` keeps; with none left and no one using
    /// it, the agent is forgotten.
    fn retain(&self, caller: &str, keep: impl FnMut(&String, &mut TaskRun) -> bool) {
        let mut callers = lock(&self.0);
        let Some(tasks) = callers.get(caller) else {
            return;
        };
        let empty = {
            let mut runs = lock(&tasks.runs);
            runs.retain(keep);
            runs.is_empty()
        };
        if empty && Arc::strong_count(tasks) == 1 {
            callers.remove(caller);
        }
    }
}

/// Whether a task with `status` has ended: neither working nor paused.
fn ended(status: DelegationStatus) -> bool {
    !status.is_working() && status != DelegationStatus::Paused
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn registry() -> MutexGuard<'static, HashMap<PathBuf, Arc<AgentTools>>> {
    static TOOLS: OnceLock<Mutex<HashMap<PathBuf, Arc<AgentTools>>>> = OnceLock::new();
    lock(TOOLS.get_or_init(Mutex::default))
}

/// Gives the coding agents `manager` starts or takes up their grant for the data folder's server.
pub(crate) fn install(codex_home: &Path, manager: &ExecutorManager) {
    let tools = Arc::new(AgentTools {
        host: Arc::new(Host {
            manager: manager.clone(),
            grants: Grants::default(),
            contexts: Mutex::default(),
            tasks: Mutex::default(),
            cancelled_by_caller: Mutex::default(),
            task_runs: TaskRuns::default(),
        }),
        server: Mutex::new(None),
    });
    registry().insert(codex_home.to_path_buf(), Arc::clone(&tools));
    tools.host.observe_task_runs();
    manager.set_tools(Arc::new(move |record: &DelegationRecord| {
        tools.grant(record)
    }));
}

/// Remembers where `conversation`'s work starts from, so the tasks its coding agents ask for
/// start there too.
pub(crate) fn remember(host: &WorkHost, conversation: ThreadId) {
    let Some(tools) = registry().get(host.config.codex_home.as_path()).cloned() else {
        return;
    };
    lock(&tools.host.contexts).insert(
        conversation.to_string(),
        WorkerContext {
            config: host.config.clone(),
            agent_control: host.agent_control.clone(),
            shell: Arc::clone(&host.shell),
            session: host
                .session
                .as_ref()
                .map(Arc::downgrade)
                .unwrap_or_default(),
        },
    );
}

/// The caller of a task started by coding agent delegation `parent`, under its cap.
pub(crate) fn caller(manager: &ExecutorManager, parent: &str) -> Caller {
    Caller::CodingAgent {
        executor: manager
            .get(parent)
            .map(|record| record.executor)
            .unwrap_or_default(),
        delegation: parent.to_string(),
        steps: CODING_AGENT_STEPS,
        work_time: CODING_AGENT_WORK_TIME,
    }
}

impl AgentTools {
    /// A fresh grant for `record`'s executor, when it is a coding agent: the delegation's earlier
    /// grants end, since the session they were for has.
    fn grant(&self, record: &DelegationRecord) -> Option<JtServer> {
        if !CODING_AGENTS.contains(&record.executor.as_str()) {
            return None;
        }
        let url = self.url()?;
        self.host.grants.revoke_delegation(&record.id);
        let token = self.host.grants.mint(grant_scope(record));
        Some(JtServer {
            url,
            token: token.as_str().to_string(),
        })
    }

    /// The server's address, starting it first if it does not run yet. Its start does not wait:
    /// it binds a loopback port and spawns the server on this runtime.
    fn url(&self) -> Option<String> {
        let mut server = lock(&self.server);
        if let Some(server) = server.as_ref() {
            return Some(server.url());
        }
        tokio::runtime::Handle::try_current().ok()?;
        let host: Arc<dyn TaskHost> = Arc::clone(&self.host) as Arc<dyn TaskHost>;
        match AgentToolsServer::start(self.host.grants.clone(), host).now_or_never() {
            Some(Ok(started)) => {
                let url = started.url();
                *server = Some(started);
                tokio::spawn(follow(Arc::clone(&self.host)));
                Some(url)
            }
            Some(Err(error)) => {
                warn!("JT's agent tools server did not start: {error}");
                None
            }
            None => {
                warn!("JT's agent tools server did not start at once");
                None
            }
        }
    }
}

/// The grant of coding agent `record`'s run, under JT's cap for coding agents.
fn grant_scope(record: &DelegationRecord) -> GrantScope {
    GrantScope {
        delegation: record.id.clone(),
        attempt: record.attempt,
        conversation: record.conversation_id.clone().unwrap_or_default(),
        caller_executor: record.executor.clone(),
        budget: TaskBudget {
            steps: CODING_AGENT_STEPS,
            work_time: CODING_AGENT_WORK_TIME,
        },
    }
}

/// What a coding agent's grants become when its record changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrantChange {
    /// A stop keeps the agent's session, which can be steered again with the grant it was
    /// started with: no call is served until it works again.
    Suspend,
    /// It works again.
    Resume,
    /// Its session ended: a failure, or JT stopping.
    Revoke,
    Keep,
}

/// The change for a coding agent whose record an event carried as `event`, judged by its record
/// as it is now, `current`, when the manager still has it: an event read late never ends the
/// grant of a newer run.
pub(crate) fn grant_change(
    event: &DelegationRecord,
    current: Option<&DelegationRecord>,
) -> GrantChange {
    match current.unwrap_or(event).status {
        DelegationStatus::Stopped => GrantChange::Suspend,
        DelegationStatus::Failed | DelegationStatus::Interrupted => GrantChange::Revoke,
        DelegationStatus::Starting | DelegationStatus::Running | DelegationStatus::Waiting => {
            GrantChange::Resume
        }
        DelegationStatus::Idle | DelegationStatus::Paused => GrantChange::Keep,
    }
}

/// What JT last saw of each coding agent's record, by delegation: its run, status and save.
type Seen = HashMap<String, (u32, DelegationStatus, i64)>;

/// The coding agents among `records`, as seen now.
fn seen(records: impl IntoIterator<Item = DelegationRecord>) -> Seen {
    records
        .into_iter()
        .filter(|record| CODING_AGENTS.contains(&record.executor.as_str()))
        .map(|record| {
            let state = (record.attempt, record.status, record.updated_at);
            (record.id, state)
        })
        .collect()
}

/// Sets the grants of the coding agent whose record an event carried as `event` as its record
/// is now, `current` when the manager still has it, if that changed since it was `seen`: the
/// grants of its earlier runs end, and its run's follow `grant_change`. A run started since the
/// record was read keeps its grant. The last run whose tasks stop, when runs ended: every
/// earlier run once a retry has started, however late their end is read, and this run too
/// when its session ended.
fn settle_grants(
    grants: &Grants,
    seen: &mut Seen,
    event: &DelegationRecord,
    current: Option<&DelegationRecord>,
) -> Option<u32> {
    let now = current.unwrap_or(event);
    let state = (now.attempt, now.status, now.updated_at);
    let before = seen.insert(event.id.clone(), state);
    if before == Some(state) {
        return None;
    }
    grants.revoke_earlier(&event.id, now.attempt);
    let earliest = before.map_or(event.attempt, |(attempt, ..)| attempt.min(event.attempt));
    let ended = (earliest < now.attempt).then(|| now.attempt - 1);
    match grant_change(event, current) {
        GrantChange::Suspend => grants.suspend_through(&event.id, now.attempt),
        GrantChange::Resume => grants.resume_delegation(&event.id),
        GrantChange::Revoke => {
            // This run's grants and earlier ones.
            grants.revoke_earlier(&event.id, now.attempt.saturating_add(1));
            return Some(now.attempt);
        }
        GrantChange::Keep => {}
    }
    ended
}

/// Of `records`, the working tasks that coding agent `parent`'s runs through `through` started,
/// by their callers' `runs`. A task whose run is not known is never taken for one of them.
fn tasks_to_stop(
    records: &[DelegationRecord],
    parent: &str,
    through: u32,
    runs: &HashMap<String, TaskRun>,
) -> Vec<String> {
    records
        .iter()
        .filter(|task| task.parent_id.as_deref() == Some(parent) && task.status.is_working())
        .filter(|task| runs.get(&task.id).is_some_and(|run| run.caller <= through))
        .map(|task| task.id.clone())
        .collect()
}

/// Keeps watched tasks current and coding agents' grants as their records are; when changes
/// were missed, every record is read again, and what changed since it was last seen is acted
/// on. A coding agent whose session ended also loses its running tasks (a stop already stops
/// them).
async fn follow(host: Arc<Host>) {
    let mut events = host.manager.subscribe();
    let mut seen = seen(host.manager.list().unwrap_or_default());
    loop {
        let records = match events.recv().await {
            Ok(DelegationEvent::Changed(record)) => vec![*record],
            // A task's own reports, its place in the desktop's queue among them.
            Ok(DelegationEvent::Update { id, .. }) => {
                if lock(&host.tasks).contains_key(&id)
                    && let Ok(record) = host.manager.get(&id)
                {
                    host.note(&record);
                }
                continue;
            }
            Err(RecvError::Lagged(_)) => host.manager.list().unwrap_or_default(),
            Err(RecvError::Closed) => return,
        };
        for record in records {
            if record.parent_id.is_some() {
                host.note(&record);
            }
            if !CODING_AGENTS.contains(&record.executor.as_str()) {
                continue;
            }
            let current = host.manager.get(&record.id).ok();
            if let Some(through) = settle_grants(&host.grants, &mut seen, &record, current.as_ref())
            {
                // The tasks stop beside the events, so the grants keep up.
                let host = Arc::clone(&host);
                tokio::spawn(async move { host.stop_children(&record.id, through).await });
            }
        }
    }
}

/// Whether a `computer_use` task would find a desktop engine: the driver the conversation's
/// settings name, or the driver daemon the attached JT.app runs, answering on its socket.
fn has_desktop_engine(config: &Config) -> bool {
    if config
        .mcp_servers
        .get()
        .get(CUA_DRIVER_SERVER)
        .is_some_and(|server| server.enabled)
    {
        return true;
    }
    let socket = crate::desktop_driver::socket();
    #[cfg(unix)]
    {
        socket.is_some_and(|socket| std::os::unix::net::UnixStream::connect(socket).is_ok())
    }
    #[cfg(not(unix))]
    {
        let _ = socket;
        false
    }
}

/// Whether the coding agent whose delegation is `caller` is served at all: not when it is
/// stopped, paused or ended, whatever its grant.
fn takes_calls(caller: &DelegationRecord) -> bool {
    !matches!(
        caller.status,
        DelegationStatus::Stopped
            | DelegationStatus::Paused
            | DelegationStatus::Failed
            | DelegationStatus::Interrupted
    )
}

/// Why `request` from the coding agent whose delegation is `caller` does not start, if it does
/// not: its caller is stopped, paused or ended, between its turns, or planning, or a desktop
/// task has no desktop engine. Between its turns the caller keeps its grant, so its next turn
/// starts tasks again.
pub(crate) fn refusal(
    caller: &DelegationRecord,
    request: &TaskRequest,
    desktop_engine: bool,
) -> Option<&'static str> {
    if !takes_calls(caller) {
        return Some(NOT_WORKING);
    }
    if caller.status == DelegationStatus::Idle {
        return Some(TURN_ENDED);
    }
    if caller.strategy == Strategy::Plan {
        return Some(PLANNING);
    }
    if let TaskRequest::ComputerUse { app, .. } = request {
        // A browser reaches the user's signed-in sites; the web goes through browser_use, which
        // asks the user before it uses their own Chrome.
        if crate::tools::app_scope::is_browser(app) {
            return Some(BROWSER_APP);
        }
        if !desktop_engine {
            return Some(NO_DESKTOP);
        }
    }
    None
}

/// Where a `computer_use` task waits for the desktop, if it does: its position and the holder.
fn queued(record: &DelegationRecord) -> Option<(usize, Option<String>)> {
    if record.executor != COMPUTER_USE_EXECUTOR_ID {
        return None;
    }
    DesktopLane::process()
        .queued(&TaskId(record.id.clone()))
        .map(|(position, holder)| (position, holder.map(|holder| holder.to_string())))
}

/// What JT's agents spent on a coding agent's tasks, from the receipts their results end with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TasksSpent {
    /// The tasks whose result has a receipt.
    pub(crate) tasks: usize,
    pub(crate) steps: u64,
    pub(crate) tokens: u64,
}

/// What JT's agents spent on `caller`'s tasks among `records`; `None` when `caller` is no coding
/// agent or none of its tasks has a receipt.
pub(crate) fn tasks_spent<'a>(
    caller: &DelegationRecord,
    records: impl IntoIterator<Item = &'a DelegationRecord>,
) -> Option<TasksSpent> {
    if !CODING_AGENTS.contains(&caller.executor.as_str()) {
        return None;
    }
    // "<state>; <steps> of <cap> steps, <time> of work, <tokens> tokens; actions …"
    let spent = |task: &DelegationRecord| Receipt::of(task)?.spent();
    records
        .into_iter()
        .filter(|task| task.parent_id.as_deref() == Some(caller.id.as_str()))
        .filter_map(spent)
        .fold(None, |total: Option<TasksSpent>, (steps, tokens)| {
            let total = total.unwrap_or(TasksSpent {
                tasks: 0,
                steps: 0,
                tokens: 0,
            });
            Some(TasksSpent {
                tasks: total.tasks + 1,
                steps: total.steps + steps,
                tokens: total.tokens + tokens,
            })
        })
}

/// A child task's state as its caller reads it, from its record and, while it runs, its place in
/// the desktop's queue (`queued`). A task JT stopped running when it restarted reports that, so
/// the caller looks before retrying.
pub(crate) fn state_of(
    record: &DelegationRecord,
    cancelled_by_caller: bool,
    queued: Option<(usize, Option<String>)>,
) -> TaskState {
    let ended = |status, message: Option<String>, receipt| TaskState {
        status,
        message,
        receipt,
    };
    match record.status {
        DelegationStatus::Starting | DelegationStatus::Running => match queued {
            Some((position, holder)) => ended(TaskStatus::Queued { position, holder }, None, None),
            None => ended(TaskStatus::Running, None, None),
        },
        DelegationStatus::Waiting | DelegationStatus::Paused => {
            ended(TaskStatus::WaitingForUser, None, None)
        }
        DelegationStatus::Stopped => ended(
            TaskStatus::Cancelled(if cancelled_by_caller {
                CancelledBy::Caller
            } else {
                CancelledBy::User
            }),
            None,
            None,
        ),
        DelegationStatus::Failed => ended(TaskStatus::Failed, record.last_error.clone(), None),
        DelegationStatus::Interrupted => {
            ended(TaskStatus::Failed, Some(RESTARTED.to_string()), None)
        }
        DelegationStatus::Idle => match Receipt::of(record) {
            Some(receipt) => {
                let status = if receipt.needs_input() {
                    TaskStatus::NeedsInput
                } else if receipt.failed() {
                    TaskStatus::Failed
                } else {
                    TaskStatus::Completed
                };
                ended(
                    status,
                    Some(receipt.message.to_string()),
                    Some(receipt.text.to_string()),
                )
            }
            None => ended(
                TaskStatus::Completed,
                Some(record.last_message.clone().unwrap_or_default()),
                None,
            ),
        },
    }
}

impl Host {
    fn observe_task_runs(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.manager.set_record_observer(Arc::new(move |record| {
            if let Some(host) = host.upgrade() {
                host.forget_ended(record);
                host.register_again(record);
            }
        }));
    }

    fn note(&self, record: &DelegationRecord) {
        let cancelled_by_caller = lock(&self.cancelled_by_caller).contains(&record.id);
        if let Some(sender) = lock(&self.tasks).get(&record.id) {
            let state = state_of(record, cancelled_by_caller, queued(record));
            sender.send_if_modified(|current| {
                let changed = *current != state;
                *current = state;
                changed
            });
        }
    }

    /// Forgets the run of task `record` once it has ended.
    fn forget_ended(&self, record: &DelegationRecord) {
        if let Some(parent) = record.parent_id.as_deref()
            && ended(record.status)
        {
            self.task_runs.retain(parent, |task, _| *task != record.id);
        }
    }

    /// Registers task `record`, working again after it ended (a steer, retry or resume), under
    /// its caller's run that is current now. An uninterrupted task keeps its run.
    fn register_again(&self, record: &DelegationRecord) {
        let Some(parent) = record.parent_id.as_deref() else {
            return;
        };
        if record.status == DelegationStatus::Paused {
            self.task_runs.retain(parent, |task, run| {
                if *task == record.id {
                    run.paused = true;
                }
                true
            });
            return;
        }
        if !record.status.is_working() {
            return;
        }
        let previous = lock(&self.task_runs.0)
            .get(parent)
            .and_then(|tasks| lock(&tasks.runs).get(&record.id).copied());
        if previous.is_some_and(|run| !run.paused) {
            return;
        }
        let Ok(caller) = self.manager.get(parent) else {
            return;
        };
        let tasks = self.task_runs.of(parent);
        lock(&tasks.runs)
            .entry(record.id.clone())
            .and_modify(|run| {
                if run.paused {
                    *run = TaskRun {
                        caller: caller.attempt,
                        paused: false,
                    };
                }
            })
            .or_insert(TaskRun {
                caller: caller.attempt,
                paused: false,
            });
        drop(tasks);
        self.task_runs.retain(parent, |_, _| true);
    }

    /// Stops the running tasks that coding agent `parent`'s runs through `through` started.
    /// Those runs are over, so their tasks' runs are forgotten.
    async fn stop_children(&self, parent: &str, through: u32) {
        let tasks = self.task_runs.of(parent);
        let children = {
            let _starting = tasks.starting.lock().await;
            let records = self.manager.list().unwrap_or_default();
            // A resume can publish its new record before its observer runs. Reconcile known
            // tasks before assigning them to an ended run.
            for record in &records {
                if record.parent_id.as_deref() == Some(parent)
                    && lock(&tasks.runs).contains_key(&record.id)
                {
                    self.register_again(record);
                }
            }
            tasks_to_stop(&records, parent, through, &lock(&tasks.runs))
        };
        drop(tasks);
        self.task_runs.retain(parent, |_, run| run.caller > through);
        for child in children {
            if let Err(error) = self.manager.stop(&child).await {
                warn!("could not stop {child}, a task of {parent}: {error}");
            }
        }
    }

    /// Starts `caller`'s task and registers it with the caller's run, both while the caller's
    /// cleanup waits.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "an ended run's cleanup must not see the task before its run is registered"
    )]
    async fn start_task(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
    ) -> Result<TaskId, String> {
        let tasks = self.task_runs.of(&caller.delegation);
        let started = {
            let _starting = tasks.starting.lock().await;
            let started = self.start_child(caller, request).await;
            if let Ok(child) = &started {
                lock(&tasks.runs)
                    .entry(child.id.clone())
                    .and_modify(|run| run.caller = caller.attempt)
                    .or_insert(TaskRun {
                        caller: caller.attempt,
                        paused: false,
                    });
            }
            started
        };
        drop(tasks);
        // A task that ended before its run was registered was not forgotten then; a caller
        // whose start was refused keeps nothing.
        let ended_early = started
            .as_ref()
            .ok()
            .filter(|child| {
                self.manager
                    .get(&child.id)
                    .is_ok_and(|record| ended(record.status))
            })
            .map(|child| child.id.clone());
        self.task_runs.retain(&caller.delegation, |task, _| {
            Some(task) != ended_early.as_ref()
        });
        started.map(|child| TaskId(child.id))
    }

    async fn start_child(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
    ) -> Result<DelegationRecord, String> {
        let record = self
            .manager
            .get(&caller.delegation)
            .map_err(|error| error.to_string())?;
        if record.attempt != caller.attempt {
            return Err(NOT_WORKING.to_string());
        }
        let context = lock(&self.contexts)
            .get(&caller.conversation)
            .cloned()
            .ok_or_else(|| NOT_SINCE_RESTART.to_string())?;
        if let Some(refusal) = refusal(&record, &request, has_desktop_engine(&context.config)) {
            return Err(refusal.to_string());
        }
        let conversation = ThreadId::from_string(&caller.conversation)
            .map_err(|_| NOT_SINCE_RESTART.to_string())?;
        let (executor, instruction, app, browser) = match request {
            TaskRequest::ComputerUse { app, objective } => {
                (COMPUTER_USE_EXECUTOR_ID, objective, Some(app), None)
            }
            TaskRequest::BrowserUse { objective, browser } => (
                BROWSER_USE_EXECUTOR_ID,
                objective,
                None,
                Some(match browser {
                    Browser::Jt => "jt".to_string(),
                    Browser::User => "user".to_string(),
                }),
            ),
        };
        // Persist this task's inputs: retries recover its browser from these arguments.
        let call_arguments = serde_json::json!({
            "executor": executor,
            "instruction": instruction,
            "app": app,
            "browser": browser,
        })
        .to_string();
        let work = Work {
            executor: executor.to_string(),
            instruction,
            app,
            browser,
            cwd: record.cwd.clone(),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: Authority::AskUser,
            conversation,
            // The task's news joins the caller's: the call that started the coding agent.
            call_id: record.call_id.clone(),
            call_arguments,
        };
        let host = WorkHost {
            config: context.config,
            agent_control: context.agent_control,
            shell: context.shell,
            session: context.session.upgrade(),
        };
        let caller = Caller::CodingAgent {
            executor: caller.caller_executor.clone(),
            delegation: caller.delegation.clone(),
            steps: caller.budget.steps,
            work_time: caller.budget.work_time,
        };
        crate::executors::start_for(host, work, caller)
            .await
            .map_err(|error| error.to_string())
    }
}

impl TaskHost for Host {
    fn start(
        &self,
        caller: &GrantScope,
        request: TaskRequest,
    ) -> HostFuture<'_, Result<TaskId, String>> {
        let caller = caller.clone();
        Box::pin(async move { self.start_task(&caller, request).await })
    }

    fn watch(
        &self,
        caller: &GrantScope,
        task: &TaskId,
    ) -> Result<watch::Receiver<TaskState>, String> {
        if !self
            .manager
            .get(&caller.delegation)
            .is_ok_and(|caller| takes_calls(&caller))
        {
            return Err(NOT_WORKING.to_string());
        }
        let record = self
            .manager
            .get(&task.0)
            .map_err(|_| format!("There is no task {task}."))?;
        if record.parent_id.as_deref() != Some(caller.delegation.as_str()) {
            return Err(format!("You have no task {task}."));
        }
        let state = state_of(
            &record,
            lock(&self.cancelled_by_caller).contains(&task.0),
            queued(&record),
        );
        let mut tasks = lock(&self.tasks);
        let sender = tasks
            .entry(task.0.clone())
            .or_insert_with(|| watch::channel(state.clone()).0);
        sender.send_if_modified(|current| {
            let changed = *current != state;
            *current = state;
            changed
        });
        Ok(sender.subscribe())
    }

    fn cancel(&self, task: &TaskId, by: CancelledBy) -> HostFuture<'_, ()> {
        let task = task.clone();
        Box::pin(async move {
            if by == CancelledBy::Caller {
                lock(&self.cancelled_by_caller).insert(task.0.clone());
            }
            match self.manager.stop(&task.0).await {
                Ok(record) => self.note(&record),
                Err(error) => warn!("could not stop task {task}: {error}"),
            }
        })
    }
}

#[cfg(test)]
#[path = "agent_tools_host_tests.rs"]
mod tests;
