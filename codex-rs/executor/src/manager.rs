//! The delegations JT runs: each one an executor process with one session, its record kept
//! current as the executor works, and what happens told to JT's listeners.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::protocol::ContentBlock;
use crate::protocol::RequestPermissionResponse;
use crate::protocol::SessionConfigOption;
use crate::protocol::SessionId;
use crate::protocol::SessionUpdate;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::AcpClient;
use crate::AgentEvent;
use crate::Authority;
use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::DelegationStore;
use crate::PermissionRequest;
use crate::Strategy;
use crate::TaskJournal;
use crate::goal_loop;
use crate::journal::JournalEntry;
use crate::journal::JournalStore;
use crate::now_millis;
use crate::record_updates::OpenMessage;
use crate::record_updates::journal_entry;
use crate::record_updates::note_goal;
use crate::record_updates::note_thread_status;
use crate::record_updates::note_update;
use crate::record_updates::pending_interaction;
use crate::record_updates::shows_screen;
pub(crate) use crate::record_updates::stop_reason_name;
use crate::registry;
use crate::session_setup::GOAL_CONTROL_METHOD;
use crate::session_setup::apply_options;
use crate::session_setup::prompt_content;
use crate::session_setup::reviews_itself;
use crate::session_setup::supports_goal;
use crate::session_setup::supports_goal_budget;

const EVENT_CAPACITY: usize = 256;

/// Why a token budget is refused on an executor that cannot keep one.
pub(crate) const NO_GOAL_BUDGET: &str =
    "this executor does not keep a token budget for a goal: leave out token_budget";

/// How fast the executor should work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Standard,
    Fast,
}

/// New work for an executor.
#[derive(Debug, Clone)]
pub struct DelegateRequest {
    pub executor: String,
    pub conversation_id: Option<String>,
    /// The model's call that asked for the work.
    pub call_id: Option<String>,
    /// The original arguments of the model's delegate call.
    pub call_arguments: Option<String>,
    pub cwd: PathBuf,
    pub instruction: String,
    /// Files the work concerns, given to the executor by path.
    pub attachments: Vec<PathBuf>,
    pub strategy: Strategy,
    /// The tokens a goal may spend; none unless the user asked for a budget.
    pub token_budget: Option<i64>,
    /// What done means for a goal.
    pub contract: Option<crate::GoalContract>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub speed: Option<Speed>,
    pub authority: Authority,
    /// The user's environment the executor runs in.
    pub env: BTreeMap<String, String>,
    /// The agent itself, for an executor JT runs inside its backend.
    pub agent: Option<crate::InProcessLaunch>,
}

/// What a delegation did, for JT's listeners.
#[derive(Debug, Clone)]
pub enum DelegationEvent {
    /// Its record changed: a turn started or ended, it failed or stopped, or it waits.
    Changed(Box<DelegationRecord>),
    /// The executor reported progress.
    Update {
        id: String,
        update: Box<SessionUpdate>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum DelegationError {
    #[error(transparent)]
    Launch(#[from] registry::LaunchError),
    #[error(transparent)]
    Client(#[from] crate::AcpClientError),
    #[error("could not save the delegation: {0}")]
    Store(#[from] std::io::Error),
    #[error("no delegation is named `{0}`")]
    Unknown(String),
    #[error("{0}")]
    Refused(String),
}

pub type Result<T> = std::result::Result<T, DelegationError>;

/// A delegation whose executor is running.
pub(crate) struct Live {
    pub(crate) client: Arc<AcpClient>,
    pub(crate) session_id: SessionId,
    pub(crate) record: DelegationRecord,
    /// The settings the executor's session offers now.
    pub(crate) config_options: Vec<SessionConfigOption>,
    pub(crate) permissions: HashMap<String, PermissionRequest>,
    /// The requests answered lately, each with the option it was answered with and when, so a
    /// repeated answer can be told from a conflicting one.
    pub(crate) answered: HashMap<String, Answered>,
    /// The requests withdrawn because their draft's review expired: an answer to one later is
    /// told it expired.
    pub(crate) expired: HashSet<String>,
    pub(crate) turn_running: bool,
    /// A scheduled or outstanding prompt; native idle can arrive before its reply.
    pub(crate) prompt_pending: bool,
    pub(crate) scheduled_turn: Option<CancellationToken>,
    /// Native thread status is authoritative, including turns started by extensions.
    pub(crate) thread_status_seen: bool,
    /// Steers waiting for the running turn to end, oldest first.
    pub(crate) queued: Vec<Vec<ContentBlock>>,
    /// The executor's message its next chunk may continue; none at a turn's start.
    pub(crate) open_message: Option<OpenMessage>,
    /// Since when the time of a goal JT drives is not yet counted, while the goal is active.
    pub(crate) goal_clock: Option<std::time::Instant>,
    /// Counts the turns and judgements of a goal JT drives: a judgement is applied only while it
    /// is the latest.
    pub(crate) goal_ticket: u64,
}

/// How a waiting request was answered.
pub(crate) struct Answered {
    /// The option's handle, as the answer gave it.
    pub(crate) option_id: String,
    pub(crate) at: std::time::Instant,
}

/// A command an executor asks permission to run, for JT's approvals reviewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPermission {
    pub executor: String,
    pub command: Vec<String>,
    pub cwd: PathBuf,
    /// The executor's own description of the call.
    pub title: Option<String>,
}

/// What JT's approvals reviewer decided about an executor's command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionVerdict {
    Allow,
    Deny,
    /// The user decides, with the reviewer's reason.
    Ask(String),
}

/// What a delegation's executor gets of JT's own MCP server: its address and a fresh grant for
/// the delegation, or nothing. Called at every start and every load of an executor JT launches.
pub type ToolsProvider = Arc<dyn Fn(&DelegationRecord) -> Option<crate::JtServer> + Send + Sync>;

/// Observes each published record synchronously, for lifecycle bookkeeping that cannot lose
/// transitions when an asynchronous subscriber lags. The observer must not block on async work.
pub type RecordObserver = Arc<dyn Fn(&DelegationRecord) + Send + Sync>;

/// Reviews the commands of the delegations one conversation made.
pub type PermissionReviewer = Arc<
    dyn Fn(CommandPermission) -> Pin<Box<dyn Future<Output = PermissionVerdict> + Send>>
        + Send
        + Sync,
>;

/// What a change runs between reading its record and saving it.
#[cfg(test)]
type AfterRead = Box<dyn FnOnce(&DelegationRecord)>;

#[cfg(test)]
thread_local! {
    /// What a change made on this thread runs between reading its record and saving it.
    static PAUSE_AFTER_READ: std::cell::RefCell<Option<AfterRead>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) struct Inner {
    /// Itself, for the timers that let idle executors go.
    this: Weak<Inner>,
    pub(crate) store: DelegationStore,
    /// What each delegation's executor reported doing, beside its record.
    pub(crate) journal: JournalStore,
    pub(crate) carried: Option<PathBuf>,
    pub(crate) credentials: BTreeMap<String, String>,
    pub(crate) homes: Option<PathBuf>,
    pub(crate) live: Mutex<HashMap<String, Live>>,
    pub(crate) events: broadcast::Sender<DelegationEvent>,
    /// Each conversation's approvals reviewer, for its delegations under reviewed authority.
    pub(crate) reviewers: Mutex<HashMap<String, PermissionReviewer>>,
    /// Each conversation's judge, for the goals JT drives for its delegations.
    pub(crate) judges: Mutex<HashMap<String, Arc<dyn crate::GoalJudge>>>,
    /// What gives each executor JT launches its access to JT's own MCP server.
    pub(crate) tools: Mutex<Option<ToolsProvider>>,
    record_observer: Mutex<Option<RecordObserver>>,
    /// Brings a task's window forward for the user who takes control of it.
    pub(crate) raiser: Mutex<Option<crate::Raiser>>,
    /// Work JT is starting again or taking up, until its executor is live.
    pub(crate) claims: Mutex<HashSet<String>>,
    /// JT is shutting down: no turn starts until its delegations are ended.
    pub(crate) shutting_down: AtomicBool,
    /// One lock per delegation, held from reading its running record, or ending it, to saving
    /// and telling it; kept only while a save holds or waits for it.
    saving: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// How long an executor JT launched is kept with nothing to do, in milliseconds.
    idle_release_ms: AtomicU64,
    /// Notified as an executor's exit is about to be saved.
    #[cfg(test)]
    exit_saving: tokio::sync::Notify,
    /// Where a test holds a goal's judgement after it is applied.
    #[cfg(test)]
    pub(crate) judgement_hold: goal_loop::JudgementHold,
}

/// How long an executor JT launched is kept with nothing to do before it is let go; a later
/// steer or resume takes its session up again.
const IDLE_RELEASE: Duration = Duration::from_secs(300);

/// Whether `live`'s executor has nothing to do and can take its session up again once let go:
/// one JT launched, which resumes or loads sessions, with no turn, question, correction or user
/// hold, and work that is idle, stopped or failed.
fn releasable(live: &Live) -> bool {
    registry::executor(&live.record.executor).is_some_and(|definition| !definition.in_process)
        && (live.client.supports_resume_session() || live.client.supports_load_session())
        && !live.turn_running
        && !live.prompt_pending
        && live.scheduled_turn.is_none()
        && live.record.pending.is_empty()
        && live.permissions.is_empty()
        && live.queued.is_empty()
        && live.record.holder == crate::Holder::Agent
        && matches!(
            live.record.status,
            DelegationStatus::Idle | DelegationStatus::Stopped | DelegationStatus::Failed
        )
}

/// Delegation `id`, claimed while JT starts it again or takes it up: until the claim ends, the
/// work reads starting and a second such control is refused.
pub(crate) struct Claim {
    inner: Arc<Inner>,
    id: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.inner.claims().remove(&self.id);
    }
}

/// JT's delegations.
#[derive(Clone)]
pub struct ExecutorManager {
    pub(crate) inner: Arc<Inner>,
}

impl ExecutorManager {
    /// Delegations are kept in `store`; `carried` is the folder of adapters JT ships,
    /// `credentials` the sign-ins JT holds for executors, by their methods, and `homes` the
    /// folder of each executor's own home (without one, executors use the homes their
    /// environment names).
    pub fn new(
        store: DelegationStore,
        carried: Option<PathBuf>,
        credentials: BTreeMap<String, String>,
        homes: Option<PathBuf>,
    ) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            inner: Arc::new_cyclic(|this| Inner {
                this: this.clone(),
                journal: JournalStore::new(store.folder()),
                store,
                carried,
                credentials,
                homes,
                live: Mutex::new(HashMap::new()),
                events,
                reviewers: Mutex::new(HashMap::new()),
                judges: Mutex::new(HashMap::new()),
                tools: Mutex::new(None),
                record_observer: Mutex::new(None),
                raiser: Mutex::new(None),
                claims: Mutex::new(HashSet::new()),
                shutting_down: AtomicBool::new(false),
                saving: Mutex::new(HashMap::new()),
                idle_release_ms: AtomicU64::new(
                    u64::try_from(IDLE_RELEASE.as_millis()).unwrap_or(u64::MAX),
                ),
                #[cfg(test)]
                exit_saving: tokio::sync::Notify::new(),
                #[cfg(test)]
                judgement_hold: goal_loop::JudgementHold::default(),
            }),
        }
    }

    /// Sets how long an executor JT launched is kept with nothing to do before it is let go.
    pub fn set_idle_release(&self, after: Duration) {
        self.inner.idle_release_ms.store(
            u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }

    /// Sets how a task's window is brought forward when the user takes control of it; without
    /// one, nothing is raised.
    pub fn set_raiser(&self, raiser: crate::Raiser) {
        *self
            .inner
            .raiser
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(raiser);
    }

    /// Sets the approvals reviewer for the delegations of conversation `conversation_id`.
    pub fn set_reviewer(&self, conversation_id: &str, reviewer: PermissionReviewer) {
        self.inner
            .reviewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(conversation_id.to_string(), reviewer);
    }

    /// Sets what gives each executor JT launches its access to JT's own MCP server: Codex in its
    /// home, Claude Code and Gemini CLI over ACP. Agents JT runs itself get none.
    pub fn set_tools(&self, provider: ToolsProvider) {
        *self
            .inner
            .tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(provider);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DelegationEvent> {
        self.inner.events.subscribe()
    }

    /// Sets the synchronous lifecycle observer; ordinary UI listeners use `subscribe`.
    pub fn set_record_observer(&self, observer: RecordObserver) {
        *self
            .inner
            .record_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(observer);
    }

    /// Every delegation JT has made, newest first, running ones as they are now.
    pub fn list(&self) -> Result<Vec<DelegationRecord>> {
        let mut records = self.inner.store.list()?;
        let live = self.inner.live();
        let claims = self.inner.claims();
        for record in &mut records {
            *record = match live.get(&record.id) {
                Some(running) => running.record.clone(),
                None => self.not_live(record.clone(), &claims),
            };
        }
        Ok(records)
    }

    pub fn get(&self, id: &str) -> Result<DelegationRecord> {
        if let Some(running) = self.inner.live().get(id) {
            return Ok(running.record.clone());
        }
        let record = self
            .inner
            .store
            .load(id)?
            .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
        Ok(self.not_live(record, &self.inner.claims()))
    }

    /// How a record JT does not run reads: starting while JT starts it again or takes it up,
    /// otherwise as it was left.
    fn not_live(&self, record: DelegationRecord, claims: &HashSet<String>) -> DelegationRecord {
        if claims.contains(&record.id) {
            return DelegationRecord {
                status: DelegationStatus::Starting,
                ..record
            };
        }
        crate::manage::settled(record)
    }

    /// Claims delegation `id` while JT starts it again or takes it up; refused when another
    /// control already has.
    pub(crate) fn claim(&self, id: &str) -> Result<Claim> {
        if !self.inner.claims().insert(id.to_string()) {
            return Err(DelegationError::Refused(
                crate::control::CHANGED.to_string(),
            ));
        }
        Ok(Claim {
            inner: Arc::clone(&self.inner),
            id: id.to_string(),
        })
    }

    /// What delegation `id`'s executor reported doing: its plan and its actions. An action of work
    /// JT does not run is no longer under way.
    pub fn journal(&self, id: &str) -> Result<TaskJournal> {
        let live = self.inner.live().contains_key(id);
        if !live && self.inner.store.load(id)?.is_none() {
            return Err(DelegationError::Unknown(id.to_string()));
        }
        Ok(self.inner.journal.read(id, live)?)
    }

    /// JT is stopping: the work it runs is marked interrupted and saved before its executors
    /// close, so none of it reads as failed because its executor went away with JT. JT then
    /// cancels their running turns and lets go of them. Nothing runs again until the user or the
    /// model asks.
    pub fn shutdown(&self) {
        // Before the first is ended: a delegation still waiting its turn here starts no turn.
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        let ids: Vec<String> = self.inner.live().keys().cloned().collect();
        for id in ids {
            // Each ends under its save lock, so no change read before it is saved after it.
            let Some(live) = self.inner.in_save_order(&id, || {
                let mut live = self.inner.live().remove(&id)?;
                if let Some(scheduled) = live.scheduled_turn.take() {
                    scheduled.cancel();
                }
                if crate::manage::interrupt(&mut live.record) {
                    live.record.updated_at = now_millis();
                    self.inner.save_and_announce(&live.record);
                }
                Some(live)
            }) else {
                continue;
            };
            // Its turn is cut off with JT, so an executor JT runs in-process, or one that would
            // outlive the backend, stops working rather than going on unrecorded.
            if live.turn_running && live.client.cancel(live.session_id.clone()).is_err() {
                // The executor has closed already.
            }
        }
        // All ended: work started from now on, such as a retry, runs as usual.
        self.inner.shutting_down.store(false, Ordering::SeqCst);
    }

    /// Starts the work and returns once the executor has it; its progress and end come as
    /// events.
    pub async fn delegate(&self, request: DelegateRequest) -> Result<DelegationRecord> {
        self.delegate_under(None, request).await
    }

    /// Starts work a coding agent asked of JT's own tools, as a child of the coding agent's
    /// delegation `parent`: stopping the parent stops it.
    pub async fn delegate_child(
        &self,
        parent: &str,
        request: DelegateRequest,
    ) -> Result<DelegationRecord> {
        self.delegate_under(Some(parent.to_string()), request).await
    }

    async fn delegate_under(
        &self,
        parent: Option<String>,
        request: DelegateRequest,
    ) -> Result<DelegationRecord> {
        let definition = registry::executor(&request.executor)
            .ok_or_else(|| registry::LaunchError::Unknown(request.executor.clone()))?;
        let launch = self.launch(definition, &request)?;
        let mut record = DelegationRecord::new(
            definition.id,
            request.cwd.clone(),
            request.instruction.clone(),
            request.strategy,
        );
        record.conversation_id = request.conversation_id.clone();
        record.call_id = request.call_id.clone();
        record.call_arguments = request.call_arguments.clone();
        record.parent_id = parent;
        record.authority = request.authority;
        record.contract = request.contract.clone();
        self.run(record, &request, launch).await
    }

    /// How `request`'s executor starts: its command, or none for an agent JT runs itself, which
    /// the request must carry. The executor's home is prepared when its run starts, once its
    /// record exists.
    pub(crate) fn launch(
        &self,
        definition: &registry::ExecutorDefinition,
        request: &DelegateRequest,
    ) -> Result<Option<crate::AgentLaunch>> {
        match (&request.agent, definition.in_process) {
            (Some(_), true) => Ok(None),
            (None, false) => Ok(Some(registry::resolve_launch(
                definition,
                &request.env,
                self.inner.carried.as_deref(),
            )?)),
            _ => Err(DelegationError::Refused(format!(
                "{} cannot be started this way",
                definition.name
            ))),
        }
    }

    /// Runs `record`'s work afresh: its executor started in its own home, a new session with
    /// `request`'s settings and JT's own MCP server where the executor takes it over ACP, then
    /// its first turn, or its goal set. A goal on an executor without goal control is JT's to
    /// drive: its first turn is the goal, and JT's loop judges each turn.
    pub(crate) async fn run(
        &self,
        mut record: DelegationRecord,
        request: &DelegateRequest,
        launch: Option<crate::AgentLaunch>,
    ) -> Result<DelegationRecord> {
        // A new run's goal is reported afresh; an earlier run's is not its. A goal's budget is
        // the one asked for, kept from the start, so even a run that fails before its goal is
        // set keeps it.
        record.goal = request
            .token_budget
            .filter(|_| request.strategy == Strategy::Goal)
            .map(|budget| {
                let now = now_millis();
                crate::GoalRecord {
                    status: crate::GoalStatus::Active,
                    token_budget: Some(budget),
                    tokens_used: 0,
                    time_used_seconds: 0,
                    created_at: now,
                    updated_at: now,
                }
            });
        let mut mcp_servers = Vec::new();
        let launch = match launch {
            Some(mut launch) => {
                let jt = self.inner.agent_tools(&record);
                let env = registry::executor(&record.executor)
                    .ok_or_else(|| {
                        DelegationError::from(registry::LaunchError::Unknown(
                            record.executor.clone(),
                        ))
                    })
                    .and_then(|definition| {
                        self.inner
                            .executor_env(definition, &record.cwd, &launch.env, jt.as_ref())
                    });
                match env {
                    Ok(env) => launch.env = env,
                    Err(error) => return Err(self.fail_new(record, error)),
                }
                mcp_servers = crate::homes::acp_servers(&record.executor, jt.as_ref());
                Some(launch)
            }
            None => None,
        };
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let in_process = launch.is_none();
        let started = match (launch, &request.agent) {
            (Some(launch), _) => AcpClient::start(launch, &self.inner.credentials, events_tx).await,
            (None, Some(agent)) => AcpClient::start_in_process(agent.0.as_ref(), events_tx).await,
            (None, None) => unreachable!("an executor JT runs itself always has its agent"),
        };
        let client = match started {
            Ok(client) => Arc::new(client),
            Err(error) => return Err(self.fail_new(record, error.into())),
        };
        // An agent JT serves itself is told its delegation, so its work is counted under it.
        let session = if in_process {
            client
                .new_delegated_session(request.cwd.clone(), &record.id)
                .await
        } else {
            client.new_session(request.cwd.clone(), mcp_servers).await
        };
        let session = match session {
            Ok(session) => session,
            Err(error) => return Err(self.fail_new(record, error.into())),
        };
        // Only an executor whose goal control takes a budget keeps one, enforcing it itself.
        if request.token_budget.is_some() && !supports_goal_budget(&client) {
            return Err(self.fail_new(record, DelegationError::Refused(NO_GOAL_BUDGET.to_string())));
        }
        let config_options = match apply_options(&client, &session, request).await {
            Ok(options) => options,
            Err(error) => return Err(self.fail_new(record, error)),
        };
        record.session_id = Some(session.session_id.to_string());
        let use_goal = request.strategy == Strategy::Goal;
        record.goal_objective = use_goal.then(|| {
            let mut objective = request.instruction.clone();
            for content in prompt_content(request).into_iter().skip(1) {
                if let ContentBlock::ResourceLink { name, uri } = content {
                    objective.push_str(&format!("\n\n[@{name}]({uri})"));
                }
            }
            objective
        });
        record.goal_loop = None;
        let drives_goal = use_goal && !supports_goal(&client);
        if drives_goal {
            goal_loop::start(&mut record);
        }
        record.status = DelegationStatus::Running;
        record.updated_at = now_millis();
        self.inner.store.save(&record)?;
        self.inner.live().insert(
            record.id.clone(),
            Live {
                client: Arc::clone(&client),
                session_id: session.session_id.clone(),
                record: record.clone(),
                config_options,
                permissions: HashMap::new(),
                answered: HashMap::new(),
                expired: HashSet::new(),
                turn_running: true,
                prompt_pending: false,
                scheduled_turn: None,
                thread_status_seen: false,
                queued: Vec::new(),
                open_message: None,
                goal_clock: drives_goal.then(std::time::Instant::now),
                goal_ticket: 0,
            },
        );
        self.spawn_event_pump(record.id.clone(), events_rx);
        if let Some(objective) = &record.goal_objective
            && !drives_goal
        {
            // The executor keeps working toward the goal on its own, within its budget: only this
            // first set carries it, so later sets keep it and what it has spent.
            let mut set = serde_json::json!({
                "sessionId": session.session_id.0,
                "action": "set",
                "objective": objective,
            });
            if let Some(budget) = request.token_budget {
                set["tokenBudget"] = budget.into();
            }
            if let Err(error) = client.extension(GOAL_CONTROL_METHOD, set).await {
                if let Some(live) = self.inner.live().remove(&record.id) {
                    record = live.record;
                }
                return Err(self.fail_new(record, error.into()));
            }
        } else {
            self.spawn_turn(record.id.clone(), prompt_content(request));
        }
        self.inner.changed(&record.id);
        self.get(&record.id)
    }

    fn fail_new(&self, mut record: DelegationRecord, error: DelegationError) -> DelegationError {
        record.status = DelegationStatus::Failed;
        record.last_error = Some(error.to_string());
        record.updated_at = now_millis();
        record.pending.clear();
        self.inner.save_and_announce(&record);
        error
    }

    /// Runs one turn of a running delegation's session.
    pub(crate) fn spawn_turn(&self, id: String, content: Vec<ContentBlock>) {
        // A turn started while JT shuts down would reach its executor only to be cancelled.
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let scheduled = CancellationToken::new();
        let Some(executor) = self
            .inner
            .with_live(&id, |live| begin_turn(live, &scheduled))
        else {
            return;
        };
        self.send_turn(id, executor, scheduled, content);
    }

    /// Sends `content` as the turn [`begin_turn`] marked started with `scheduled`, to `executor`'s
    /// session, unless the turn was cancelled before it went.
    pub(crate) fn send_turn(
        &self,
        id: String,
        executor: (Arc<AcpClient>, SessionId),
        scheduled: CancellationToken,
        content: Vec<ContentBlock>,
    ) {
        let inner = Arc::clone(&self.inner);
        let (client, session_id) = executor;
        inner.changed(&id);
        tokio::spawn(async move {
            if scheduled.is_cancelled() || inner.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            inner.with_live(&id, |live| live.scheduled_turn = None);
            // The turn's end arrives as an event, after the updates sent during it.
            if let Err(error) = client.prompt(session_id, content).await {
                warn!("delegation {id}'s turn failed: {error}");
            }
        });
    }

    pub(crate) fn spawn_event_pump(
        &self,
        id: String,
        mut events: mpsc::UnboundedReceiver<AgentEvent>,
    ) {
        let manager = self.clone();
        let inner = Arc::clone(&self.inner);
        // A retry replaces the run; what the replaced run still reports is no longer the work's.
        let run = inner
            .with_live(&id, |live| Arc::downgrade(&live.client))
            .unwrap_or_default();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    AgentEvent::Update(notification) => {
                        let looked = shows_screen(&notification.update);
                        let noted = inner.with_run(&id, &run, |live| {
                            note_update(&mut live.record, &mut live.open_message, &notification);
                            // The goal first: a goal that ended reads idle when the turn does.
                            let goal_changed = note_goal(live, &notification.update);
                            let changed = note_thread_status(live, &notification.update);
                            // A screen the agent took after the user handed back: it has looked
                            // again. A refused action shows none.
                            let looked_again = looked && live.record.resume_observation_required;
                            if looked_again {
                                live.record.resume_observation_required = false;
                            }
                            (
                                changed || goal_changed || looked_again,
                                changed && !live.turn_running,
                            )
                        });
                        if noted.is_none() {
                            continue;
                        }
                        if let Some((_, turn_ended)) = noted {
                            if let Some(entry) = journal_entry(&notification.update, now_millis()) {
                                inner.journal_append(&id, &entry);
                            }
                            if turn_ended {
                                inner.journal_append(
                                    &id,
                                    &JournalEntry::TurnEnded { at: now_millis() },
                                );
                            }
                        }
                        if noted.is_some_and(|(changed, _)| changed) {
                            inner.changed(&id);
                        }
                        let update = DelegationEvent::Update {
                            id: id.clone(),
                            update: Box::new(notification.update),
                        };
                        if inner.events.send(update).is_err() {
                            // Nobody listens right now; the record still has it.
                        }
                    }
                    AgentEvent::Permission(request) => {
                        let Some(authority) =
                            inner.with_run(&id, &run, |live| live.record.authority)
                        else {
                            request.respond(RequestPermissionResponse::cancelled());
                            continue;
                        };
                        let choose = |kinds: [&str; 2]| {
                            kinds.iter().find_map(|kind| {
                                request
                                    .request
                                    .options
                                    .iter()
                                    .find(|option| option.kind == *kind)
                                    .map(|option| option.option_id.clone())
                            })
                        };
                        let reject = choose(["reject_once", "reject_always"]);
                        let allow = choose(["allow_once", "allow_always"]);
                        if authority == Authority::RefuseAll {
                            // JT's policy never asks the user, so JT answers as its own gate does.
                            request.respond(match reject {
                                Some(option) => RequestPermissionResponse::selected(option),
                                None => RequestPermissionResponse::cancelled(),
                            });
                            continue;
                        }
                        if authority == Authority::FullAccess
                            && let Some(allow) = allow
                        {
                            // The user gave JT full access; an executor without such a mode asks.
                            request.respond(RequestPermissionResponse::selected(allow));
                            continue;
                        }
                        // Read Only work's requests go to JT's reviewer too, which hands them
                        // to the user when the conversation's approvals are the user's.
                        if matches!(authority, Authority::Reviewed | Authority::ReadOnly)
                            && let Some((permission, reviewer)) =
                                inner.reviewed_command(&id, &request)
                        {
                            let inner = Arc::clone(&inner);
                            let id = id.clone();
                            tokio::spawn(async move {
                                let mut request = request;
                                let verdict = tokio::select! {
                                    biased;
                                    _ = request.cancelled() => return,
                                    verdict = reviewer(permission) => verdict,
                                };
                                // The reviewer's yes is for this one command: never a lasting rule.
                                let allow_once = request
                                    .request
                                    .options
                                    .iter()
                                    .find(|option| option.kind == "allow_once")
                                    .map(|option| option.option_id.clone());
                                match (verdict, allow_once) {
                                    (PermissionVerdict::Allow, Some(allow)) => {
                                        request.respond(RequestPermissionResponse::selected(allow))
                                    }
                                    (PermissionVerdict::Deny, _) => {
                                        request.respond(match reject {
                                            Some(option) => {
                                                RequestPermissionResponse::selected(option)
                                            }
                                            None => RequestPermissionResponse::cancelled(),
                                        });
                                    }
                                    // An allow the executor offers no way to give is the user's.
                                    (PermissionVerdict::Allow, None) => {
                                        inner.ask_user(&id, request, /*note*/ None);
                                    }
                                    (PermissionVerdict::Ask(note), _) => {
                                        inner.ask_user(&id, request, Some(note));
                                    }
                                }
                            });
                            continue;
                        }
                        inner.ask_user(&id, request, /*note*/ None);
                    }
                    AgentEvent::TurnEnded { result, .. } => {
                        let turn = inner.with_run(&id, &run, |live| {
                            let ended = !live.thread_status_seen;
                            // A turn of a goal JT drives is judged before the work goes on.
                            let goal_turn = ended
                                && result.is_ok()
                                && live.record.status.is_working()
                                && goal_loop::goes_on(&live.record);
                            if ended {
                                live.turn_running = false;
                                live.permissions.clear();
                                live.record.pending.clear();
                            }
                            match result {
                                Ok(stop_reason) => {
                                    live.record.last_stop_reason =
                                        Some(stop_reason_name(stop_reason));
                                    // A paused turn's end leaves the work paused.
                                    if ended && live.record.status.is_working() {
                                        live.record.status = if goal_turn {
                                            DelegationStatus::Running
                                        } else {
                                            DelegationStatus::Idle
                                        };
                                    }
                                }
                                Err(error) => {
                                    if ended
                                        && !matches!(
                                            live.record.status,
                                            DelegationStatus::Stopped | DelegationStatus::Paused
                                        )
                                    {
                                        // A goal JT drives cannot go on from failed work, so it
                                        // is blocked instead of left active.
                                        if goal_loop::goes_on(&live.record) {
                                            goal_loop::halt(live, crate::GoalStatus::Blocked);
                                        }
                                        live.record.status = DelegationStatus::Failed;
                                        live.record.last_error = Some(error);
                                    }
                                }
                            }
                            // The user's words come first: a goal's turn is judged once none wait.
                            let next = ((live.record.status == DelegationStatus::Idle
                                || goal_turn)
                                && !live.queued.is_empty())
                            .then(|| live.queued.remove(0));
                            let judging =
                                (goal_turn && next.is_none()).then(|| goal_loop::judging(live));
                            (ended, next, judging)
                        });
                        let Some((ended, next, judging)) = turn else {
                            continue;
                        };
                        if ended {
                            inner
                                .journal_append(&id, &JournalEntry::TurnEnded { at: now_millis() });
                        }
                        // A resume may proceed only after the turn's receipts have settled.
                        inner.with_live(&id, |live| live.prompt_pending = false);
                        inner.changed(&id);
                        if let Some(content) = next {
                            manager.spawn_turn(id.clone(), content);
                        }
                        if let Some(judging) = judging {
                            manager.spawn_judgement(id.clone(), run.clone(), judging);
                        }
                    }
                    AgentEvent::Closed { error } => {
                        // Ended under the save lock: a change read before the exit is saved and
                        // told first, and one read after finds no running record.
                        #[cfg(test)]
                        inner.exit_saving.notify_one();
                        inner.in_save_order(&id, || {
                            let ended = {
                                let mut live = inner.live();
                                let ours = live.get(&id).is_some_and(|live| is_run(live, &run));
                                if ours { live.remove(&id) } else { None }
                            };
                            let Some(mut live) = ended else {
                                return;
                            };
                            inner
                                .journal_append(&id, &JournalEntry::TurnEnded { at: now_millis() });
                            if live.record.status != DelegationStatus::Stopped {
                                // Nothing is left to drive a goal JT drives: it is blocked.
                                if goal_loop::goes_on(&live.record) {
                                    goal_loop::halt(&mut live, crate::GoalStatus::Blocked);
                                }
                                live.record.status = DelegationStatus::Failed;
                                live.record.last_error = Some(
                                    error.unwrap_or_else(|| "the executor exited".to_string()),
                                );
                            }
                            live.record.pending.clear();
                            // No agent is left to wait for the user's hand back.
                            live.record.holder = crate::Holder::Agent;
                            live.record.resume_observation_required = false;
                            live.record.updated_at = now_millis();
                            inner.save_and_announce(&live.record);
                        });
                        return;
                    }
                }
            }
        });
    }
}

/// Marks a turn of `live` started, to be sent under `scheduled`: the work runs, and what the
/// last turn said, and a judgement of it, no longer apply. The executor and session it goes to.
pub(crate) fn begin_turn(
    live: &mut Live,
    scheduled: &CancellationToken,
) -> (Arc<AcpClient>, SessionId) {
    live.turn_running = true;
    live.prompt_pending = true;
    // A judgement of the goal's last turn no longer applies.
    live.goal_ticket = live.goal_ticket.wrapping_add(1);
    live.scheduled_turn = Some(scheduled.clone());
    live.thread_status_seen = false;
    live.record.status = DelegationStatus::Running;
    live.record.last_message = None;
    live.open_message = None;
    live.record.last_stop_reason = None;
    live.record.last_error = None;
    (Arc::clone(&live.client), live.session_id.clone())
}

impl Inner {
    /// The command and the conversation's reviewer, when JT's approvals reviewer should decide
    /// the request: the executor reviews nothing itself and asks to run a command.
    fn reviewed_command(
        &self,
        id: &str,
        request: &PermissionRequest,
    ) -> Option<(CommandPermission, PermissionReviewer)> {
        let command = command_of(request.request.tool_call.raw_input.as_ref())?;
        let (reviews_itself, conversation_id, executor, cwd) = self.with_live(id, |live| {
            (
                reviews_itself(&live.config_options),
                live.record.conversation_id.clone(),
                live.record.executor.clone(),
                live.record.cwd.clone(),
            )
        })?;
        // Its own reviewer already decided; what it still asks is the user's.
        if reviews_itself {
            return None;
        }
        let reviewer = self
            .reviewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&conversation_id?)
            .cloned()?;
        Some((
            CommandPermission {
                executor,
                command,
                cwd,
                title: request.request.tool_call.title.clone(),
            },
            reviewer,
        ))
    }

    /// Leaves a permission request to the user, through the delegation's record.
    fn ask_user(self: &Arc<Self>, id: &str, request: PermissionRequest, note: Option<String>) {
        let expiry = self.with_live(id, |live| {
            // A cooperative worker's in-flight step can still ask after pause dismissed its
            // earlier requests. Keep the pause, and dismiss this one too.
            if live.record.status == DelegationStatus::Paused {
                request.respond(RequestPermissionResponse::cancelled());
                return None;
            }
            let interaction_id = uuid::Uuid::now_v7().to_string();
            let executor = live.record.executor.clone();
            let mut pending =
                match pending_interaction(&interaction_id, &request, &executor, now_millis()) {
                    Ok(pending) => pending,
                    // A draft JT does not trust is not put to the user.
                    Err(why) => {
                        warn!("refused delegation {id}'s request: {why}");
                        request.respond(RequestPermissionResponse::cancelled());
                        return None;
                    }
                };
            pending.note = note;
            let expires_at = pending.draft.as_ref().map(|draft| draft.expires_at);
            live.record.pending.push(pending);
            live.record.status = DelegationStatus::Waiting;
            live.permissions.insert(interaction_id.clone(), request);
            expires_at.map(|expires_at| (interaction_id, expires_at))
        });
        self.changed(id);
        // A draft's review ends at its expiry: the request is withdrawn then.
        if let Some(Some((interaction_id, expires_at))) = expiry {
            let inner = Arc::downgrade(self);
            let id = id.to_string();
            let wait = u64::try_from(expires_at.saturating_sub(now_millis())).unwrap_or(0);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(wait + 1)).await;
                if let Some(inner) = inner.upgrade() {
                    inner.withdraw_expired_draft(&id, &interaction_id);
                }
            });
        }
    }

    /// Adds `entry` to delegation `id`'s journal; a journal that cannot be written loses the entry,
    /// not the work.
    pub(crate) fn journal_append(&self, id: &str, entry: &JournalEntry) {
        if let Err(error) = self.journal.append(id, entry) {
            warn!("could not add to delegation {id}'s journal: {error}");
        }
    }

    pub(crate) fn claims(&self) -> MutexGuard<'_, HashSet<String>> {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn live(&self) -> MutexGuard<'_, HashMap<String, Live>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What the record's executor gets of JT's own MCP server, from the provider core set: a
    /// fresh grant each time. An agent JT runs itself gets none.
    pub(crate) fn agent_tools(&self, record: &DelegationRecord) -> Option<crate::JtServer> {
        if registry::executor(&record.executor).is_none_or(|definition| definition.in_process) {
            return None;
        }
        let provider = self
            .tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        provider(record)
    }

    /// The environment `definition` starts in for work in `cwd`: `env` with its own home, which
    /// pre-approves JT's own MCP server `jt` when there is one.
    pub(crate) fn executor_env(
        &self,
        definition: &registry::ExecutorDefinition,
        cwd: &std::path::Path,
        env: &BTreeMap<String, String>,
        jt: Option<&crate::JtServer>,
    ) -> Result<BTreeMap<String, String>> {
        let Some(homes) = &self.homes else {
            return Ok(env.clone());
        };
        crate::homes::prepare_with(definition.id, homes, cwd, env, jt).map_err(|error| {
            DelegationError::Refused(format!(
                "could not prepare {}'s home: {error}",
                definition.name
            ))
        })
    }

    pub(crate) fn with_live<T>(&self, id: &str, change: impl FnOnce(&mut Live) -> T) -> Option<T> {
        self.live().get_mut(id).map(change)
    }

    /// `change` applied to delegation `id` while `run` is the run JT does of it.
    pub(crate) fn with_run<T>(
        &self,
        id: &str,
        run: &Weak<AcpClient>,
        change: impl FnOnce(&mut Live) -> T,
    ) -> Option<T> {
        self.live()
            .get_mut(id)
            .filter(|live| is_run(live, run))
            .map(change)
    }

    /// Saves a running delegation's record and tells listeners. Changes are saved and told in the
    /// order they were read: two read at once and saved the other way round would leave the
    /// older on disk and told last, such as a resume's record without the question its agent
    /// asked as it resumed.
    pub(crate) fn changed(&self, id: &str) {
        self.in_save_order(id, || {
            // Work that ended meanwhile was saved as it ended; this change is older.
            let record = self.with_live(id, |live| {
                live.record.updated_at = now_millis();
                (
                    live.record.clone(),
                    releasable(live).then(|| Arc::downgrade(&live.client)),
                )
            });
            if let Some((record, idle)) = record {
                #[cfg(test)]
                if let Some(pause) = PAUSE_AFTER_READ.with(|pause| pause.borrow_mut().take()) {
                    pause(&record);
                }
                self.save_and_announce(&record);
                if let Some(run) = idle {
                    self.release_when_idle(id, run, record.updated_at);
                }
            }
        });
    }

    /// Lets the executor `run` of delegation `id` go once it has stayed as it was at `since`,
    /// with nothing to do, for the idle time. Its session stays recorded, so a later steer or
    /// resume takes it up again.
    fn release_when_idle(&self, id: &str, run: Weak<AcpClient>, since: i64) {
        let (Some(inner), Ok(runtime)) =
            (self.this.upgrade(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let after = Duration::from_millis(self.idle_release_ms.load(Ordering::SeqCst));
        let id = id.to_string();
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(after).await;
                let released = inner.in_save_order(&id, || {
                    let mut live = inner.live();
                    let Some(entry) = live.get(&id).filter(|live| {
                        is_run(live, &run) && live.record.updated_at == since && releasable(live)
                    }) else {
                        // It changed, or ended: a change of an idle record waits afresh.
                        return Ok(None);
                    };
                    // A control under way holds the executor too: it waits for the control,
                    // whose change, if any, starts the wait again.
                    if Arc::strong_count(&entry.client) > 1 {
                        return Err(());
                    }
                    Ok(live.remove(&id))
                });
                let Ok(released) = released else {
                    continue;
                };
                // Dropping it ends its executor: its input closes, then SIGTERM, then SIGKILL.
                drop(released);
                return;
            }
        });
    }

    /// Runs `save` under delegation `id`'s save lock, so its saves are made and told in the
    /// order their records were read; other delegations' saves do not wait for it.
    pub(crate) fn in_save_order<T>(&self, id: &str, save: impl FnOnce() -> T) -> T {
        let lock = Arc::clone(
            self.saving
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(id.to_string())
                .or_default(),
        );
        let saved = {
            let _saving = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            save()
        };
        drop(lock);
        // Forgotten once no other save holds or waits for it: they cloned it under this lock.
        let mut saving = self
            .saving
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if saving
            .get(id)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            saving.remove(id);
        }
        saved
    }

    pub(crate) fn save_and_announce(&self, record: &DelegationRecord) {
        if let Err(error) = self.store.save(record) {
            warn!("could not save delegation {}: {error}", record.id);
        }
        self.announce(record);
    }

    /// Tells listeners of a record already saved.
    pub(crate) fn announce(&self, record: &DelegationRecord) {
        let observer = self
            .record_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(observer) = observer {
            observer(record);
        }
        if self
            .events
            .send(DelegationEvent::Changed(Box::new(record.clone())))
            .is_err()
        {
            // Nobody listens right now; the record is saved.
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;

/// Whether `live` is the run whose executor is `run`.
fn is_run(live: &Live, run: &Weak<AcpClient>) -> bool {
    std::ptr::eq(Arc::as_ptr(&live.client), run.as_ptr())
}

/// The command a tool call runs, from its raw input: a command line or its arguments.
fn command_of(raw_input: Option<&serde_json::Value>) -> Option<Vec<String>> {
    match raw_input?.get("command")? {
        serde_json::Value::String(command) if !command.trim().is_empty() => {
            Some(vec![command.clone()])
        }
        serde_json::Value::Array(parts) if !parts.is_empty() => parts
            .iter()
            .map(|part| part.as_str().map(str::to_string))
            .collect(),
        _ => None,
    }
}
