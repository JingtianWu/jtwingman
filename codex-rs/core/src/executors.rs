//! The executors' runtime for this process: one per data folder, shared by every conversation
//! in it, since delegations belong to the data folder rather than to one conversation.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_executor::Authority;
use codex_executor::BRIEFING_EXECUTOR_ID;
use codex_executor::BROWSER_USE_EXECUTOR_ID;
use codex_executor::CLAUDE_CODE_EXECUTOR_ID;
use codex_executor::COMPUTER_USE_EXECUTOR_ID;
use codex_executor::CommandPermission;
use codex_executor::DelegateRequest;
use codex_executor::DelegationError;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::DelegationStore;
use codex_executor::ExecutorManager;
use codex_executor::GoalContract;
use codex_executor::GoalJudge;
use codex_executor::GoalVerdict;
use codex_executor::Holder;
use codex_executor::InProcessLaunch;
use codex_executor::Judgement;
use codex_executor::PDF_FORM_EXECUTOR_ID;
use codex_executor::PermissionReviewer;
use codex_executor::PermissionVerdict;
use codex_executor::Speed;
use codex_executor::Strategy;
use codex_executor::UserControl;
pub(crate) use codex_scheduler::PAUSED_REFUSAL;
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;
use tokio::sync::RwLock;
use tracing::warn;

use crate::agent::AgentControl;
use crate::config::Config;
use crate::goal_judge::GoalJudgeAgent;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::shell::Shell;
use crate::shell::ShellType;
use crate::thread_manager::ThreadManager;
use crate::tools::approvals_reviewer;
use crate::tools::approvals_reviewer::CommandReview;
use crate::tools::thinking_modes::WorkerProfile;
use crate::workers::Caller;
use crate::workers::WorkerAgent;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_login::profiles::is_claude_subscription_token;
use codex_login::profiles::now_ms;
use codex_model_provider_info::ANTHROPIC_PROVIDER_ID;
use codex_protocol::ThreadId;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::SandboxPolicy;

/// Where a data folder keeps its delegation records.
const DELEGATIONS_FOLDER: &str = "delegations";
/// Where a data folder keeps each executor's own home.
const EXECUTOR_HOMES_FOLDER: &str = "executor-homes";
/// How long JT waits for the user's shell to report its environment.
const SHELL_TIMEOUT: Duration = Duration::from_secs(10);

/// The runtime of the delegations kept in `codex_home`; `adapters` is the folder of executor
/// adapters JT carries.
pub fn manager(codex_home: &Path, adapters: Option<&Path>) -> ExecutorManager {
    static MANAGERS: OnceLock<Mutex<HashMap<PathBuf, ExecutorManager>>> = OnceLock::new();
    let managers = MANAGERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut managers = managers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    managers
        .entry(codex_home.to_path_buf())
        .or_insert_with(|| {
            let manager = ExecutorManager::new(
                DelegationStore::new(codex_home.join(DELEGATIONS_FOLDER)),
                adapters.map(Path::to_path_buf),
                BTreeMap::new(),
                Some(codex_home.join(EXECUTOR_HOMES_FOLDER)),
            );
            // Coding agents reach JT's own agents through the data folder's `jt` server.
            crate::agent_tools_host::install(codex_home, &manager);
            manager
        })
        .clone()
}

/// What an unattended run's work is told after its task: nobody is there to clarify, so its
/// report is the result.
const UNATTENDED_RUN: &str = "This is an unattended scheduled run. Nobody is present to clarify, \
     so complete the task with what you have. Your final reply is the deliverable, not a plan, an \
     acknowledgement or a request for input. If something failed, state plainly what failed and \
     what you tried. Where the task's own words ask for a question or a plan, they win.";

/// Background work to start: what a `delegate` call asks for, or a run of a scheduled task.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    pub executor: String,
    pub instruction: String,
    /// The one application a `computer_use` task operates.
    pub app: Option<String>,
    /// The Chrome a `browser_use` task works in: JT's own unless `user`.
    pub browser: Option<String>,
    /// The working folder; attachments given relative to it are read from it.
    pub cwd: PathBuf,
    pub attachments: Vec<PathBuf>,
    pub strategy: Strategy,
    /// The tokens a goal may spend; none unless the user asked for a budget.
    pub token_budget: Option<i64>,
    /// What done means for a goal.
    pub contract: Option<GoalContract>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub speed: Option<Speed>,
    /// What the work may do without asking.
    pub authority: Authority,
    /// The conversation the work belongs to; its news goes there.
    pub conversation: ThreadId,
    /// The model's call that asked for the work, when one did.
    pub call_id: Option<String>,
    /// The arguments the work's news is paired with: those of the call that asked for it.
    pub call_arguments: String,
}

/// Why work did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkError {
    /// What was asked for cannot be done as asked.
    #[error("{0}")]
    Invalid(String),
    /// JT's policy holds the work back, however it was asked for: everything is paused, or
    /// `computer_use` was asked to act on JT.
    #[error("{0}")]
    Refused(String),
    /// The executor could not take the work.
    #[error("{0}")]
    Failed(String),
}

/// Where work starts from: the settings JT's own agents work with (for one asked for in a turn,
/// the conversation's with the asking step's model) and the conversation's session while it is
/// loaded.
pub(crate) struct WorkHost {
    pub(crate) config: Config,
    pub(crate) agent_control: AgentControl,
    pub(crate) shell: Arc<Shell>,
    pub(crate) session: Option<Arc<Session>>,
}

/// Starts background work outside any conversation's turn, as `delegate` starts it in one, with
/// the data folder's settings `config`. The conversation the work belongs to hears of it while
/// it is loaded, and its approvals reviewer is the work's when it has one; otherwise the work's
/// questions wait for the user.
pub async fn start_work(
    threads: &ThreadManager,
    config: &Config,
    work: Work,
) -> Result<DelegationRecord, WorkError> {
    let host = host_outside_a_turn(threads, config, work.conversation).await;
    start(host, work).await
}

/// The host of work started outside a turn of `conversation`: its session and agents while it is
/// loaded, otherwise the thread manager's own, so the work needs no conversation loaded.
async fn host_outside_a_turn(
    threads: &ThreadManager,
    config: &Config,
    conversation: ThreadId,
) -> WorkHost {
    let session = threads
        .get_thread(conversation)
        .await
        .ok()
        .map(|thread| Arc::clone(&thread.session));
    let (agent_control, shell) = match &session {
        Some(session) => (session.services.agent_control.clone(), session.user_shell()),
        None => (
            threads.agent_control(config),
            Arc::new(crate::shell::default_user_shell()),
        ),
    };
    WorkHost {
        config: config.clone(),
        agent_control,
        shell,
        session,
    }
}

/// The user's retry of a failed or interrupted task of one of JT's own background agents,
/// `computer_use`, `browser_use`, `briefing` or `pdf_form`, given while it read `expected`: a new run on the same record
/// in a new worker thread, from the data folder's settings `config`, as a scheduled run starts.
/// The conversation it belongs to need not be loaded.
pub async fn retry_work(
    threads: &ThreadManager,
    config: &Config,
    id: &str,
    expected: DelegationStatus,
) -> Result<DelegationRecord, WorkError> {
    let _admission = work_gate(config.codex_home.as_path()).read_owned().await;
    held(config.codex_home.as_path())?;
    let manager = manager(
        config.codex_home.as_path(),
        config.executor_adapters_dir.as_deref(),
    );
    let refused = |error: DelegationError| match error {
        DelegationError::Unknown(_) | DelegationError::Refused(_) => {
            WorkError::Invalid(error.to_string())
        }
        error => WorkError::Failed(error.to_string()),
    };
    let record = manager.get(id).map_err(refused)?;
    let profile = match record.executor.as_str() {
        COMPUTER_USE_EXECUTOR_ID => WorkerProfile::ComputerUse,
        BROWSER_USE_EXECUTOR_ID => WorkerProfile::BrowserUse,
        BRIEFING_EXECUTOR_ID => WorkerProfile::Briefing,
        PDF_FORM_EXECUTOR_ID => WorkerProfile::PdfForm,
        other => {
            return Err(WorkError::Invalid(format!(
                "{other} is not one of JT's background agents"
            )));
        }
    };
    let conversation = record
        .conversation_id
        .as_deref()
        .and_then(|conversation| ThreadId::from_string(conversation).ok())
        .ok_or_else(|| WorkError::Invalid(format!("delegation {id} belongs to no conversation")))?;
    let arguments = record
        .call_arguments
        .as_deref()
        .and_then(|arguments| serde_json::from_str::<serde_json::Value>(arguments).ok());
    // The Chrome it works in, as the call that started it chose.
    let users_chrome = arguments
        .as_ref()
        .is_some_and(|arguments| arguments["browser"] == "user");
    // A scheduled run's retry still counts under its schedule.
    let schedule = arguments.as_ref().and_then(schedule_id);
    // A coding agent's task stays its caller's, under the caller's cap.
    let caller = match record.parent_id.as_deref() {
        Some(parent) => crate::agent_tools_host::caller(&manager, parent),
        None => Caller::SlowThinking,
    };
    let host = host_outside_a_turn(threads, config, conversation).await;
    let agent = worker_agent(
        &host,
        profile,
        conversation,
        users_chrome,
        schedule,
        &caller,
    );
    if let Some(session) = &host.session {
        crate::executor_notices::watch(session, &manager);
    }
    manager
        .retry(id, expected, &BTreeMap::new(), agent)
        .await
        .map_err(refused)
}

/// Gives `manager` the judge of the goals JT drives for `conversation`'s delegations: a verdict
/// call on the reasoning model of `host`, on a thread of its own under the conversation's.
fn supply_judge(manager: &ExecutorManager, host: &WorkHost, conversation: ThreadId) {
    manager.set_judge(
        &conversation.to_string(),
        Arc::new(GoalJudgeAgent::new(
            host.agent_control.clone(),
            conversation,
            &host.config,
        )),
    );
}

/// Before the user resumes or retries delegation `id` from outside a turn, with the data folder's
/// settings `config`: a goal JT drives is judged after each of its turns, and after JT restarts
/// nothing has given its conversation a judge yet.
pub async fn supply_goal_judge(threads: &ThreadManager, config: &Config, id: &str) {
    let manager = manager(
        config.codex_home.as_path(),
        config.executor_adapters_dir.as_deref(),
    );
    let Ok(record) = manager.get(id) else {
        return;
    };
    let Some(conversation) = record
        .conversation_id
        .as_deref()
        .and_then(|conversation| ThreadId::from_string(conversation).ok())
        .filter(|_| record.strategy == Strategy::Goal)
    else {
        return;
    };
    let host = host_outside_a_turn(threads, config, conversation).await;
    supply_judge(&manager, &host, conversation);
}

/// Starts `work` from `host`: in one of JT's own background agents for `computer_use`,
/// `browser_use`, `briefing` and `pdf_form`, otherwise in an executor running in the user's environment and sign-in.
/// Returns once the executor has it; its news reaches the conversation's session, if loaded.
pub(crate) async fn start(host: WorkHost, work: Work) -> Result<DelegationRecord, WorkError> {
    start_for(host, work, Caller::SlowThinking).await
}

/// Starts `work` for `caller`: a coding agent's task is a child of its delegation, under its cap.
pub(crate) async fn start_for(
    host: WorkHost,
    work: Work,
    caller: Caller,
) -> Result<DelegationRecord, WorkError> {
    let _admission = work_gate(host.config.codex_home.as_path())
        .read_owned()
        .await;
    held(host.config.codex_home.as_path())?;
    let manager = manager(
        host.config.codex_home.as_path(),
        host.config.executor_adapters_dir.as_deref(),
    );
    let conversation = work.conversation.to_string();
    let attachments = work
        .attachments
        .iter()
        .map(|path| {
            if path.is_absolute() {
                path.clone()
            } else {
                work.cwd.join(path)
            }
        })
        .collect();
    let profile = match work.executor.as_str() {
        COMPUTER_USE_EXECUTOR_ID => Some(WorkerProfile::ComputerUse),
        BROWSER_USE_EXECUTOR_ID => Some(WorkerProfile::BrowserUse),
        BRIEFING_EXECUTOR_ID => Some(WorkerProfile::Briefing),
        PDF_FORM_EXECUTOR_ID => Some(WorkerProfile::PdfForm),
        _ => None,
    };
    let request = match profile {
        Some(profile) => worker_request(&host, work, profile, attachments, &caller)?,
        None => {
            if work.app.is_some() {
                return Err(WorkError::Invalid(
                    "app is only for computer_use".to_string(),
                ));
            }
            // The coding agent's calls of JT's own agents start from where it was asked for.
            crate::agent_tools_host::remember(&host, work.conversation);
            if let Some(session) = &host.session {
                manager.set_reviewer(&conversation, reviewer(session));
            }
            // A goal on an executor without goal control is judged after each turn.
            supply_judge(&manager, &host, work.conversation);
            let env = with_executor_sign_in(
                host.config.codex_home.as_path(),
                &work.executor,
                executor_environment(&host.shell).await,
            );
            DelegateRequest {
                executor: work.executor,
                conversation_id: Some(conversation),
                call_id: work.call_id,
                call_arguments: Some(work.call_arguments),
                cwd: work.cwd,
                instruction: work.instruction,
                attachments,
                strategy: work.strategy,
                token_budget: work.token_budget,
                contract: work.contract,
                model: work.model,
                reasoning_effort: work.reasoning_effort,
                speed: work.speed,
                authority: work.authority,
                env,
                agent: None,
            }
        }
    };
    if let Some(session) = &host.session {
        crate::executor_notices::watch(session, &manager);
    }
    let started = match &caller {
        Caller::SlowThinking => manager.delegate(request).await,
        Caller::CodingAgent { delegation, .. } => manager.delegate_child(delegation, request).await,
    };
    started.map_err(|error| WorkError::Failed(error.to_string()))
}

/// Starts may proceed together, but pause/resume must see every admitted start through to its
/// record and finish changing the switch before another start or switch change proceeds.
fn work_gate(data_folder: &Path) -> Arc<RwLock<()>> {
    static GATES: OnceLock<Mutex<HashMap<PathBuf, Arc<RwLock<()>>>>> = OnceLock::new();
    let mut gates = GATES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(gates.entry(data_folder.to_path_buf()).or_default())
}

/// Lets new work into `data_folder`: the admission a start, a retry or a steer holds while it
/// starts, refused while everything is paused there.
pub async fn admit(data_folder: &Path) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, WorkError> {
    let admission = work_gate(data_folder).read_owned().await;
    held(data_folder)?;
    Ok(admission)
}

/// No new work starts in `data_folder` while everything is paused there.
fn held(data_folder: &Path) -> Result<(), WorkError> {
    if codex_scheduler::is_paused(data_folder) {
        Err(WorkError::Refused(PAUSED_REFUSAL.to_string()))
    } else {
        Ok(())
    }
}

/// Pauses everything in the data folder of `config`, for `reason`: the switch first, so no work
/// starts meanwhile, then each starting, running or waiting task gets the user's own pause, and
/// the switch keeps which. A task already paused, or one the user has taken over, stays as it
/// is. Pausing what is already paused changes nothing. Returns the switch's state and the tasks
/// it could not pause.
pub async fn pause_everything(
    config: &Config,
    reason: Option<&str>,
) -> Result<(codex_scheduler::PauseState, Vec<String>), WorkError> {
    let data_folder = config.codex_home.as_path();
    let _switch = work_gate(data_folder).write_owned().await;
    if let Some(state) = codex_scheduler::pause_state(data_folder) {
        return Ok((state, Vec::new()));
    }
    let failed = |error: std::io::Error| WorkError::Failed(format!("could not pause: {error}"));
    codex_scheduler::pause(data_folder, reason, now_ms()).map_err(failed)?;
    let manager = manager(data_folder, config.executor_adapters_dir.as_deref());
    let working = manager
        .list()
        .map_err(|error| WorkError::Failed(error.to_string()))?
        .into_iter()
        .filter(|record| record.status.is_working() && record.holder == Holder::Agent);
    let mut paused = Vec::new();
    let mut not_paused = Vec::new();
    let mut kept = Ok(());
    for record in working {
        match manager
            .control(
                &record.id,
                UserControl::Pause,
                record.status,
                &BTreeMap::new(),
            )
            .await
        {
            Ok(now) if now.status == DelegationStatus::Paused => {
                paused.push(record.id);
                // Kept as each is paused, so a later failure loses none already kept.
                kept = kept.and(codex_scheduler::keep_paused_work(
                    data_folder,
                    paused.clone(),
                ));
            }
            Ok(_) => not_paused.push(record.id),
            Err(error) => {
                warn!("pausing everything could not pause {}: {error}", record.id);
                not_paused.push(record.id);
            }
        }
    }
    kept_or_reported(data_folder, &paused, kept)?;
    Ok((
        codex_scheduler::pause_state(data_folder).unwrap_or_default(),
        not_paused,
    ))
}

/// Reports work the switch paused but could not keep in its file: the switch stays on, so nothing
/// starts, and the error names the paused tasks, which resuming everything would not find.
fn kept_or_reported(
    data_folder: &Path,
    paused: &[String],
    kept: std::io::Result<()>,
) -> Result<(), WorkError> {
    let Err(error) = kept.and_then(|()| {
        if paused.is_empty() {
            Ok(())
        } else {
            codex_scheduler::keep_paused_work(data_folder, paused.to_vec())
        }
    }) else {
        return Ok(());
    };
    Err(WorkError::Failed(format!(
        "everything is paused, but the list of the tasks it paused could not be kept ({error}); \
         resume these yourself when you resume everything: {}",
        paused.join(", ")
    )))
}

/// Whether the user controlled task `id` after the switch paused it at `paused_at`: its own
/// pause is then theirs, and resuming everything leaves it.
fn controlled_since(manager: &ExecutorManager, id: &str, paused_at: Option<i64>) -> bool {
    let Some(paused_at) = paused_at else {
        return false;
    };
    let Ok(journal) = manager.journal(id) else {
        return false;
    };
    // The switch's own pause is the first of them.
    journal
        .controls
        .iter()
        .filter(|control| control.at >= paused_at && control.by == codex_executor::ControlBy::User)
        .count()
        > 1
}

/// Resumes everything in the data folder of `config`: the tasks the switch paused that are still
/// paused and still JT's to run go on, then the switch is removed. Any other paused task stays
/// paused, as does one the user resumed or paused on their own since. A failed resume keeps the switch so the failure can be addressed and retried.
/// What the switch said, or none when nothing was paused.
pub async fn resume_everything(
    config: &Config,
) -> Result<Option<codex_scheduler::PauseState>, WorkError> {
    let data_folder = config.codex_home.as_path();
    let _switch = work_gate(data_folder).write_owned().await;
    let Some(state) = codex_scheduler::pause_state(data_folder) else {
        return Ok(None);
    };
    let manager = manager(data_folder, config.executor_adapters_dir.as_deref());
    for id in &state.paused_work {
        let Ok(record) = manager.get(id) else {
            continue;
        };
        if record.status != DelegationStatus::Paused
            || record.holder != Holder::Agent
            || controlled_since(&manager, id, state.paused_at)
        {
            continue;
        }
        let shell = crate::shell::default_user_shell();
        let env = executor_env(data_folder, &record.executor, &shell).await;
        if let Err(error) = manager
            .control(id, UserControl::Resume, DelegationStatus::Paused, &env)
            .await
        {
            return Err(WorkError::Failed(format!(
                "could not resume task {id}: {error}"
            )));
        }
    }
    codex_scheduler::resume(data_folder)
        .map_err(|error| WorkError::Failed(format!("could not resume: {error}")))?;
    Ok(Some(state))
}

/// A task of JT's own background agent `profile`: one bounded objective, on the host's model,
/// with its caller's budget. Its confirmations always go to the user, whatever the
/// conversation's permissions or the caller's.
fn worker_request(
    host: &WorkHost,
    work: Work,
    profile: WorkerProfile,
    attachments: Vec<PathBuf>,
    caller: &Caller,
) -> Result<DelegateRequest, WorkError> {
    let invalid = |message: String| Err(WorkError::Invalid(message));
    if work.model.is_some() || work.reasoning_effort.is_some() || work.speed.is_some() {
        return invalid(format!(
            "{} works on JT's own model: leave out model, reasoning_effort and speed",
            profile.executor_id()
        ));
    }
    if work.strategy != Strategy::Execute {
        return invalid(format!(
            "{} only executes: leave out strategy",
            profile.executor_id()
        ));
    }
    let instruction = match (profile, work.app.as_deref().map(str::trim)) {
        (WorkerProfile::ComputerUse, Some(app))
            if crate::tools::app_scope::JtApp::current().is_named(app) =>
        {
            return Err(WorkError::Refused(format!(
                "{app} is JT itself, and computer_use never acts on JT: give another app"
            )));
        }
        (WorkerProfile::ComputerUse, Some(app)) if !app.is_empty() => {
            format!("Application: {app}\n\n{}", work.instruction)
        }
        (WorkerProfile::ComputerUse, _) => {
            return invalid("computer_use operates one application: give it as app".to_string());
        }
        (WorkerProfile::BrowserUse | WorkerProfile::Briefing | WorkerProfile::PdfForm, None) => {
            work.instruction
        }
        (WorkerProfile::BrowserUse | WorkerProfile::Briefing | WorkerProfile::PdfForm, Some(_)) => {
            return invalid("app is only for computer_use".to_string());
        }
    };
    let users_chrome = match (profile, work.browser.as_deref()) {
        (WorkerProfile::BrowserUse, None | Some("jt")) => false,
        (WorkerProfile::BrowserUse, Some("user")) => true,
        (WorkerProfile::BrowserUse, Some(other)) => {
            return invalid(format!("browser is jt or user, not {other}"));
        }
        (WorkerProfile::ComputerUse | WorkerProfile::Briefing | WorkerProfile::PdfForm, None) => {
            false
        }
        (
            WorkerProfile::ComputerUse | WorkerProfile::Briefing | WorkerProfile::PdfForm,
            Some(_),
        ) => {
            return invalid("browser is only for browser_use".to_string());
        }
    };
    // The task's input says where it works; JT's checks hold it there.
    let instruction = if users_chrome {
        format!(
            "Browser: the user's own Chrome (profile \"user\"), in tabs this task opens.\n\n\
             {instruction}"
        )
    } else {
        instruction
    };
    let schedule = serde_json::from_str::<serde_json::Value>(&work.call_arguments)
        .ok()
        .as_ref()
        .and_then(schedule_id);
    let agent = worker_agent(
        host,
        profile,
        work.conversation,
        users_chrome,
        schedule,
        caller,
    );
    Ok(DelegateRequest {
        executor: profile.executor_id().to_string(),
        conversation_id: Some(work.conversation.to_string()),
        call_id: work.call_id,
        call_arguments: Some(work.call_arguments),
        cwd: work.cwd,
        instruction,
        attachments,
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        env: BTreeMap::new(),
        agent: Some(agent),
    })
}

/// The schedule a run's call `arguments` name, for a scheduled run.
fn schedule_id(arguments: &serde_json::Value) -> Option<String> {
    arguments["schedule"]["id"].as_str().map(str::to_string)
}

/// JT's own background agent `profile` for a task of `conversation`, on the host's model with
/// `caller`'s budget, in the user's own Chrome when `users_chrome`, counted under `schedule`
/// for a scheduled run.
fn worker_agent(
    host: &WorkHost,
    profile: WorkerProfile,
    conversation: ThreadId,
    users_chrome: bool,
    schedule: Option<String>,
    caller: &Caller,
) -> InProcessLaunch {
    let mut config = host.config.clone();
    config.worker_users_chrome = users_chrome;
    config.worker_caller = Some(caller.clone());
    config.worker_schedule_id = schedule;
    // A briefing is written for the day it runs, whether the run is on time, late or a retry: it
    // is told when it starts, as the user's clock shows it.
    if profile == WorkerProfile::Briefing {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| i64::try_from(now.as_millis()).unwrap_or(i64::MAX));
        let clock = briefing_clock(now, &codex_scheduler::user_zone());
        config.developer_instructions = Some(match config.developer_instructions.take() {
            Some(instructions) if !instructions.is_empty() => format!("{instructions}\n\n{clock}"),
            _ => clock,
        });
    }
    InProcessLaunch(Arc::new(WorkerAgent::new(
        profile,
        host.agent_control.clone(),
        conversation,
        &config,
        caller.budget(),
    )))
}

/// What a briefing is told of the time it runs, `at_ms`, in the user's zone `zone`; in UTC when
/// JT cannot read the zone.
fn briefing_clock(at_ms: i64, zone: &str) -> String {
    let now = codex_scheduler::local_label(at_ms, zone)
        .or_else(|| codex_scheduler::local_label(at_ms, "UTC"))
        .unwrap_or_default();
    format!("It is now {now}, the user's local time: the briefing is for this day.")
}

/// A task kept in a schedule and started as background work at each of its runs: what
/// `delegate` is asked, the working folder, the conversation that made it and the authority of
/// the turn that made it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTask {
    pub instruction: String,
    pub executor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<PathBuf>,
    pub conversation_id: String,
    pub authority: Authority,
    /// The goal the task's runs work toward, when it is one; `instruction` is its objective.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ScheduledGoal>,
}

/// A goal a scheduled task's runs work toward: each run is judged when it ends, and the goal's
/// schedule ends once it is met.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledGoal {
    /// Made when the goal is set, so a goal set again on the schedule counts its runs afresh.
    pub id: String,
    /// What done means.
    #[serde(default, skip_serializing_if = "GoalContract::is_empty")]
    pub contract: GoalContract,
}

impl ScheduledGoal {
    /// A goal set now with `contract`.
    pub fn new(contract: GoalContract) -> Self {
        Self {
            id: format!("goal_{}", uuid::Uuid::now_v7().simple()),
            contract,
        }
    }
}

/// The most runs a goal's schedule makes without the goal met.
pub(crate) const GOAL_MAX_RUNS: u32 = 100;

/// What a goal's run is told of its last run's report.
const PREVIOUS_RUN_HEADING: &str = "Your previous run's output";
const PREVIOUS_RUN_INTRO: &str = "The following is this job's most recent non-silent output from \
     a previous run. Use it for continuity: avoid repeating what was already reported, and \
     continue where the last run left off.";

/// A goal's objective as its executor reads it: the objective, with its completion contract
/// below it as a labelled block when the contract has a field set.
pub(crate) fn with_contract(objective: &str, contract: Option<&GoalContract>) -> String {
    match contract.filter(|contract| !contract.is_empty()) {
        Some(contract) => format!("{objective}\n\nCompletion contract:\n{}", contract.block()),
        None => objective.to_string(),
    }
}

/// One run of a goal's schedule: its goal, which run it is, and the last run's report.
struct GoalRun<'a> {
    goal: &'a ScheduledGoal,
    number: u32,
    previous: Option<&'a str>,
}

/// What a goal's runs so far left, read from their delegations, the newest first.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct GoalRuns {
    /// How many runs it has made.
    pub(crate) count: u32,
    /// A run that still works, or waits for the user who paused it.
    pub(crate) working: Option<String>,
    /// The newest report a run left.
    pub(crate) last_report: Option<String>,
}

impl GoalRuns {
    /// The runs of goal `goal_id` of schedule `schedule_id` among `records`, the newest first.
    pub(crate) fn of(records: &[DelegationRecord], schedule_id: &str, goal_id: &str) -> Self {
        let mut runs = Self::default();
        for record in records {
            let Some(arguments) = record
                .call_arguments
                .as_deref()
                .and_then(|arguments| serde_json::from_str::<serde_json::Value>(arguments).ok())
            else {
                continue;
            };
            let schedule = &arguments["schedule"];
            if schedule["id"] != schedule_id || schedule["goal"] != goal_id {
                continue;
            }
            runs.count = runs.count.saturating_add(1);
            if runs.working.is_none()
                && (record.status.is_working() || record.status == DelegationStatus::Paused)
            {
                runs.working = Some(record.id.clone());
            }
            if runs.last_report.is_none() {
                runs.last_report = record
                    .last_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|report| !report.is_empty())
                    .map(str::to_string);
            }
        }
        runs
    }
}

/// What a goal's run decided for its schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GoalRunOutcome {
    /// Not met yet: the next run goes on as scheduled.
    Open,
    /// Met: the goal ends, and its schedule with it.
    Met(String),
    /// It cannot go on without the user: its schedule pauses.
    Blocked(String),
    /// The user stopped its run: its schedule pauses, unjudged.
    Stopped,
}

impl GoalRunOutcome {
    /// What run `number` of a goal decided, judged so: done ends it; blocked pauses it; a run
    /// still open on the last run the backstop allows ends it blocked; otherwise the next run
    /// goes on, a wait among them.
    pub(crate) fn judged(judgement: &Judgement, number: u32) -> Self {
        match judgement.verdict {
            GoalVerdict::Done => Self::Met(judgement.reason.clone()),
            GoalVerdict::Blocked => {
                Self::Blocked(format!("judged unachievable: {}", judgement.reason))
            }
            GoalVerdict::Continue | GoalVerdict::Wait(_) if number >= GOAL_MAX_RUNS => {
                Self::Blocked(format!("run budget exhausted ({number}/{GOAL_MAX_RUNS})"))
            }
            GoalVerdict::Continue | GoalVerdict::Wait(_) => Self::Open,
        }
    }
}

/// A goal's run under way, until its end has been judged and its schedule told.
#[derive(Debug, Clone)]
pub(crate) struct GoalRunEnd {
    pub(crate) codex_home: PathBuf,
    pub(crate) schedule_id: String,
    pub(crate) goal: ScheduledGoal,
    /// The goal's objective, without its contract.
    pub(crate) objective: String,
    pub(crate) number: u32,
    pub(crate) delegation_id: String,
}

impl GoalRunEnd {
    /// Waits for the run to end, then judges it and tells its schedule. A run JT stops in the
    /// middle of is not judged: the next run goes on, as a judge that cannot decide leaves the
    /// goal open.
    async fn after(
        self,
        manager: ExecutorManager,
        mut events: tokio::sync::broadcast::Receiver<codex_executor::DelegationEvent>,
        judge: Arc<dyn GoalJudge>,
    ) {
        let Some(ended) = run_end(&manager, &mut events, &self.delegation_id).await else {
            return;
        };
        let outcome = if ended.status == DelegationStatus::Stopped {
            GoalRunOutcome::Stopped
        } else {
            let judgement = judge
                .judge(
                    &self.delegation_id,
                    &self.objective,
                    &self.goal.contract,
                    ended.last_message.as_deref().unwrap_or_default(),
                )
                .await;
            GoalRunOutcome::judged(&judgement, self.number)
        };
        let store = codex_scheduler::JobStore::new(self.codex_home.join("schedules"));
        let inbox = codex_inbox::Inbox::open(self.codex_home.join("inbox"));
        if let Err(error) = self.tell(&outcome, &store, &inbox, codex_inbox::now_millis()) {
            warn!(
                "could not tell schedule {} how its goal's run ended: {error}",
                self.schedule_id
            );
        }
    }

    /// Tells the goal's schedule in `store` what the run decided, at `now_ms`, with one item in
    /// `inbox` when the goal ends or waits for the user. A schedule removed meanwhile, or set to
    /// another goal, is left as it is.
    pub(crate) fn tell(
        &self,
        outcome: &GoalRunOutcome,
        store: &codex_scheduler::JobStore,
        inbox: &codex_inbox::Inbox,
        now_ms: i64,
    ) -> std::io::Result<()> {
        if *outcome == GoalRunOutcome::Open {
            return Ok(());
        }
        let Some(job) = store.load(&self.schedule_id)? else {
            return Ok(());
        };
        let carries_goal = matches!(
            &job.payload,
            codex_scheduler::Payload::Task { task } if task["goal"]["id"] == self.goal.id.as_str()
        );
        if !carries_goal {
            return Ok(());
        }
        let (kind, body) = match outcome {
            GoalRunOutcome::Open => return Ok(()),
            GoalRunOutcome::Met(reason) => {
                store.remove(&self.schedule_id)?;
                (
                    codex_inbox::ItemKind::Finished,
                    format!("The goal is met: {reason}. Its schedule has ended."),
                )
            }
            GoalRunOutcome::Blocked(reason) => {
                store.pause(&self.schedule_id, now_ms)?;
                (
                    codex_inbox::ItemKind::Attention,
                    format!(
                        "The goal is blocked: {reason}. Its schedule is paused until you resume \
                         it."
                    ),
                )
            }
            GoalRunOutcome::Stopped => {
                store.pause(&self.schedule_id, now_ms)?;
                (
                    codex_inbox::ItemKind::Attention,
                    "You stopped its run, so the goal's schedule is paused until you resume it."
                        .to_string(),
                )
            }
        };
        inbox
            .raise(codex_inbox::NewItem {
                body,
                schedule_id: Some(self.schedule_id.clone()),
                ..codex_inbox::NewItem::new(
                    goal_run_key(&self.schedule_id, &self.goal.id, self.number),
                    kind,
                    job.name,
                )
            })
            .map(|_| ())
    }
}

/// The key of the news of run `number` of goal `goal_id` of schedule `schedule_id`.
pub(crate) fn goal_run_key(schedule_id: &str, goal_id: &str, number: u32) -> String {
    format!("schedule:{schedule_id}:goal:{goal_id}:run:{number}")
}

/// Delegation `id` once it has ended: its turn done, failed or stopped. None when JT stops it
/// first, or it is gone.
async fn run_end(
    manager: &ExecutorManager,
    events: &mut tokio::sync::broadcast::Receiver<codex_executor::DelegationEvent>,
    id: &str,
) -> Option<DelegationRecord> {
    use tokio::sync::broadcast::error::RecvError;
    let ended = |record: DelegationRecord| match record.status {
        DelegationStatus::Idle | DelegationStatus::Failed | DelegationStatus::Stopped => {
            Some(Some(record))
        }
        DelegationStatus::Interrupted => Some(None),
        DelegationStatus::Starting
        | DelegationStatus::Running
        | DelegationStatus::Waiting
        | DelegationStatus::Paused => None,
    };
    loop {
        // Read afresh first, and again after missing events.
        if let Some(ended) = ended(manager.get(id).ok()?) {
            return ended;
        }
        loop {
            match events.recv().await {
                Ok(codex_executor::DelegationEvent::Changed(record)) if record.id == id => {
                    if let Some(ended) = ended(*record) {
                        return ended;
                    }
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => break,
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

/// One run of a scheduled task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledRun {
    pub schedule_id: String,
    /// The schedule in the user's words.
    pub name: String,
    /// When the run was due, as the user's clock shows it.
    pub due_at: String,
    /// The run started more than five minutes after that.
    pub late: bool,
}

impl ScheduledTask {
    /// The work `run` starts: the saved task, executed rather than planned and told that no one
    /// is there, under the authority it was saved with. Its news is paired with arguments that
    /// say it is the schedule's run, when that was due and whether it started late.
    pub fn work(&self, run: &ScheduledRun) -> Result<Work, WorkError> {
        let goal = self.goal.as_ref().map(|goal| GoalRun {
            goal,
            number: 1,
            previous: None,
        });
        self.work_with(run, goal.as_ref())
    }

    /// The work of `run`, for a goal run `goal` of it: the goal's objective with its completion
    /// contract, below the last run's report when there is one, which is the run's data. Its
    /// arguments name the goal and which run it is.
    fn work_with(&self, run: &ScheduledRun, goal: Option<&GoalRun<'_>>) -> Result<Work, WorkError> {
        let conversation = ThreadId::from_string(&self.conversation_id).map_err(|_| {
            WorkError::Invalid(format!(
                "the task's conversation `{}` is not a conversation id",
                self.conversation_id
            ))
        })?;
        let mut arguments = json!({
            "instruction": self.instruction,
            "executor": self.executor,
        });
        if let Some(app) = &self.app {
            arguments["app"] = json!(app);
        }
        if let Some(browser) = &self.browser {
            arguments["browser"] = json!(browser);
        }
        if !self.attachments.is_empty() {
            arguments["attachments"] = json!(self.attachments);
        }
        arguments["schedule"] = json!({
            "id": run.schedule_id,
            "name": run.name,
            "due_at": run.due_at,
            "late": run.late,
        });
        let task = match goal {
            Some(goal) => {
                arguments["schedule"]["goal"] = json!(goal.goal.id);
                arguments["schedule"]["run"] = json!(goal.number);
                let objective = with_contract(self.instruction.trim(), Some(&goal.goal.contract));
                match goal.previous {
                    Some(report) => format!(
                        "## {PREVIOUS_RUN_HEADING}\n{PREVIOUS_RUN_INTRO}\n\n```\n{report}\n```\n\n\
                         {objective}"
                    ),
                    None => objective,
                }
            }
            None => self.instruction.clone(),
        };
        Ok(Work {
            executor: self.executor.clone(),
            instruction: format!("{task}\n\n{UNATTENDED_RUN}"),
            app: self.app.clone(),
            browser: self.browser.clone(),
            cwd: self.cwd.clone(),
            attachments: self.attachments.clone(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: self.authority,
            conversation,
            call_id: None,
            call_arguments: arguments.to_string(),
        })
    }
}

impl ScheduledTask {
    /// Starts `run` as background work outside any turn, with the data folder's settings `config`;
    /// the id of the work. A goal's run carries its contract and its last run's report, and is
    /// judged once it ends; while an earlier run of the goal still works, this one starts nothing
    /// and answers that run's id.
    pub async fn start(
        &self,
        threads: &ThreadManager,
        config: &Config,
        run: &ScheduledRun,
    ) -> Result<String, WorkError> {
        let Some(goal) = &self.goal else {
            return start_work(threads, config, self.work(run)?)
                .await
                .map(|record| record.id);
        };
        let manager = manager(
            config.codex_home.as_path(),
            config.executor_adapters_dir.as_deref(),
        );
        let records = manager
            .list()
            .map_err(|error| WorkError::Failed(error.to_string()))?;
        let runs = GoalRuns::of(&records, &run.schedule_id, &goal.id);
        if let Some(working) = runs.working {
            tracing::info!(
                "schedule {}'s goal still works in {working}: no new run starts",
                run.schedule_id
            );
            return Ok(working);
        }
        let number = runs.count.saturating_add(1);
        let work = self.work_with(
            run,
            Some(&GoalRun {
                goal,
                number,
                previous: runs.last_report.as_deref(),
            }),
        )?;
        let host = host_outside_a_turn(threads, config, work.conversation).await;
        let judge: Arc<dyn GoalJudge> = Arc::new(
            GoalJudgeAgent::new(host.agent_control.clone(), work.conversation, &host.config)
                .for_schedule(run.schedule_id.clone()),
        );
        // Listening before the run starts, so its end is heard however soon it comes.
        let events = manager.subscribe();
        let record = start(host, work).await?;
        let end = GoalRunEnd {
            codex_home: config.codex_home.as_path().to_path_buf(),
            schedule_id: run.schedule_id.clone(),
            goal: goal.clone(),
            objective: self.instruction.trim().to_string(),
            number,
            delegation_id: record.id.clone(),
        };
        tokio::spawn(end.after(manager, events, judge));
        Ok(record.id)
    }
}

/// What a delegation from `turn` may do without asking: full access when the user gave JT full
/// access; otherwise its requests come to JT, which refuses them when its policy never asks and
/// has them reviewed first when the conversation has the approvals reviewer.
pub(crate) fn authority(turn: &TurnContext) -> Authority {
    authority_of(
        &turn.sandbox_policy(),
        turn.approval_policy(),
        approvals_reviewer::routes_to_reviewer(
            turn.approval_policy(),
            turn.config.approvals_reviewer,
        ),
    )
}

/// The authority a conversation with `sandbox` and `approval` gives its delegations; `reviewed`
/// when its approvals go to the reviewer. A read-only conversation's work never starts in a mode
/// that writes, whoever decides its requests.
fn authority_of(sandbox: &SandboxPolicy, approval: AskForApproval, reviewed: bool) -> Authority {
    if matches!(sandbox, SandboxPolicy::DangerFullAccess) {
        Authority::FullAccess
    } else if approval == AskForApproval::Never {
        Authority::RefuseAll
    } else if matches!(sandbox, SandboxPolicy::ReadOnly { .. }) {
        Authority::ReadOnly
    } else if reviewed {
        Authority::Reviewed
    } else {
        Authority::AskUser
    }
}

/// Why an executor's command goes to the user when its conversation does not use the reviewer.
const REVIEWER_LEFT: &str = "This conversation's approvals are the user's, not the reviewer's";

/// The approvals reviewer for the delegations `session`'s conversation makes; it holds the
/// session weakly, so a closed conversation's requests go to the user, as do those of a
/// conversation that no longer uses the reviewer.
pub(crate) fn reviewer(session: &Arc<Session>) -> PermissionReviewer {
    let session = Arc::downgrade(session);
    Arc::new(move |permission: CommandPermission| {
        let session = session.clone();
        Box::pin(async move {
            let Some(session) = session.upgrade() else {
                return PermissionVerdict::Ask(
                    "The approvals reviewer's conversation is closed".to_string(),
                );
            };
            let turn = match session.new_default_turn().await {
                Ok(turn) => Arc::new(turn),
                Err(error) => {
                    return PermissionVerdict::Ask(format!(
                        "The approvals reviewer could not start: {error}"
                    ));
                }
            };
            // The user may have left the mode that hands approvals to the reviewer.
            if !approvals_reviewer::routes_to_reviewer(
                turn.approval_policy(),
                turn.config.approvals_reviewer,
            ) {
                return PermissionVerdict::Ask(REVIEWER_LEFT.to_string());
            }
            let who = codex_executor::executor(&permission.executor)
                .map_or(permission.executor.as_str(), |executor| executor.name);
            let review = CommandReview {
                command: permission.command,
                cwd: permission.cwd.display().to_string(),
                justification: permission.title,
                reason: Some(format!("{who} asks to run this command")),
                escalated: false,
                additional_permissions: None,
            };
            let verdict = approvals_reviewer::review_command(&session, &turn, &review).await;
            match approvals_reviewer::outcome(&session, verdict) {
                approvals_reviewer::Outcome::Allow => PermissionVerdict::Allow,
                approvals_reviewer::Outcome::Deny(_) => PermissionVerdict::Deny,
                approvals_reviewer::Outcome::Ask(note) => PermissionVerdict::Ask(note),
            }
        })
    })
}

/// Claude Code's Boolean flags selecting a cloud provider instead of an Anthropic sign-in.
const CLAUDE_CODE_CLOUD_PROVIDER_VARIABLES: [&str; 3] = [
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];
/// The credentials Claude Code takes from its environment; one already set stays.
const CLAUDE_CODE_SIGN_IN_VARIABLES: [&str; 3] = [
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// The environment `executor` starts in: the user's, read through `shell`, with the sign-in JT
/// holds for it.
pub async fn executor_env(
    codex_home: &Path,
    executor: &str,
    shell: &Shell,
) -> BTreeMap<String, String> {
    with_executor_sign_in(codex_home, executor, executor_environment(shell).await)
}

/// `env` with Claude Code's sign-in from the Anthropic credential the user saved in JT, when
/// the environment gives Claude Code none: a subscription token, which JT's own requests never
/// use, as `CLAUDE_CODE_OAUTH_TOKEN`, else an API key as `ANTHROPIC_API_KEY`. The user's own
/// Claude Code login is never copied: its refresh token rotates, and a second holder would sign
/// one of the two out.
pub(crate) fn with_executor_sign_in(
    codex_home: &Path,
    executor: &str,
    mut env: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    if codex_executor::executor(executor).map(|definition| definition.id)
        != Some(CLAUDE_CODE_EXECUTOR_ID)
        || CLAUDE_CODE_CLOUD_PROVIDER_VARIABLES.iter().any(|variable| {
            env.get(*variable).is_some_and(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        })
        || CLAUDE_CODE_SIGN_IN_VARIABLES
            .iter()
            .any(|variable| env.get(*variable).is_some_and(|value| !value.is_empty()))
    {
        return env;
    }
    let store = ProfileStore::new(codex_home);
    let now = now_ms();
    let Ok((order, profiles)) = store.order(ANTHROPIC_PROVIDER_ID, None, None, now) else {
        return env;
    };
    let subscription = profiles
        .profiles
        .values()
        .find_map(|credential| match credential {
            ProfileCredential::Token {
                provider,
                token,
                expires,
                ..
            } if provider == ANTHROPIC_PROVIDER_ID
                && is_claude_subscription_token(token)
                && expires.is_none_or(|expires| expires > now) =>
            {
                Some(token.clone())
            }
            _ => None,
        });
    if let Some(token) = subscription {
        env.insert("CLAUDE_CODE_OAUTH_TOKEN".to_string(), token);
    } else if let Some(key) = order
        .iter()
        .find_map(|id| match profiles.profiles.get(id)? {
            ProfileCredential::ApiKey { key, .. } => Some(key.clone()),
            ProfileCredential::Token { .. } | ProfileCredential::OAuth { .. } => None,
        })
    {
        env.insert("ANTHROPIC_API_KEY".to_string(), key);
    }
    env
}

/// The variables macOS gives every process of the user's session, which a terminal's shell
/// starts from; the rest of JT's environment is JT's own (its data folder as `CODEX_HOME`, the
/// keys in its `.env`), not the user's.
const SESSION_VARIABLES: [&str; 9] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "SSH_AUTH_SOCK",
    "__CF_USER_TEXT_ENCODING",
];
/// Printed before the shell's environment, so what the user's startup files print is left out.
const ENVIRONMENT_MARKER: &[u8] = b"\0JT-ENVIRONMENT\0";

/// The search path of an environment the user's shell could not give: the system's tools and
/// Homebrew's.
const STANDARD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// How long a failed or slow read of the user's shell stands before the shell is asked again.
const FAILED_READ_KEPT: Duration = Duration::from_secs(60);

/// What JT knows of the user's environment: the one their shell reported, or when it last
/// failed to.
#[derive(Default)]
struct EnvironmentCache {
    reported: Option<BTreeMap<String, String>>,
    failed_at: Option<tokio::time::Instant>,
}

/// The environment an executor runs in: the one the user's shell gives their commands in a
/// terminal, so an executor finds the user's tools, home and sign-in as their commands do.
/// When the shell cannot say, a minimal one, never JT's own; the shell is asked again a minute
/// later.
pub(crate) async fn executor_environment(shell: &Shell) -> BTreeMap<String, String> {
    static USER_ENVIRONMENT: tokio::sync::Mutex<EnvironmentCache> =
        tokio::sync::Mutex::const_new(EnvironmentCache {
            reported: None,
            failed_at: None,
        });
    environment_from(&USER_ENVIRONMENT, || user_environment(shell)).await
}

/// The environment `probe` reports, kept in `cache` once it reports one. A failure is
/// kept for `FAILED_READ_KEPT`, during which the work gets `fallback_environment` at once; one
/// probe runs at a time, so delegations started together wait for the same one.
#[expect(
    clippy::await_holding_invalid_type,
    reason = "delegations started together share one read of the shell rather than each waiting"
)]
async fn environment_from<Probe, Reported>(
    cache: &tokio::sync::Mutex<EnvironmentCache>,
    probe: Probe,
) -> BTreeMap<String, String>
where
    Probe: FnOnce() -> Reported,
    Reported: std::future::Future<Output = Option<BTreeMap<String, String>>>,
{
    let mut cache = cache.lock().await;
    if let Some(env) = &cache.reported {
        return env.clone();
    }
    if cache
        .failed_at
        .is_some_and(|failed| failed.elapsed() < FAILED_READ_KEPT)
    {
        return fallback_environment();
    }
    match probe().await {
        Some(env) => {
            cache.reported = Some(env.clone());
            env
        }
        None => {
            cache.failed_at = Some(tokio::time::Instant::now());
            fallback_environment()
        }
    }
}

/// An executor's environment when the user's shell cannot say: the session's own variables, as
/// the shell's probe starts with, and the standard search path. Nothing of JT's own environment,
/// which holds the keys of JT's `.env`.
fn fallback_environment() -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = SESSION_VARIABLES
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    env.insert("PATH".to_string(), STANDARD_PATH.to_string());
    env
}

/// The variables of `env -0`'s output after the marker.
fn parse_environment(output: &[u8]) -> Option<BTreeMap<String, String>> {
    let start = output
        .windows(ENVIRONMENT_MARKER.len())
        .position(|window| window == ENVIRONMENT_MARKER)?
        + ENVIRONMENT_MARKER.len();
    let env: BTreeMap<String, String> = output[start..]
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let entry = String::from_utf8_lossy(entry);
            let (name, value) = entry.split_once('=')?;
            (!name.is_empty()).then(|| (name.to_string(), value.to_string()))
        })
        .collect();
    env.contains_key("PATH").then_some(env)
}

/// What the user's shell, started interactive and login as a terminal starts it, exports.
async fn user_environment(shell: &Shell) -> Option<BTreeMap<String, String>> {
    let script = "printf '\\0JT-ENVIRONMENT\\0'; command env -0";
    let args = match shell.shell_type {
        ShellType::Zsh | ShellType::Bash | ShellType::Sh => vec![
            shell.shell_path.to_string_lossy().to_string(),
            "-ilc".to_string(),
            script.to_string(),
        ],
        ShellType::PowerShell | ShellType::Cmd => return None,
    };
    let (program, args) = args.split_first()?;
    let output = tokio::time::timeout(
        SHELL_TIMEOUT,
        tokio::process::Command::new(program)
            .args(args)
            .env_clear()
            .envs(
                SESSION_VARIABLES
                    .iter()
                    .filter_map(|name| Some((*name, std::env::var_os(name)?))),
            )
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match output {
        Ok(Ok(output)) if output.status.success() => {
            let env = parse_environment(&output.stdout);
            if env.is_none() {
                warn!("the user's shell did not report its environment");
            }
            env
        }
        Ok(Ok(output)) => {
            warn!(
                "the user's shell did not report its environment: {}",
                output.status
            );
            None
        }
        Ok(Err(error)) => {
            warn!("the user's shell did not start: {error}");
            None
        }
        Err(_) => {
            warn!("the user's shell took too long to report its environment");
            None
        }
    }
}

#[cfg(test)]
#[path = "executors_tests.rs"]
mod tests;
