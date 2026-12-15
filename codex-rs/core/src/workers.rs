//! JT's background agents, `computer_use` and `browser_use`. Each task runs in a thread of its own
//! in JT's backend, in the worker mode, on the conversation's reasoning model, and joins JT's
//! delegations as an agent JT serves itself over the Agent Client Protocol, as its other
//! executors do: a delegation's progress, permission requests (the task's confirmations and
//! hand-offs, which reach the user through slow thinking), steering and stopping all take the
//! paths the executors' take.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use codex_agent_tools::TaskId;
use codex_agent_tools::lane::DesktopLane;
use codex_agent_tools::lane::LaneHold;
use codex_agent_tools::lane::LaneStatus;
use codex_agent_tools::lane::LaneTask;
use codex_executor::Action;
use codex_executor::ActionOutcome;
use codex_executor::ExecutorManager;
use codex_executor::InProcessAgent;
use codex_history::entry::EntryBody;
use codex_protocol::ThreadId;
use codex_protocol::items::McpToolCallItem;
use codex_protocol::items::McpToolCallStatus;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::SessionSource;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputEvent;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::agent::AgentControl;
use crate::codex_thread::CodexThread;
use crate::config::Config;
use crate::thread_manager::StartThreadOptions;
use crate::tools::app_scope;
use crate::tools::authority;
use crate::tools::handlers::request_confirmation;
use crate::tools::handlers::request_confirmation::DraftReview;
use crate::tools::handlers::worker_result::WorkerResult;
use crate::tools::handlers::worker_result::WorkerState;
use crate::tools::thinking_modes::BROWSER_SERVER;
use crate::tools::thinking_modes::CUA_DRIVER_SERVER;
use crate::tools::thinking_modes::WorkerProfile;
use crate::tools::worker_gate;
use crate::tools::worker_gate::Effect;
use crate::tools::worker_gate::UNVERIFIED_COMPLETION;

#[path = "workers_steering.rs"]
mod steering;
use steering::Steer;
use steering::Steering;

/// The work time slow thinking gives a background agent's task; time waiting for the user is
/// not counted.
pub(crate) const SLOW_THINKING_WORK_TIME: Duration = Duration::from_secs(10 * 60);
/// The steps slow thinking gives a background agent's task.
pub(crate) const SLOW_THINKING_STEPS: u16 = 30;
/// The steps a coding agent's call gives a background agent's task: higher than slow thinking's.
pub(crate) const CODING_AGENT_STEPS: u16 = 100;
/// The work time a coding agent's call gives a background agent's task; time waiting for the
/// user is not counted.
pub(crate) const CODING_AGENT_WORK_TIME: Duration = Duration::from_secs(30 * 60);
/// The extension JT's side pauses and resumes a task with.
const PAUSE_METHOD: &str = "_session/pause";
/// How much of a task's objective names it to the tasks queued behind it.
const LANE_OBJECTIVE_CHARS: usize = 160;
/// What a task waiting on a hand-off when the user paused it goes on with once they resume it.
/// What a task that was corrected as it finished reads before the correction.
const LATE_CORRECTION: &str = "The user corrected the task as it finished. Take the correction \
     into account, looking at the target again, before you report the result.";
/// The steering outcome when no run of the task takes a correction: the executor's next
/// prompt has to.
const NOT_RUNNING: &str = "notRunning";
const RESUMED_HAND_OFF: &str = "The user paused the task and has resumed it. Look at the target \
     again before acting.";
/// What a task's result adds when a correction came as it finished and the further turn that was
/// to read it reported nothing: the result stands, without the correction.
const LATE_CORRECTION_UNREPORTED: &str = "A correction came as the task finished; the task ended \
     without reporting on it, so it may not have been applied.";
/// What a task's result adds of corrections that waited for a turn when its run ended.
const UNREAD_CORRECTIONS: &str =
    "The task ended before it read these corrections, so they were not applied:";
/// How much of each unread correction the task's result quotes.
const QUOTED_CORRECTION_CHARS: usize = 160;

/// What a task's caller gives it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    pub(crate) steps: u16,
    pub(crate) work_time: Duration,
}

/// Who asked for a background agent's task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// Slow thinking, or a scheduled run in its place.
    SlowThinking,
    /// A coding agent JT delegated to, through JT's own MCP server: its executor and delegation.
    CodingAgent {
        executor: String,
        delegation: String,
        steps: u16,
        work_time: Duration,
    },
}

impl Caller {
    /// The caller as the user knows it.
    fn name(&self) -> String {
        match self {
            Self::SlowThinking => "slow thinking".to_string(),
            Self::CodingAgent { executor, .. } => codex_executor::executor(executor).map_or_else(
                || executor.clone(),
                |definition| definition.name.to_string(),
            ),
        }
    }

    /// What the caller gives the task: slow thinking's budget, or the coding agent's grant's.
    pub(crate) fn budget(&self) -> Budget {
        match self {
            Self::SlowThinking => Budget {
                steps: SLOW_THINKING_STEPS,
                work_time: SLOW_THINKING_WORK_TIME,
            },
            Self::CodingAgent {
                steps, work_time, ..
            } => Budget {
                steps: *steps,
                work_time: *work_time,
            },
        }
    }
}

/// A background agent JT serves itself for one delegation.
pub(crate) struct WorkerAgent {
    profile: WorkerProfile,
    agent_control: AgentControl,
    /// The conversation whose task this is.
    parent: ThreadId,
    /// The conversation's settings, made the task's own.
    config: Config,
    budget: Budget,
}

impl WorkerAgent {
    pub(crate) fn new(
        profile: WorkerProfile,
        agent_control: AgentControl,
        parent: ThreadId,
        conversation: &Config,
        budget: Budget,
    ) -> Self {
        let mut config = conversation.clone();
        config.base_instructions = Some(codex_prompts::worker::instructions(profile.agent()));
        config.worker_max_steps = Some(budget.steps);
        // The task's thread is JT's own work, not a conversation the user keeps.
        config.ephemeral = true;
        Self {
            profile,
            agent_control,
            parent,
            config,
            budget,
        }
    }
}

impl InProcessAgent for WorkerAgent {
    fn serve(
        &self,
        from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let server = Server {
            profile: self.profile,
            agent_control: self.agent_control.clone(),
            parent: self.parent,
            config: self.config.clone(),
            budget: self.budget,
            client: Client {
                to_client,
                next_id: Arc::new(AtomicU64::new(1)),
                pending: Arc::default(),
            },
        };
        Box::pin(server.run(from_client))
    }
}

/// Messages to JT's side of the connection, and JT's answers to the agent's requests.
#[derive(Clone)]
struct Client {
    to_client: mpsc::UnboundedSender<String>,
    next_id: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
}

impl Client {
    fn send(&self, message: Value) {
        if self.to_client.send(message.to_string()).is_err() {
            // JT dropped the delegation; the task ends with the connection.
        }
    }

    fn respond(&self, id: Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn respond_error(&self, id: Value, message: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": message },
        }));
    }

    /// Sends one whole message of the task's under its own message id, so it is never joined to
    /// the one before.
    fn notify_message(&self, session_id: &str, text: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": uuid::Uuid::new_v4().to_string(),
                    "content": { "type": "text", "text": text },
                },
            },
        }));
    }

    /// Reports one of the task's actions as a tool call under its call id, with how it came out;
    /// an outcome that is unknown is not reported as either.
    fn report_action(&self, session_id: &str, call_id: &str, title: &str, outcome: ActionOutcome) {
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": call_id,
            "title": title,
            "kind": worker_gate::ACTION_KIND,
        });
        match outcome {
            ActionOutcome::Succeeded => update["status"] = json!("completed"),
            ActionOutcome::Failed => update["status"] = json!("failed"),
            ActionOutcome::Running | ActionOutcome::Unknown => {}
        }
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update },
        }));
    }

    /// Reports the screen a call of the task's produced, the newest image of its result: after the
    /// user hands control back, it tells JT the agent has looked again.
    fn report_screen(&self, session_id: &str, call_id: &str, image: &Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": call_id,
                    "content": [{ "type": "content", "content": image }],
                },
            },
        }));
    }

    /// Asks JT's side, which puts the question to the user as the delegation's pending
    /// interaction, with the draft `review` puts to them whole, if any; the option chosen, or
    /// `None` when cancelled.
    async fn ask(
        &self,
        session_id: &str,
        call_id: &str,
        title: &str,
        options: Value,
        review: Option<&DraftReview>,
    ) -> Option<String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, reply);
        let mut tool_call = json!({ "toolCallId": call_id, "title": title, "kind": "other" });
        // The request whole, in ACP's own fields: its input, and the draft as text.
        if let Some(review) = review {
            tool_call["rawInput"] = review.raw_input.clone();
            tool_call["content"] = json!([{
                "type": "content",
                "content": { "type": "text", "text": review.content },
            }]);
        }
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": tool_call,
                "options": options,
            },
        }));
        let outcome = answer.await.ok()?;
        (outcome["outcome"]["outcome"] == "selected")
            .then(|| outcome["outcome"]["optionId"].as_str().map(str::to_string))
            .flatten()
    }

    fn resolve(&self, id: u64, result: Value) {
        if let Some(reply) = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id)
            && reply.send(result).is_err()
        {
            // The task stopped waiting for this answer.
        }
    }
}

struct Server {
    profile: WorkerProfile,
    agent_control: AgentControl,
    parent: ThreadId,
    config: Config,
    budget: Budget,
    client: Client,
}

impl Server {
    async fn run(self, mut from_client: mpsc::UnboundedReceiver<String>) {
        // JT dropping the delegation, which also aborts this future, ends the task's thread.
        let mut task = EndsWithTheConnection(None);
        while let Some(line) = from_client.recv().await {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let method = message["method"].as_str().map(str::to_string);
            let id = message.get("id").cloned().filter(|id| !id.is_null());
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match (method.as_deref(), id) {
                (Some("initialize"), Some(id)) => self.client.respond(
                    id,
                    json!({
                        "protocolVersion": codex_executor::protocol::PROTOCOL_VERSION,
                        "agentCapabilities": { "loadSession": false },
                        "authMethods": [],
                        "agentInfo": { "name": self.profile.executor_id() },
                        // A task pauses itself between steps, keeping its turn.
                        "_meta": {
                            "steering": { "supported": true },
                            "pause": { "supported": true },
                        },
                    }),
                ),
                (Some("session/new"), Some(id)) => match self.start_task(&params).await {
                    Ok(started) => {
                        let session_id = started.session_id.clone();
                        task.0 = Some(Arc::new(started));
                        self.client.respond(id, json!({ "sessionId": session_id }));
                    }
                    Err(error) => self.client.send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": error },
                    })),
                },
                (Some("session/prompt"), Some(id)) => match task.0.clone() {
                    Some(task) => {
                        let client = self.client.clone();
                        let text = prompt_text(&params);
                        // A stop that comes after this prompt, even while the run starts, is
                        // the run's.
                        let stopped = task.stopped.subscribe();
                        tokio::spawn(async move {
                            let stop_reason = task.run(&client, text, stopped).await;
                            client.respond(id, json!({ "stopReason": stop_reason }));
                        });
                    }
                    None => self.client.respond_error(id, "no session"),
                },
                (Some("_session/steering"), Some(id)) => match &task.0 {
                    Some(task) => {
                        let outcome = task.steer(prompt_text(&params)).await;
                        self.client.respond(id, json!({ "outcome": outcome }));
                    }
                    None => self.client.respond_error(id, "no session"),
                },
                (Some(PAUSE_METHOD), Some(id)) => match (&task.0, params["action"].as_str()) {
                    (Some(task), Some("pause")) => {
                        task.pause().await;
                        self.client.respond(id, json!({}));
                    }
                    (Some(task), Some("resume")) => {
                        task.resume().await;
                        self.client.respond(id, json!({}));
                    }
                    (Some(_), _) => self.client.respond_error(id, "unknown pause action"),
                    (None, _) => self.client.respond_error(id, "no session"),
                },
                (Some("session/cancel"), None) => {
                    if let Some(task) = &task.0 {
                        task.cancel().await;
                    }
                }
                (None, Some(id)) => {
                    if let Some(id) = id.as_u64() {
                        self.client
                            .resolve(id, message.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                (Some(method), Some(id)) => self.client.respond_error(id, method),
                _ => {}
            }
        }
    }

    /// Starts the task `session/new`'s `params` open, counting its model calls under the
    /// delegation JT names in its `_meta`.
    async fn start_task(&self, params: &Value) -> Result<Task, String> {
        let mut config = self.config.clone();
        config.worker_delegation_id = params["_meta"]
            [codex_executor::AcpClient::DELEGATION_ID_META]
            .as_str()
            .map(str::to_string);
        let starter = ThreadStarter {
            agent_control: self.agent_control.clone(),
            config,
            parent: self.parent,
            profile: self.profile,
        };
        let started = starter.start().await?;
        Ok(Task {
            session_id: started.thread_id.to_string(),
            thread: Mutex::new(started.thread),
            starter,
            thread_ended: AtomicBool::new(false),
            objective: Mutex::new(None),
            // Only a task that drives the desktop takes its turn on it.
            lane: (self.profile == WorkerProfile::ComputerUse).then(DesktopLane::process),
            caller: self
                .config
                .worker_caller
                .clone()
                .unwrap_or(Caller::SlowThinking),
            lane_task: Mutex::new(None),
            users_chrome: self.config.worker_users_chrome,
            scope_app: Mutex::new(None),
            hold: Mutex::new(None),
            stopped: watch::channel(()).0,
            steering: tokio::sync::Mutex::new(Steering::default()),
            executors: crate::executors::manager(
                &self.config.codex_home,
                self.config.executor_adapters_dir.as_deref(),
            ),
            profile: self.profile,
            budget: self.budget,
            work_left: Mutex::new(self.budget.work_time),
            paused: watch::channel(false).0,
            pausing: tokio::sync::Mutex::new(()),
            tokens: AtomicU64::new(0),
            hand_off: Mutex::new(None),
            jt_app_driver: self.profile == WorkerProfile::ComputerUse
                && worker_gate::drives_through_jt_app(&self.config),
        })
    }
}

/// Ends the task's thread, with its MCP servers' processes, when JT drops the connection, also
/// by aborting the server's future.
struct EndsWithTheConnection(Option<Arc<Task>>);

impl Drop for EndsWithTheConnection {
    fn drop(&mut self) {
        let Some(task) = self.0.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            task.cancel().await;
            task.end_thread().await;
        });
    }
}

/// Starts a task's thread: one per run of the task.
struct ThreadStarter {
    agent_control: AgentControl,
    config: Config,
    parent: ThreadId,
    profile: WorkerProfile,
}

impl ThreadStarter {
    async fn start(&self) -> Result<crate::NewThread, String> {
        let source = match self.profile {
            WorkerProfile::ComputerUse => InternalSessionSource::ComputerUse,
            WorkerProfile::BrowserUse => InternalSessionSource::BrowserUse,
            WorkerProfile::Briefing => InternalSessionSource::Briefing,
            WorkerProfile::PdfForm => InternalSessionSource::PdfForm,
        };
        self.agent_control
            .start_internal_thread(
                StartThreadOptions {
                    session_source: Some(SessionSource::Internal(source)),
                    ..StartThreadOptions::new(self.config.clone())
                },
                self.parent,
            )
            .await
            .map_err(|error| error.to_string())
    }
}

/// Why a briefing could not be made when JT's reasoning provider has no web search.
const NO_WEB_SEARCH: &str = "The briefing could not be made: JT has no web search on its \
     reasoning provider. Choose a search provider in JT's settings.";

/// The web search JT offers on a config, unless search is turned off: the search provider's, and
/// Qwen Cloud's own. JT's web search extension offers its tools by it, and a briefing needs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSearchOffer {
    /// The search provider's: OpenAI's, or one with standalone search.
    pub provider: bool,
    /// Qwen Cloud's own, when reasoning is on Qwen Cloud and no search provider is set.
    pub qwen: bool,
}

impl WebSearchOffer {
    pub fn of(config: &Config) -> Self {
        let on =
            config.web_search_mode.value() != codex_protocol::config_types::WebSearchMode::Disabled;
        let provider = config.web_search_provider().info;
        Self {
            provider: on && (provider.is_openai() || provider.supports_standalone_web_search),
            qwen: on
                && crate::tools::thinking_modes::ProviderSearch::of(
                    &config.model_provider_id,
                    config.service_providers.web_search.as_deref(),
                ) == Some(crate::tools::thinking_modes::ProviderSearch::Qwen),
        }
    }

    /// Whether a task has any web search.
    pub fn any(self) -> bool {
        self.provider || self.qwen
    }
}

/// The text of a prompt's content blocks.
fn prompt_text(params: &Value) -> String {
    params["prompt"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => block["text"].as_str().map(str::to_string),
            Some("resource_link") => block["uri"].as_str().map(|uri| format!("Attached: {uri}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The driver's record of `app`, the one app a `computer_use` task of `caller`'s names, in the
/// driver's app list `records` (none when the driver cannot list its apps). Refused when the app
/// is JT itself, `jt`: by name or bundle id, or as the driver lists JT.
fn app_record<'a>(
    records: Option<&'a [Value]>,
    app: &str,
    jt: &app_scope::JtApp,
    caller: &Caller,
) -> Result<Option<&'a Value>, String> {
    let record =
        records.and_then(|records| records.iter().find(|record| app_scope::is_app(record, app)));
    if jt.is_named(app) || record.is_some_and(|record| jt.is_record(record)) {
        return Err(match caller {
            Caller::SlowThinking => {
                format!(
                    "{app} is JT itself, and computer_use never acts on JT, so nothing was done."
                )
            }
            Caller::CodingAgent { .. } => format!(
                "{app} is JT itself, and computer_use never acts on JT, so {} cannot be allowed to \
                 operate it. Nothing was done.",
                caller.name()
            ),
        });
    }
    Ok(record)
}

/// How a task names itself to the tasks queued behind it: its delegation, its caller and the
/// objective of its prompt `text`, without the application or browser line JT starts its input
/// with.
fn lane_task(delegation: String, caller: &Caller, text: &str) -> LaneTask {
    let objective = match text.split_once("\n\n") {
        Some((first, rest))
            if first.starts_with("Application: ") || first.starts_with("Browser: ") =>
        {
            rest
        }
        _ => text,
    };
    let mut objective: String = objective
        .trim()
        .chars()
        .take(LANE_OBJECTIVE_CHARS)
        .collect();
    if objective.chars().count() == LANE_OBJECTIVE_CHARS {
        objective.push('…');
    }
    LaneTask {
        task: TaskId(delegation),
        caller: caller.name(),
        objective,
    }
}

/// What a task waiting for the desktop reports.
fn queued_line(position: usize, holder: Option<&LaneTask>) -> String {
    match holder {
        Some(holder) => {
            format!("Queued for the desktop at position {position}, behind {holder}.\n")
        }
        None => format!("Queued for the desktop at position {position}.\n"),
    }
}

/// One task: its thread and what it has used.
struct Task {
    /// The task's session as the executor knows it: its first thread's id, kept across runs.
    session_id: String,
    /// The thread of the task's current run. A run's end shuts it down, with the processes of its
    /// MCP servers; the next run, if any, starts another.
    thread: Mutex<Arc<CodexThread>>,
    starter: ThreadStarter,
    /// The current thread has been shut down.
    thread_ended: AtomicBool,
    /// The task's first prompt, which a later run's thread starts from.
    objective: Mutex<Option<String>>,
    /// The process's desktop lane, for a task that drives the desktop.
    lane: Option<DesktopLane>,
    caller: Caller,
    /// How the task names itself in the lane, once it has asked for it.
    lane_task: Mutex<Option<LaneTask>>,
    /// A `browser_use` task works in the user's own Chrome.
    users_chrome: bool,
    /// The one app a coding agent's `computer_use` task operates, from its first prompt.
    scope_app: Mutex<Option<String>>,
    /// The desktop, while the task holds it; dropping it gives it to the next task.
    hold: Mutex<Option<LaneHold>>,
    /// Each change stops the current run, including its wait for the desktop and the start of
    /// its thread. Each run subscribes as its prompt arrives, so it does not inherit an earlier
    /// run's cancellation.
    stopped: watch::Sender<()>,
    /// Where corrections go: to the next turn, including while queued for the desktop, to the
    /// turn under way, or nowhere once the run ends. The lock serializes steering with starting
    /// and ending a turn and the run.
    steering: tokio::sync::Mutex<Steering>,
    /// The delegations, whose journal keeps the task's actions.
    executors: ExecutorManager,
    profile: WorkerProfile,
    budget: Budget,
    /// Work time left; waiting for the user, or paused by them, does not count.
    work_left: Mutex<Duration>,
    /// The user paused the task; stopping it ends the pause.
    paused: watch::Sender<bool>,
    /// Serializes pausing and resuming with a later run's change of thread, so the new thread
    /// is paused exactly when the task is.
    pausing: tokio::sync::Mutex<()>,
    tokens: AtomicU64,
    /// A hand-off waiting for the user: a correction resumes the task with its words, a stop
    /// ends it.
    hand_off: Mutex<Option<oneshot::Sender<Option<String>>>>,
    /// The task drives the desktop through the driver JT.app runs, not one its conversation's
    /// settings name.
    jt_app_driver: bool,
}

/// How a turn of the task ended.
enum TurnEnd {
    Completed,
    Cancelled,
    TimedOut,
}

/// What a task did, as the user reads it after its result.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub(crate) succeeded: usize,
    pub(crate) failed: usize,
    pub(crate) unknown: usize,
}

impl Receipt {
    /// The receipt of the actions in the task's journal; one still under way when the task ends
    /// may or may not have happened.
    pub(crate) fn of(actions: &[Action]) -> Self {
        let mut receipt = Self::default();
        for action in actions {
            match action.outcome {
                ActionOutcome::Succeeded => receipt.succeeded += 1,
                ActionOutcome::Failed => receipt.failed += 1,
                ActionOutcome::Running | ActionOutcome::Unknown => receipt.unknown += 1,
            }
        }
        receipt
    }
}

/// What the task's turns have settled, apart from the model's compactable context: its result
/// and whether it has looked at its target since its last action. Its actions are in the task's
/// journal.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct TaskOutcome {
    pub(crate) result: Option<WorkerResult>,
    pending_result: Option<(String, WorkerResult)>,
    /// Calls that show the target's state once they succeed.
    observations: HashSet<String>,
    /// Calls that may change the target, until their results come.
    actions: HashSet<String>,
    /// The task has seen its target's state since its last action.
    observed: bool,
    /// The task resumed after a pause and has not looked at its target since: it may not act.
    look_first: bool,
    /// The task's last action may have taken effect and the task has not looked since.
    unseen_action: bool,
    /// The task was already asked to look before it reports this failure.
    asked_to_look: bool,
    /// A form task's calls that save a filled copy, until their results come.
    fills: HashSet<String>,
    /// The filled copies a form task saved, by path, which its result names for the user to
    /// review.
    pub(crate) copies: Vec<String>,
}

impl TaskOutcome {
    /// A batch can succeed while its observation fails, or observe successfully after a failed
    /// action. Use the driver's actual read results, before model-output truncation.
    pub(crate) fn record_batch_result(&mut self, result: &codex_protocol::mcp::CallToolResult) {
        self.observed = result.structured_content.as_ref().is_some_and(|content| {
            content["observation"]["ok"] == true
                || content["reads"].as_array().is_some_and(|reads| {
                    reads
                        .iter()
                        .any(|read| read["tool"] == "zoom" && read["ok"] == true)
                })
        });
        self.look_first &= !self.observed;
        if self.observed {
            self.seen();
        }
    }

    fn seen(&mut self) {
        self.unseen_action = false;
        self.asked_to_look = false;
    }

    /// Whether the task must look at its target before it may report a failure: its last action
    /// may have taken effect unseen. It is asked once for that action.
    pub(crate) fn ask_to_look_before_failing(&mut self) -> bool {
        self.unseen_action && !std::mem::replace(&mut self.asked_to_look, true)
    }

    /// The task resumes after a pause: what it saw before may be out of date, so it looks again
    /// before it acts.
    pub(crate) fn look_again(&mut self) {
        self.look_first = true;
    }

    /// Whether the task must look at its target before its next action.
    pub(crate) fn must_look(&self) -> bool {
        self.look_first
    }

    pub(crate) fn record(
        &mut self,
        entries: &[codex_history::entry::NewEntry],
        profile: WorkerProfile,
    ) {
        for entry in entries {
            match &entry.body {
                EntryBody::ToolCall(call) => {
                    self.result = None;
                    self.pending_result = None;
                    let Some(id) = &call.call_id else { continue };
                    if profile == WorkerProfile::PdfForm
                        && call.name == crate::tools::handlers::FILL_PDF_FORM_TOOL_NAME
                    {
                        self.fills.insert(id.clone());
                    }
                    if call.name == profile.result_tool() {
                        if let Ok(result) = WorkerResult::parse_for(&call.arguments, profile) {
                            self.pending_result = Some((id.clone(), result));
                        }
                    } else if call.name != request_confirmation::TOOL_NAME {
                        // A form task's look at its target is reading the filled copy back.
                        let effect = if profile == WorkerProfile::PdfForm
                            && call.name == crate::tools::handlers::INSPECT_PDF_FORM_TOOL_NAME
                        {
                            Effect::Observes
                        } else {
                            worker_gate::effect(
                                call.namespace.as_deref(),
                                &call.name,
                                &call.arguments,
                            )
                        };
                        if effect == Effect::Observes {
                            self.observations.insert(id.clone());
                        }
                        if effect == Effect::Acts {
                            self.observed = false;
                            self.actions.insert(id.clone());
                        }
                    }
                }
                EntryBody::ToolResult(output) => {
                    let Some(id) = &output.call_id else { continue };
                    // A batch that ended with a look has already been seen.
                    if self.actions.remove(id)
                        && !self.observed
                        && worker_gate::may_have_acted(output)
                    {
                        self.unseen_action = true;
                        self.asked_to_look = false;
                    }
                    if self.fills.remove(id)
                        && output.success != Some(false)
                        && let codex_protocol::tool_call::ToolOutput::Text(text) = &output.output
                        && let Some(path) = serde_json::from_str::<Value>(text)
                            .ok()
                            .and_then(|saved| saved["path"].as_str().map(str::to_string))
                        && !self.copies.contains(&path)
                    {
                        self.copies.push(path);
                    }
                    if self
                        .pending_result
                        .as_ref()
                        .is_some_and(|(pending, _)| pending == id)
                    {
                        let result = self.pending_result.take().map(|(_, result)| result);
                        if output.success != Some(false) {
                            // `completed` stands only on a look at the target after the last
                            // action.
                            self.result = result.map(|result| match result.state {
                                WorkerState::Completed if !self.observed && profile.acts() => {
                                    WorkerResult {
                                        state: WorkerState::Failed,
                                        message: format!(
                                            "{UNVERIFIED_COMPLETION} The agent reported: {}",
                                            result.message
                                        ),
                                    }
                                }
                                _ => result,
                            });
                        } else if self.asked_to_look {
                            // Should the task end here, with no step left for the look, its
                            // report stands.
                            self.result = result;
                        }
                    } else if output.success != Some(false) && self.observations.contains(id) {
                        self.observed = true;
                        self.look_first = false;
                        self.seen();
                    }
                }
                _ => {}
            }
        }
    }
}

impl Task {
    /// Runs a prompt until the task ends, the user stops it or its time is up; returns the
    /// prompt's stop reason after sending the result and its receipt. The desktop goes to the
    /// next task when it ends. `stopped` was subscribed as the prompt arrived: a stop since then,
    /// also while a later run starts its thread, stops the run before it acts.
    async fn run(
        &self,
        client: &Client,
        text: String,
        stopped: watch::Receiver<()>,
    ) -> &'static str {
        self.steering.lock().await.reopen();
        let stop_reason = match self.objective_and(text).await {
            Err(error) => {
                self.finish(
                    client,
                    WorkerState::Failed,
                    &format!("JT could not start the task again: {error}"),
                )
                .await;
                "end_turn"
            }
            Ok(_) if stopped.has_changed().unwrap_or(true) => "cancelled",
            Ok(text) => self.run_prompt(client, text, stopped).await,
        };
        // No turn of this run reads a correction any more, and its thread ends.
        self.steering.lock().await.close_now();
        self.end_thread().await;
        stop_reason
    }

    /// The prompt `text` as this run reads it: the first run's as it is; a later run's, on a
    /// fresh thread, after the task's first prompt. The fresh thread goes on with the steps the
    /// task has taken, the user's approval for the task and their pause.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "a pause or resume must not fall between reading the task's state and the swap"
    )]
    async fn objective_and(&self, text: String) -> Result<String, String> {
        let objective = self
            .objective
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| text.clone())
            .clone();
        if !self.thread_ended.load(Ordering::SeqCst) {
            return Ok(text);
        }
        let started = self.starter.start().await?;
        {
            let _pausing = self.pausing.lock().await;
            let mut earlier = self.thread().session.worker_task().await;
            // The task's own pause: a stop ended it on the task, not on the stopped thread.
            earlier.paused = *self.paused.borrow();
            started.thread.session.continue_worker_task(&earlier).await;
            *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = started.thread;
        }
        self.thread_ended.store(false, Ordering::SeqCst);
        Ok(format!("{objective}\n\n{text}"))
    }

    /// The thread of the current run.
    fn thread(&self) -> Arc<CodexThread> {
        Arc::clone(&self.thread.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The current thread's id, which JT's checks on its calls go by.
    fn thread_key(&self) -> String {
        self.thread().session.thread_id().to_string()
    }

    /// Shuts the current thread down and lets the thread manager forget it, once.
    async fn end_thread(&self) {
        if self.thread_ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let thread = self.thread();
        self.starter
            .agent_control
            .end_internal_thread(thread.session.thread_id(), &thread)
            .await;
    }

    async fn run_prompt(
        &self,
        client: &Client,
        text: String,
        stopped: watch::Receiver<()>,
    ) -> &'static str {
        self.thread()
            .session
            .set_worker_executor_session(self.session_id.clone())
            .await;
        if self.lane.is_some() {
            let delegation = self
                .executors
                .list()
                .ok()
                .and_then(|records| {
                    records
                        .into_iter()
                        .find(|record| record.session_id.as_deref() == Some(&self.session_id))
                })
                .map_or_else(|| self.session_id.clone(), |record| record.id);
            let mut named = self
                .lane_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            named.get_or_insert_with(|| lane_task(delegation, &self.caller, &text));
        }
        let stop_reason = self.run_turns(client, text, &stopped).await;
        self.release_lane();
        app_scope::leave(&self.thread_key());
        stop_reason
    }

    /// A briefing needs web search. A coding agent's task first asks the user, before it waits
    /// for the desktop: to let the coding agent's tasks operate its app, once for that coding
    /// agent, with a warning for apps that reach beyond themselves; or to use the user's own
    /// signed-in Chrome. Its app then scopes its driver calls. Returns why it may not go on. It
    /// runs once the task can go ahead (JT.app open, the Mac unlocked, the driver's grants in
    /// place), so a task that cannot reaches no driver.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the caller/app approval must stay serialized while the user answers"
    )]
    async fn scope(
        &self,
        client: &Client,
        text: &str,
        stopped: &watch::Receiver<()>,
    ) -> Option<String> {
        if self.profile == WorkerProfile::Briefing
            && !WebSearchOffer::of(&self.starter.config).any()
        {
            return Some(NO_WEB_SEARCH.to_string());
        }
        let Caller::CodingAgent { delegation, .. } = &self.caller else {
            // Slow thinking's task acts on no other app than the one its instruction names, as
            // the driver lists it; when the driver cannot list its apps, as the instruction names
            // it.
            if self.profile == WorkerProfile::ComputerUse
                && let Some(app) = text
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("Application: "))
                    .map(str::trim)
                    .filter(|app| !app.is_empty())
            {
                let apps = worker_gate::driver_apps(&self.thread().session).await;
                let records = apps
                    .as_ref()
                    .and_then(|apps| apps["apps"].as_array())
                    .map(Vec::as_slice);
                let record =
                    match app_record(records, app, &app_scope::JtApp::current(), &self.caller) {
                        Ok(record) => record,
                        Err(refused) => return Some(refused),
                    };
                let listed = match records {
                    Some(_) => record
                        .and_then(|record| {
                            record["name"]
                                .as_str()
                                .or_else(|| record["bundle_id"].as_str())
                        })
                        .map(str::to_string),
                    None => Some(app.to_string()),
                };
                let Some(listed) = listed else {
                    return Some(format!(
                        "JT could not identify {app}, so nothing was done. Check the app's name or bundle id and retry."
                    ));
                };
                app_scope::enter_own(&self.thread_key(), &listed);
            }
            return None;
        };
        let caller = self.caller.name();
        let objective = lane_task(String::new(), &self.caller, text).objective;
        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Don't allow", "kind": "reject_once" },
        ]);
        match self.profile {
            WorkerProfile::ComputerUse => {
                let app = {
                    let mut scope_app = self
                        .scope_app
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if scope_app.is_none() {
                        *scope_app = text
                            .lines()
                            .next()
                            .and_then(|line| line.strip_prefix("Application: "))
                            .map(|app| app.trim().to_string())
                            .filter(|app| !app.is_empty());
                    }
                    scope_app.clone()
                };
                let Some(app) = app else {
                    return Some(
                        "The task names no app, so it may act on nothing for a coding agent."
                            .to_string(),
                    );
                };
                // Resolve names and paths to the same installed app before approval. This
                // also classifies renamed terminals and browsers by their bundle id.
                let apps = worker_gate::driver_apps(&self.thread().session).await;
                let records = apps
                    .as_ref()
                    .and_then(|apps| apps["apps"].as_array())
                    .map(Vec::as_slice);
                let record =
                    match app_record(records, &app, &app_scope::JtApp::current(), &self.caller) {
                        Ok(record) => record,
                        Err(refused) => return Some(refused),
                    };
                let identity = record.and_then(|record| {
                    record["bundle_id"]
                        .as_str()
                        .or_else(|| record["name"].as_str())
                });
                let Some(identity) = identity else {
                    return Some(format!(
                        "JT could not identify {app}, so nothing was done. Check the app's name or bundle id and retry."
                    ));
                };
                if app_scope::is_browser(identity) {
                    return Some(crate::agent_tools_host::BROWSER_APP.to_string());
                }
                app_scope::enter(&self.thread_key(), identity);
                let approval = app_scope::approval_lock(delegation, identity);
                let mut cancelled = stopped.clone();
                let _approval = tokio::select! {
                    biased;
                    _ = cancelled.changed() => return None,
                    guard = approval.lock() => guard,
                };
                if app_scope::approved(delegation, identity) {
                    return None;
                }
                let question = app_scope::approval_question(&caller, &app, identity, &objective);
                let answer = self
                    .ask_scope(client, "app_scope", &question, options, stopped)
                    .await;
                if answer.as_deref() == Some("allow") {
                    app_scope::approve(delegation, identity);
                    None
                } else {
                    Some(format!(
                        "The user did not allow {caller} to operate {app}, so nothing was done."
                    ))
                }
            }
            WorkerProfile::BrowserUse if self.users_chrome => {
                let question = app_scope::users_chrome_question(&caller, &objective);
                let answer = self
                    .ask_scope(client, "users_chrome", &question, options, stopped)
                    .await;
                (answer.as_deref() != Some("allow")).then(|| {
                    format!(
                        "The user did not allow {caller} to use their own Chrome, so nothing was \
                         done."
                    )
                })
            }
            WorkerProfile::BrowserUse | WorkerProfile::Briefing | WorkerProfile::PdfForm => None,
        }
    }

    /// Pausing or correcting dismisses pending questions without answering them. Use the
    /// task's existing hand-off channel to wait for resume, correction or stop before re-asking.
    async fn ask_scope(
        &self,
        client: &Client,
        call_id: &str,
        question: &str,
        options: Value,
        stopped: &watch::Receiver<()>,
    ) -> Option<String> {
        let mut paused = self.paused.subscribe();
        let mut cancelled = stopped.clone();
        loop {
            while *paused.borrow_and_update() {
                tokio::select! {
                    _ = cancelled.changed() => return None,
                    _ = paused.changed() => {},
                }
            }
            if stopped.has_changed().unwrap_or(true) {
                return None;
            }
            let (correction, corrected) = oneshot::channel();
            *self.hand_off.lock().unwrap_or_else(PoisonError::into_inner) = Some(correction);
            let answer = tokio::select! {
                biased;
                _ = cancelled.changed() => return None,
                answer = client.ask(
                    &self.session_id,
                    call_id,
                    question,
                    options.clone(),
                    /*review*/ None,
                ) => answer,
            };
            if answer.is_some() {
                self.hand_off
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                return answer;
            }
            let correction = tokio::select! {
                biased;
                _ = cancelled.changed() => return None,
                correction = corrected => correction.ok().flatten(),
            }?;
            if correction != RESUMED_HAND_OFF {
                self.steering.lock().await.queue(UserInput::Text {
                    text: correction,
                    text_elements: Vec::new(),
                });
            }
        }
    }

    /// Takes the desktop before the task acts, waiting its turn behind other tasks and reporting
    /// where it stands while it waits; waiting is not work. Returns whether the task holds it,
    /// or has no need: `false` when the task was stopped while it waited.
    async fn take_lane(&self, client: &Client, stopped: &watch::Receiver<()>) -> bool {
        if stopped.has_changed().unwrap_or(true) {
            return false;
        }
        let Some(lane) = &self.lane else {
            return true;
        };
        if self
            .hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            return true;
        }
        let Some(task) = self
            .lane_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return true;
        };
        let mut ticket = lane.join(task);
        let mut cancelled = stopped.clone();
        let mut status = ticket.status();
        let waited = matches!(status, LaneStatus::Queued { .. });
        while let LaneStatus::Queued { position, holder } = &status {
            client.notify_message(&self.session_id, &queued_line(*position, holder.as_ref()));
            status = tokio::select! {
                biased;
                _ = cancelled.changed() => return false,
                status = ticket.changed() => status,
            };
        }
        let hold = ticket.acquire().await;
        if stopped.has_changed().unwrap_or(true) {
            return false;
        }
        *self.hold.lock().unwrap_or_else(PoisonError::into_inner) = Some(hold);
        if waited {
            client.notify_message(&self.session_id, "The task has the desktop now.\n");
        }
        true
    }

    /// Gives the desktop up, while the task waits for the user or once it has ended.
    fn release_lane(&self) {
        let released = self
            .hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(released);
    }

    async fn run_turns(
        &self,
        client: &Client,
        mut text: String,
        stopped: &watch::Receiver<()>,
    ) -> &'static str {
        let mut input = text.clone();
        // A `computer_use` task takes its first step only with its driver in reach, the Mac
        // unlocked and the grants the driver needs.
        let mut grants_checked = self.profile != WorkerProfile::ComputerUse;
        // A task that cannot go ahead touches nothing: its app is resolved, and a coding agent's
        // approval asked, only once those checks pass, before its first step.
        let mut scoped = false;
        let instruction = text.clone();
        // The result the task reported before a late correction, while it has reported no other.
        let mut earlier: Option<WorkerResult> = None;
        loop {
            // The Mac can lock between turns, so a task under way checks again before each.
            let locked_under_way = if grants_checked {
                self.mac_locked(worker_gate::MAC_LOCKED)
            } else {
                None
            };
            let missing_grants = if grants_checked {
                None
            } else {
                match self
                    .jt_app_closed()
                    .or_else(|| self.mac_locked(worker_gate::MAC_LOCKED_AT_START))
                {
                    Some(message) => Some(message),
                    None => {
                        if self.jt_app_driver {
                            // JT.app may have attached while this task waited. Discover its
                            // driver before checking grants or starting the first step.
                            self.thread().session.request_mcp_runtime_refresh();
                        }
                        self.missing_grants().await
                    }
                }
            };
            let waits_for_grants = missing_grants.is_some();
            let waits_for_unlock = locked_under_way.is_some();
            let (end, result) = match missing_grants.or(locked_under_way) {
                Some(message) => (
                    TurnEnd::Completed,
                    Some(WorkerResult {
                        state: WorkerState::NeedsInput,
                        message,
                    }),
                ),
                None => {
                    grants_checked = true;
                    if !scoped {
                        scoped = true;
                        let refused = self.scope(client, &instruction, stopped).await;
                        if stopped.has_changed().unwrap_or(true) {
                            return "cancelled";
                        }
                        if let Some(refused) = refused {
                            self.finish(client, WorkerState::Failed, &refused).await;
                            return "end_turn";
                        }
                    }
                    if !self.take_lane(client, stopped).await {
                        return "cancelled";
                    }
                    let end = self.turn(client, std::mem::take(&mut input), stopped).await;
                    self.steering.lock().await.turn_ended();
                    (end, self.thread().session.take_worker_result().await)
                }
            };
            match (end, result) {
                (TurnEnd::Cancelled, _) => return "cancelled",
                (TurnEnd::TimedOut, _) => {
                    match earlier.take() {
                        Some(result) => {
                            self.finish(
                                client,
                                result.state,
                                &format!("{}\n\n{LATE_CORRECTION_UNREPORTED}", result.message),
                            )
                            .await;
                        }
                        None => {
                            self.finish(
                                client,
                                WorkerState::Failed,
                                "The task ran out of time before it was done.",
                            )
                            .await;
                        }
                    }
                    return "end_turn";
                }
                (TurnEnd::Completed, Some(result)) if result.state == WorkerState::NeedsInput => {
                    // The task asks something new; what it reported before no longer stands. A
                    // wait for the Mac to unlock asks nothing of the task's own.
                    if !waits_for_unlock {
                        earlier = None;
                    }
                    // The question stays open, and the user's answer resumes the task.
                    let options = json!([
                        { "optionId": "continue", "name": "Continue", "kind": "allow_once" },
                        { "optionId": "stop", "name": "Stop", "kind": "reject_once" },
                    ]);
                    // A correction dismisses the question before it steers the task.
                    let (correction, corrected) = oneshot::channel();
                    *self.hand_off.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(correction);
                    // Waiting for the user spends none of the task's work time, and leaves the
                    // desktop to other tasks; the task queues again before its next step.
                    self.release_lane();
                    let answer = client
                        .ask(
                            &self.session_id,
                            "needs_input",
                            &result.message,
                            options,
                            /*review*/ None,
                        )
                        .await;
                    let correction = match answer.as_deref() {
                        Some(_) => {
                            self.hand_off
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .take();
                            None
                        }
                        None => match corrected.await {
                            Ok(Some(words)) => Some(words),
                            Ok(None) | Err(_) => return "cancelled",
                        },
                    };
                    input = match (answer.as_deref(), correction) {
                        // The task has not started: its first step still takes the task.
                        (_, Some(words)) if waits_for_grants => {
                            text = format!("{text}\n\n{words}");
                            text.clone()
                        }
                        (Some("continue"), None) if waits_for_grants => text.clone(),
                        // The lock kept the task from its next turn: that turn still takes what
                        // it was to read.
                        (_, Some(words)) if waits_for_unlock => format!("{input}\n\n{words}"),
                        (Some("continue"), None) if waits_for_unlock => input,
                        (_, Some(words)) => words,
                        (Some("continue"), None) => "The user has done what was asked and wants \
                                                     the task to go on. Look at the application \
                                                     again before acting."
                            .to_string(),
                        (_, None) => {
                            match earlier.take() {
                                // A result reported before a correction the lock kept the task
                                // from reading still stands.
                                Some(reported) => {
                                    self.finish(
                                        client,
                                        reported.state,
                                        &format!(
                                            "{}\n\n{LATE_CORRECTION_UNREPORTED}",
                                            reported.message
                                        ),
                                    )
                                    .await;
                                }
                                None => {
                                    self.finish(client, WorkerState::NeedsInput, &result.message)
                                        .await;
                                }
                            }
                            return "end_turn";
                        }
                    };
                }
                (TurnEnd::Completed, result) => {
                    // A correction that came as the task finished: it goes on with it first,
                    // keeping its result in case the further turn reports nothing.
                    if self.goes_on().await {
                        earlier = result.or(earlier);
                        input = LATE_CORRECTION.to_string();
                        continue;
                    }
                    let unreported = earlier.take().map(|result| WorkerResult {
                        state: result.state,
                        message: format!("{}\n\n{LATE_CORRECTION_UNREPORTED}", result.message),
                    });
                    match result.or(unreported) {
                        Some(result) => self.finish(client, result.state, &result.message).await,
                        None => {
                            self.finish(
                                client,
                                WorkerState::Failed,
                                "The task ended without a result.",
                            )
                            .await;
                        }
                    }
                    return "end_turn";
                }
            }
        }
    }

    /// Whether corrections arrived as the run meant to end, after its last turn's last step or
    /// since: the task goes on with them in a further turn. Otherwise the run closes, and a
    /// later correction finds no run to read it.
    async fn goes_on(&self) -> bool {
        let late = self.thread().session.take_worker_late_input().await;
        let mut steering = self.steering.lock().await;
        for input in late {
            steering.queue(input);
        }
        !steering.close()
    }

    /// One turn of the task's thread, answering its confirmations through JT's side.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "draining queued corrections and starting their turn must be atomic with steering"
    )]
    async fn turn(&self, client: &Client, input: String, stopped: &watch::Receiver<()>) -> TurnEnd {
        let started = {
            let mut steering = self.steering.lock().await;
            if stopped.has_changed().unwrap_or(true) {
                return TurnEnd::Cancelled;
            }
            let mut input = vec![UserInput::Text {
                text: input,
                text_elements: Vec::new(),
            }];
            input.extend(steering.take_queued());
            let started = self
                .thread()
                .start_or_steer_turn(crate::TurnInputRequest::user_input(input))
                .await;
            match &started {
                Ok(
                    crate::TurnInputSubmission::Started { turn_id }
                    | crate::TurnInputSubmission::Steered { turn_id },
                ) => steering.in_turn(turn_id.clone()),
                Ok(crate::TurnInputSubmission::NotSubmitted { .. }) | Err(_) => {}
            }
            started
        };
        if !matches!(
            started,
            Ok(crate::TurnInputSubmission::Started { .. }
                | crate::TurnInputSubmission::Steered { .. })
        ) {
            return TurnEnd::Completed;
        }
        let thread = self.thread();
        let mut timed_out = false;
        let mut paused = self.paused.subscribe();
        loop {
            let left = *self
                .work_left
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let started = Instant::now();
            // While the user has paused the task its time does not run.
            let holding = *paused.borrow_and_update();
            let event = tokio::select! {
                event = thread.next_event() => event,
                () = tokio::time::sleep(left), if !timed_out && !holding => {
                    timed_out = true;
                    self.spend(started);
                    if self.thread().submit(Op::Interrupt).await.is_err() {
                        return TurnEnd::TimedOut;
                    }
                    continue;
                }
                Ok(()) = paused.changed() => {
                    if !holding {
                        self.spend(started);
                    }
                    continue;
                }
            };
            if !holding {
                self.spend(started);
            }
            let Ok(event) = event else {
                return TurnEnd::Completed;
            };
            match event.msg {
                EventMsg::RequestUserInput(request) => self.confirm(client, request, stopped).await,
                EventMsg::ItemCompleted(completed) => {
                    if let TurnItem::McpToolCall(call) = completed.item {
                        self.report_action(client, &call);
                        self.report_screen(client, &call);
                    }
                }
                EventMsg::TokenCount(count) => {
                    if let Some(info) = count.info {
                        self.tokens.store(
                            u64::try_from(info.total_token_usage.total_tokens).unwrap_or(0),
                            Ordering::Relaxed,
                        );
                    }
                }
                EventMsg::TurnComplete(_) => {
                    return if timed_out {
                        TurnEnd::TimedOut
                    } else {
                        TurnEnd::Completed
                    };
                }
                EventMsg::TurnAborted(_) => {
                    return if timed_out {
                        TurnEnd::TimedOut
                    } else {
                        TurnEnd::Cancelled
                    };
                }
                _ => {}
            }
        }
    }

    /// Counts the work time since `started`.
    fn spend(&self, started: Instant) {
        let mut left = self
            .work_left
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *left = left.saturating_sub(started.elapsed());
    }

    /// Puts the task's confirmation to the user and gives the task the answer.
    async fn confirm(
        &self,
        client: &Client,
        request: RequestUserInputEvent,
        stopped: &watch::Receiver<()>,
    ) {
        let Some(question) = request.questions.first() else {
            return;
        };
        let options = question
            .options
            .iter()
            .flatten()
            .map(|option| {
                // The task's own confirmations, and the approvals its MCP calls need.
                let kind = match option.label.as_str() {
                    request_confirmation::APPROVE_FOR_TASK
                    | authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION
                    | authority::TOOL_CALL_APPROVAL_ACCEPT_ALWAYS => "allow_always",
                    request_confirmation::REJECT | authority::TOOL_CALL_APPROVAL_DENY => {
                        "reject_once"
                    }
                    _ => "allow_once",
                };
                json!({ "optionId": option.label, "name": option.label, "kind": kind })
            })
            .collect::<Vec<_>>();
        // The work clock runs only while the task waits on its thread, so not now. The desktop
        // goes to other tasks while the user decides, and the task queues again at the back
        // before it goes on.
        self.release_lane();
        let options = Value::Array(options);
        // The draft the task's confirmation asks the user to approve, carried to them whole.
        let review = self
            .thread()
            .session
            .worker_task()
            .await
            .draft_review
            .filter(|review| review.call_id == request.call_id);
        let answer = loop {
            // Watched from before the question goes out, so a pause that dismissed it counts
            // even when the user resumed before its dismissal was read.
            let mut paused = self.paused.subscribe();
            let answer = client
                .ask(
                    &self.session_id,
                    &request.call_id,
                    &question.question,
                    options.clone(),
                    review.as_ref(),
                )
                .await;
            // A pause dismisses the question without answering it, as with a hand-off: it is
            // asked again once the user resumes the task. A correction's dismissal is a refusal.
            let pause_came = {
                let state = paused.borrow();
                *state || state.has_changed()
            };
            if answer.is_some() || !pause_came {
                break answer;
            }
            let mut cancelled = stopped.clone();
            tokio::select! {
                biased;
                _ = cancelled.changed() => return,
                _ = paused.wait_for(|paused| !paused) => {}
            }
        }
        .unwrap_or_else(|| request_confirmation::REJECT.to_string());
        if !self.take_lane(client, stopped).await {
            return;
        }
        let response = RequestUserInputResponse {
            answers: HashMap::from([(
                question.id.clone(),
                RequestUserInputAnswer {
                    answers: vec![answer],
                },
            )]),
        };
        if self
            .thread()
            .submit(Op::UserInputAnswer {
                id: request.turn_id,
                response,
            })
            .await
            .is_err()
        {
            // The task ended while the user decided.
        }
    }

    /// The hand-off for a `computer_use` task whose driver is JT.app's while JT.app is closed: it
    /// waits for the user without asking its model anything, and continuing checks again.
    fn jt_app_closed(&self) -> Option<String> {
        let reachable = worker_gate::check_driver_reachable(
            self.jt_app_driver,
            crate::desktop_driver::socket().is_some(),
        );
        (reachable != worker_gate::Gate::Run)
            .then(|| worker_gate::JT_APP_CLOSED_AT_START.to_string())
    }

    /// The hand-off `message` for a `computer_use` task whose next step would come while the
    /// Mac is locked or showing the screen saver: JT.app's driver would send its input to the
    /// lock screen, so it refuses, and the task takes no step; continuing checks again. A driver
    /// the settings name may drive another machine and refuses on its own.
    fn mac_locked(&self, message: &str) -> Option<String> {
        (self.jt_app_driver && crate::desktop_driver::screen_locked()).then(|| message.to_string())
    }

    /// What a `computer_use` task's driver still lacks of macOS's Accessibility and Screen
    /// Recording grants, as the hand-off that asks for them; `None` when it has both, or when the
    /// task has no driver and works with JT's own tools.
    async fn missing_grants(&self) -> Option<String> {
        let status = self
            .thread()
            .call_mcp_tool(
                CUA_DRIVER_SERVER,
                "check_permissions",
                Some(json!({ "prompt": false })),
                /*meta*/ None,
            )
            .await
            .ok()?
            .structured_content?;
        let missing = [
            ("accessibility", "Accessibility"),
            ("screen_recording", "Screen Recording"),
        ]
        .into_iter()
        .filter(|(grant, _)| status[grant] != true)
        .map(|(_, name)| name)
        .collect::<Vec<_>>();
        (!missing.is_empty()).then(|| {
            format!(
                "macOS has not given JT {} yet, which operating apps needs. Turn it on for JT \
                 in System Settings, Privacy & Security, then continue.",
                missing.join(" and ")
            )
        })
    }

    /// Steers the running task with more of the user's words; a task waiting on a hand-off goes
    /// on with them.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "choosing to queue or submit a correction must be atomic with starting the turn"
    )]
    async fn steer(&self, text: String) -> &'static str {
        let hand_off = self
            .hand_off
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(hand_off) = hand_off
            && hand_off.send(Some(text.clone())).is_ok()
        {
            return "injected";
        }
        let words = UserInput::Text {
            text,
            text_elements: Vec::new(),
        };
        let mut steering = self.steering.lock().await;
        match steering.steer(words.clone()) {
            Steer::Queued => "injected",
            // The run has ended or is ending: the executor's next prompt takes the correction.
            Steer::NotRunning => NOT_RUNNING,
            // Only the turn under way is steered; a steer never starts a turn of its own.
            Steer::IntoTurn(turn) => match self
                .thread()
                .steer_turn(
                    crate::TurnInputRequest::user_input(vec![words.clone()]),
                    turn,
                )
                .await
            {
                Ok(crate::SteerSubmission::Steered { .. }) => "injected",
                Ok(crate::SteerSubmission::NotSubmitted { .. }) | Err(_) => {
                    if steering.queue(words) {
                        "injected"
                    } else {
                        NOT_RUNNING
                    }
                }
            },
        }
    }

    /// Pauses the task before its next step: a step under way finishes, but an action it decides
    /// on is not sent, and its time stops.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "a later run's change of thread must see the pause on one thread or the other"
    )]
    async fn pause(&self) {
        let _pausing = self.pausing.lock().await;
        self.paused.send_replace(true);
        self.thread().session.pause_worker_task().await;
    }

    /// Resumes the task, which looks at its target again before it acts; a hand-off whose
    /// question the pause dismissed goes on.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "a later run's change of thread must see the resume on one thread or the other"
    )]
    async fn resume(&self) {
        let pausing = self.pausing.lock().await;
        self.thread().session.resume_worker_task().await;
        self.paused.send_replace(false);
        drop(pausing);
        let hand_off = self
            .hand_off
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(hand_off) = hand_off
            && hand_off.send(Some(RESUMED_HAND_OFF.to_string())).is_err()
        {
            // The hand-off was answered meanwhile.
        }
    }

    async fn cancel(&self) {
        self.stopped.send_replace(());
        self.steering.lock().await.clear();
        let hand_off = self
            .hand_off
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(hand_off) = hand_off
            && hand_off.send(None).is_err()
        {
            // The hand-off was answered meanwhile.
        }
        if self.thread().submit(Op::Interrupt).await.is_err() {
            // The task ended already.
        }
        // A stop ends the user's pause: a later run of the task starts unpaused. The stopped
        // thread stays paused, so it takes no step before the interrupt ends its turn.
        let _pausing = self.pausing.lock().await;
        self.paused.send_replace(false);
    }

    /// Reports a driver or browser call that acted, once it has come out; the task's journal
    /// has it from before it was sent.
    fn report_action(&self, client: &Client, call: &McpToolCallItem) {
        let server = call.server.as_str();
        if !matches!(server, CUA_DRIVER_SERVER | BROWSER_SERVER)
            || !worker_gate::acts(server, &call.tool, &call.arguments)
        {
            return;
        }
        let error = match (&call.error, &call.result) {
            (Some(error), _) => error.message.clone(),
            (None, Some(result)) => result
                .content
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            (None, None) => String::new(),
        };
        let outcome =
            worker_gate::action_outcome(server, call.status == McpToolCallStatus::Failed, &error);
        let title = worker_gate::action_title(server, &call.tool, &call.arguments);
        client.report_action(&self.session_id, &call.id, &title, outcome);
    }

    /// Reports the newest screenshot a driver or browser call returned, which shows the agent
    /// looked; the task's own requests keep only its latest screenshots as before.
    fn report_screen(&self, client: &Client, call: &McpToolCallItem) {
        if !matches!(call.server.as_str(), CUA_DRIVER_SERVER | BROWSER_SERVER) {
            return;
        }
        let Some(image) = call.result.as_ref().and_then(|result| {
            result
                .content
                .iter()
                .rev()
                .find(|block| block["type"] == "image")
        }) else {
            return;
        };
        client.report_screen(&self.session_id, &call.id, image);
    }

    /// The receipt of the task's actions, from its journal.
    fn receipt(&self) -> Receipt {
        // A retried task's journal keeps the earlier runs' actions too; the receipt is this run's.
        let attempt = self.executors.list().ok().and_then(|records| {
            records
                .into_iter()
                .find(|record| record.session_id.as_deref() == Some(&self.session_id))
                .map(|record| record.attempt)
        });
        match self
            .executors
            .action_journal(&self.session_id)
            .map(|journal| journal.actions())
        {
            Some(Ok(mut actions)) => {
                if let Some(attempt) = attempt {
                    actions.retain(|action| action.attempt == attempt);
                }
                Receipt::of(&actions)
            }
            Some(Err(error)) => {
                tracing::warn!("could not read the task's journal: {error}");
                Receipt::default()
            }
            None => Receipt::default(),
        }
    }

    /// Sends the task's result with its receipt: what JT's side keeps as its last message. The
    /// run reads no correction any more: a later one finds no run, and the result names those
    /// that waited for a turn.
    async fn finish(&self, client: &Client, state: WorkerState, message: &str) {
        let mut unread = {
            let mut steering = self.steering.lock().await;
            let queued = steering.take_queued();
            steering.close_now();
            queued
        };
        unread.extend(self.thread().session.take_worker_late_input().await);
        let unread = unread
            .iter()
            .filter_map(|input| {
                if let UserInput::Text { text, .. } = input {
                    let mut quoted: String = text.chars().take(QUOTED_CORRECTION_CHARS).collect();
                    if quoted.chars().count() < text.chars().count() {
                        quoted.push('…');
                    }
                    Some(format!("\"{quoted}\""))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let message = if unread.is_empty() {
            message.to_string()
        } else {
            format!("{message}\n\n{UNREAD_CORRECTIONS} {}", unread.join(" "))
        };
        // A form task's copies are named by JT, whatever the agent wrote, so that each shows as
        // a card the user opens to review it.
        let copies = self.thread().session.worker_task().await.outcome.copies;
        let message = copies.iter().fold(message, |message, copy| {
            format!("{message}\n\nFilled copy: {copy}")
        });
        let receipt = self.receipt();
        let steps = self.thread().session.worker_task().await.steps_taken;
        let work = self.budget.work_time.saturating_sub(
            *self
                .work_left
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let state = match state {
            WorkerState::Completed => "completed",
            WorkerState::NeedsInput => "needs input",
            WorkerState::Failed => "failed",
        };
        let text = format!(
            "{message}\n\nReceipt: {state}; {steps} of {} steps, {}s of work, {} tokens; \
             actions {} succeeded, {} failed, {} unknown.",
            self.budget.steps,
            work.as_secs(),
            self.tokens.load(Ordering::Relaxed),
            receipt.succeeded,
            receipt.failed,
            receipt.unknown,
        );
        client.notify_message(&self.session_id, &text);
    }
}

#[cfg(test)]
#[path = "workers_tests.rs"]
mod tests;
