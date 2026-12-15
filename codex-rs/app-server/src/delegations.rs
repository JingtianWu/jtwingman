//! The data folder's delegations for clients: listed on request, and each change sent as it
//! happens, so the HUD shows the work JT handed to executors.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_app_server_protocol::Delegation;
use codex_app_server_protocol::DelegationAction;
use codex_app_server_protocol::DelegationActionOutcome;
use codex_app_server_protocol::DelegationControlAction;
use codex_app_server_protocol::DelegationControlParams;
use codex_app_server_protocol::DelegationControlResponse;
use codex_app_server_protocol::DelegationDraft;
use codex_app_server_protocol::DelegationDraftField;
use codex_app_server_protocol::DelegationGoal;
use codex_app_server_protocol::DelegationHolder;
use codex_app_server_protocol::DelegationListParams;
use codex_app_server_protocol::DelegationListResponse;
use codex_app_server_protocol::DelegationOptionKind;
use codex_app_server_protocol::DelegationPlanStep;
use codex_app_server_protocol::DelegationReadParams;
use codex_app_server_protocol::DelegationReadResponse;
use codex_app_server_protocol::DelegationRequest;
use codex_app_server_protocol::DelegationRequestOption;
use codex_app_server_protocol::DelegationRespondParams;
use codex_app_server_protocol::DelegationRespondResponse;
use codex_app_server_protocol::DelegationStatus;
use codex_app_server_protocol::DelegationStepState;
use codex_app_server_protocol::DelegationUpdatedNotification;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::ThreadGoalStatus;
use codex_core::Click;
use codex_core::ThreadManager;
use codex_core::config::Config;
use codex_executor::ActionOutcome;
use codex_executor::DRAFT_CHANGED;
use codex_executor::DelegationError;
use codex_executor::DelegationEvent;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus as RecordStatus;
use codex_executor::ExecutorManager;
use codex_executor::GoalStatus;
use codex_executor::Holder;
use codex_executor::InteractionOption;
use codex_executor::RaiseRequest;
use codex_executor::StepState;
use codex_executor::UserControl;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;
use tokio_util::task::AbortOnDropHandle;

use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::OutgoingMessageSender;
use crate::user_authority::Authority;
use crate::user_authority::refusal;

/// How often an executor's new words are sent while its work runs.
const WORDS_INTERVAL: Duration = Duration::from_secs(1);
/// A page when the client names no size.
const DEFAULT_PAGE: usize = 50;
/// A page of a task's actions when the client names no size.
const DEFAULT_ACTIONS: usize = 100;

pub(crate) struct Delegations {
    manager: ExecutorManager,
    /// The data folder's settings: its sign-ins an executor taken up again starts with, and the
    /// settings a background agent's new run works with.
    config: Config,
    /// The conversations, whose background agents' tasks a retry runs again.
    threads: Arc<ThreadManager>,
    _forwarder: AbortOnDropHandle<()>,
}

impl Delegations {
    /// The data folder's delegations, whose changes go to every client.
    pub(crate) fn new(
        config: &Config,
        outgoing: Arc<OutgoingMessageSender>,
        threads: Arc<ThreadManager>,
    ) -> Self {
        let manager = codex_core::executor_manager(
            config.codex_home.as_path(),
            config.executor_adapters_dir.as_deref(),
        );
        manager.set_raiser(raiser(
            config.codex_home.to_path_buf(),
            config.codex_self_exe.clone(),
            Arc::clone(&threads),
        ));
        let events = manager.subscribe();
        let forwarder =
            AbortOnDropHandle::new(tokio::spawn(forward(manager.clone(), events, outgoing)));
        Self {
            manager,
            config: config.clone(),
            threads,
            _forwarder: forwarder,
        }
    }

    pub(crate) fn list(
        &self,
        params: DelegationListParams,
    ) -> Result<DelegationListResponse, JSONRPCErrorError> {
        list(&self.manager, params)
    }

    /// The user's control of their background work, from the HUD.
    pub(crate) async fn control(
        &self,
        params: DelegationControlParams,
        authority: Authority,
    ) -> Result<DelegationControlResponse, JSONRPCErrorError> {
        let control = match params.action {
            DelegationControlAction::Pause => UserControl::Pause,
            DelegationControlAction::Resume => UserControl::Resume,
            DelegationControlAction::Stop => UserControl::Stop,
            DelegationControlAction::Retry => UserControl::Retry,
            DelegationControlAction::Take => UserControl::Take,
            DelegationControlAction::Release => UserControl::Release,
        };
        // Voice stops at the click; the control itself can take a while.
        self.clicked(authority, /*click*/ None).await;
        let id = params.id.clone();
        let response = self.apply_control(params, control).await?;
        if let Ok(record) = self.manager.get(&id) {
            self.clicked(authority, Some(Click::controlled(&record, control)))
                .await;
        }
        Ok(response)
    }

    /// Voice stops for the user's click, and learns of it when its outcome is known. What another
    /// client does is no click of theirs.
    async fn clicked(&self, authority: Authority, click: Option<Click>) {
        if authority == Authority::User {
            codex_core::user_clicked(self.config.codex_home.as_path(), click.as_ref()).await;
        }
    }

    async fn apply_control(
        &self,
        params: DelegationControlParams,
        control: UserControl,
    ) -> Result<DelegationControlResponse, JSONRPCErrorError> {
        let DelegationControlParams {
            id,
            action: _,
            expected_status,
        } = params;
        let expected = record_status(expected_status);
        // A background agent's task runs again in a new worker thread of JT's own.
        if control == UserControl::Retry {
            let record = self.manager.get(&id).map_err(|error| refused(&id, error))?;
            if codex_executor::executor(&record.executor)
                .is_some_and(|definition| definition.in_process)
            {
                // A failed run reads failed to the user and idle on its record.
                let expected = if expected_status == DelegationStatus::Failed
                    && codex_executor::failed_run(&record)
                {
                    RecordStatus::Idle
                } else {
                    expected
                };
                let record = codex_core::retry_work(&self.threads, &self.config, &id, expected)
                    .await
                    .map_err(|error| match error {
                        codex_core::WorkError::Invalid(message)
                        | codex_core::WorkError::Refused(message) => invalid_request(message),
                        codex_core::WorkError::Failed(message) => internal_error(message),
                    })?;
                return Ok(DelegationControlResponse {
                    delegation: delegation(&record),
                });
            }
        }
        // A coding agent's retry is new work: held while everything is paused, under the
        // admission new starts take, so a pause cannot miss it.
        let _admission = match control {
            UserControl::Retry => Some(
                codex_core::admit_work(self.config.codex_home.as_path())
                    .await
                    .map_err(|error| match error {
                        codex_core::WorkError::Invalid(message)
                        | codex_core::WorkError::Refused(message) => invalid_request(message),
                        codex_core::WorkError::Failed(message) => internal_error(message),
                    })?,
            ),
            UserControl::Pause
            | UserControl::Resume
            | UserControl::Stop
            | UserControl::Take
            | UserControl::Release => None,
        };
        // Resuming or retrying can start the executor again, in the user's environment.
        let env = match control {
            UserControl::Resume | UserControl::Retry => {
                let executor = self
                    .manager
                    .get(&id)
                    .map_err(|error| refused(&id, error))?
                    .executor;
                codex_core::executor_env(
                    self.config.codex_home.as_path(),
                    &executor,
                    &codex_core::shell::default_user_shell(),
                )
                .await
            }
            UserControl::Pause | UserControl::Stop | UserControl::Take | UserControl::Release => {
                BTreeMap::new()
            }
        };
        // A goal JT drives goes on judged by its conversation's judge.
        if matches!(control, UserControl::Resume | UserControl::Retry) {
            codex_core::supply_goal_judge(&self.threads, &self.config, &id).await;
        }
        let record = self
            .manager
            .control(&id, control, expected, &env)
            .await
            .map_err(|error| refused(&id, error))?;
        Ok(DelegationControlResponse {
            delegation: delegation(&record),
        })
    }

    /// The user's answer to a request their background work waits on, from a client acting with
    /// `authority`.
    pub(crate) async fn respond(
        &self,
        params: DelegationRespondParams,
        authority: Authority,
    ) -> Result<DelegationRespondResponse, JSONRPCErrorError> {
        let click = self
            .manager
            .get(&params.id)
            .ok()
            .and_then(|work| Click::answered(&work, &params.request_id, &params.option_id));
        let response = respond(&self.manager, params, authority);
        self.clicked(authority, click.filter(|_| response.is_ok()))
            .await;
        response
    }

    pub(crate) fn read(
        &self,
        params: DelegationReadParams,
    ) -> Result<DelegationReadResponse, JSONRPCErrorError> {
        read(&self.manager, params)
    }

    /// The backend is stopping: the work it runs reads interrupted, not failed, once its
    /// executors close.
    pub(crate) fn shutdown(&self) {
        self.manager.shutdown();
    }
}

/// The work's state as the user sees it: a failed run of JT's own agents reads failed.
fn shown_status(record: &DelegationRecord) -> DelegationStatus {
    if codex_executor::failed_run(record) {
        DelegationStatus::Failed
    } else {
        status(record.status)
    }
}

fn status(status: RecordStatus) -> DelegationStatus {
    match status {
        RecordStatus::Starting => DelegationStatus::Starting,
        RecordStatus::Running => DelegationStatus::Running,
        RecordStatus::Waiting => DelegationStatus::Waiting,
        RecordStatus::Paused => DelegationStatus::Paused,
        RecordStatus::Interrupted => DelegationStatus::Interrupted,
        RecordStatus::Idle => DelegationStatus::Idle,
        RecordStatus::Stopped => DelegationStatus::Stopped,
        RecordStatus::Failed => DelegationStatus::Failed,
    }
}

/// Work in progress: what JT does now, and what waits for the user to resume it.
fn record_status(status: DelegationStatus) -> RecordStatus {
    match status {
        DelegationStatus::Starting => RecordStatus::Starting,
        DelegationStatus::Running => RecordStatus::Running,
        DelegationStatus::Waiting => RecordStatus::Waiting,
        DelegationStatus::Paused => RecordStatus::Paused,
        DelegationStatus::Interrupted => RecordStatus::Interrupted,
        DelegationStatus::Idle => RecordStatus::Idle,
        DelegationStatus::Stopped => RecordStatus::Stopped,
        DelegationStatus::Failed => RecordStatus::Failed,
    }
}

/// Answers request `request_id` of delegation `id` with the option whose handle is `option_id`,
/// through the same path as every other answer: only an offered option of a request still
/// waiting, and a repeat only of the answer already given.
///
/// An answer to a draft names the version the user saw by its hash, and one that names another is
/// refused. An answer that allows something, or names a draft, is the user's own act and taken only
/// from a connection that acts for them; any client may decline.
pub(crate) fn respond(
    manager: &ExecutorManager,
    params: DelegationRespondParams,
    authority: Authority,
) -> Result<DelegationRespondResponse, JSONRPCErrorError> {
    let DelegationRespondParams {
        id,
        request_id,
        option_id,
        draft_hash,
    } = params;
    let record = manager.get(&id).map_err(|error| refused(&id, error))?;
    let waiting = record
        .pending
        .iter()
        .find(|interaction| interaction.id == request_id);
    if authority == Authority::Client {
        let declines = waiting.is_some_and(|waiting| {
            waiting
                .options
                .iter()
                .enumerate()
                .any(|(position, option)| {
                    ExecutorManager::option_handle(position) == option_id
                        && matches!(option.kind.as_str(), "reject_once" | "reject_always")
                })
        });
        if draft_hash.is_some() || !declines {
            return Err(invalid_request(refusal("answer this")));
        }
    }
    // A request no longer waiting is refused below, with why.
    if let Some(hash) = &draft_hash
        && let Some(waiting) = waiting
        && waiting.draft.as_ref().map(|draft| &draft.hash) != Some(hash)
    {
        return Err(invalid_request(DRAFT_CHANGED));
    }
    let record = manager
        .respond(&id, &request_id, &option_id, draft_hash.as_deref())
        .map_err(|error| refused(&id, error))?;
    Ok(DelegationRespondResponse {
        delegation: delegation(&record),
    })
}

/// What a client hears when the runtime declines its request: an unknown delegation or a refusal
/// is the client's to correct.
fn refused(id: &str, error: DelegationError) -> JSONRPCErrorError {
    match error {
        DelegationError::Unknown(_) => invalid_request(format!("no delegation {id}")),
        DelegationError::Refused(message) => invalid_request(message),
        error => internal_error(format!("failed to change delegation {id}: {error}")),
    }
}

/// Brings forward the window of a task the user takes control of: a `browser_use` task's own
/// tab, found by its worker thread, and a `computer_use` task's app, by its bundle id, which an
/// app named otherwise is resolved to through the task's desktop driver.
fn raiser(
    codex_home: PathBuf,
    self_exe: Option<PathBuf>,
    threads: Arc<ThreadManager>,
) -> codex_executor::Raiser {
    Arc::new(move |request: RaiseRequest| {
        let codex_home = codex_home.clone();
        let self_exe = self_exe.clone();
        let threads = Arc::clone(&threads);
        Box::pin(async move {
            match request.executor.as_str() {
                codex_executor::BROWSER_USE_EXECUTOR_ID => {
                    let session = request
                        .session_id
                        .ok_or_else(|| "the task has no browser session yet".to_string())?;
                    codex_browser_extension::focus_tab(codex_home.as_path(), &session)
                        .await
                        .map(drop)
                        .map_err(|error| error.to_string())
                }
                codex_executor::COMPUTER_USE_EXECUTOR_ID => {
                    let app = request
                        .app
                        .ok_or_else(|| "the task names no app".to_string())?;
                    let apps = match request.session_id {
                        Some(session) => driver_apps(&threads, &session).await,
                        None => None,
                    };
                    let bundle_id = app_to_activate(&app, apps.as_ref())
                        .ok_or_else(|| format!("no app {app} is known to bring forward"))?;
                    codex_desktop_extension::activate_app(self_exe.as_deref(), &bundle_id).await
                }
                _ => Ok(()),
            }
        })
    })
}

/// The driver's list of apps, as the `computer_use` task's worker thread `session` reaches it
/// (A7's `list_apps`); none when the task or its driver cannot say.
async fn driver_apps(threads: &ThreadManager, session: &str) -> Option<serde_json::Value> {
    let thread = threads
        .get_computer_use_thread(codex_protocol::ThreadId::from_string(session).ok()?)
        .await
        .ok()?;
    let result = thread
        .call_mcp_tool(
            codex_cua_extension::SERVER_NAME,
            "list_apps",
            Some(serde_json::json!({})),
            /*meta*/ None,
        )
        .await
        .ok()?;
    if result.is_error == Some(true) {
        return None;
    }
    result.structured_content
}

/// The bundle id to bring forward for a task's `app`: the driver's app of that name or id, as
/// A7's app scope resolves it, else `app` itself when it is a bundle id; `None` when neither.
fn app_to_activate(app: &str, apps: Option<&serde_json::Value>) -> Option<String> {
    apps.and_then(|apps| codex_core::app_bundle_id(apps, app))
        .or_else(|| is_bundle_id(app).then(|| app.to_string()))
}

/// A bundle id such as `com.apple.TextEdit`; an app's display name is not one.
fn is_bundle_id(app: &str) -> bool {
    app.contains('.')
        && !app.contains(char::is_whitespace)
        && app
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-'))
}

fn is_open(status: RecordStatus) -> bool {
    status.is_working() || matches!(status, RecordStatus::Paused | RecordStatus::Interrupted)
}

pub(crate) fn delegation(record: &DelegationRecord) -> Delegation {
    Delegation {
        id: record.id.clone(),
        executor: record.executor.clone(),
        thread_id: record.conversation_id.clone(),
        instruction: record.instruction.clone(),
        status: shown_status(record),
        last_message: record.last_message.clone(),
        last_error: record.last_error.clone(),
        waiting_for: record
            .pending
            .iter()
            .map(|interaction| DelegationRequest {
                id: interaction.id.clone(),
                title: interaction
                    .title
                    .clone()
                    .unwrap_or_else(|| "an action".to_string()),
                options: interaction
                    .options
                    .iter()
                    .enumerate()
                    .map(|(position, option)| request_option(position, option))
                    .collect(),
            })
            .collect(),
        waiting_draft: waiting_draft(record),
        holder: match record.holder {
            Holder::Agent => DelegationHolder::Agent,
            Holder::User => DelegationHolder::User,
        },
        resume_observation_required: record.resume_observation_required,
        goal: goal(record),
        created_at: record.created_at / 1000,
        updated_at: record.updated_at / 1000,
    }
}

/// Option `option` at `position` of a waiting request, by JT's handle: the executor's own id
/// stays with JT.
fn request_option(position: usize, option: &InteractionOption) -> DelegationRequestOption {
    DelegationRequestOption {
        id: ExecutorManager::option_handle(position),
        name: option.name.clone(),
        kind: match option.kind.as_str() {
            "allow_once" => DelegationOptionKind::AllowOnce,
            "allow_always" => DelegationOptionKind::AllowAlways,
            "reject_once" => DelegationOptionKind::RejectOnce,
            "reject_always" => DelegationOptionKind::RejectAlways,
            _ => DelegationOptionKind::Other,
        },
    }
}

/// The work's goal as its executor last reported it, with what is left of its budget. A goal JT
/// drives has its turns and, while paused or blocked, why; its executor reports no tokens spent.
fn goal(record: &DelegationRecord) -> Option<DelegationGoal> {
    let goal = record.goal?;
    let driven = record.goal_loop;
    let tokens_used = driven.is_none().then_some(goal.tokens_used);
    Some(DelegationGoal {
        objective: record
            .goal_objective
            .clone()
            .unwrap_or_else(|| record.instruction.clone()),
        status: match goal.status {
            GoalStatus::Active => ThreadGoalStatus::Active,
            GoalStatus::Paused => ThreadGoalStatus::Paused,
            GoalStatus::Blocked => ThreadGoalStatus::Blocked,
            GoalStatus::UsageLimited => ThreadGoalStatus::UsageLimited,
            GoalStatus::BudgetLimited => ThreadGoalStatus::BudgetLimited,
            GoalStatus::Complete => ThreadGoalStatus::Complete,
        },
        token_budget: goal.token_budget,
        tokens_used,
        remaining_tokens: goal
            .token_budget
            .zip(tokens_used)
            .map(|(budget, used)| (budget - used).max(0)),
        turns_used: driven.map(|state| state.turns_used),
        max_turns: driven.map(|_| ExecutorManager::GOAL_MAX_TURNS),
        reason: driven
            .filter(|_| matches!(goal.status, GoalStatus::Paused | GoalStatus::Blocked))
            .and(record.last_error.clone()),
        time_used_seconds: goal.time_used_seconds,
        created_at: goal.created_at / 1000,
        updated_at: goal.updated_at / 1000,
    })
}

/// The oldest waiting draft, whole. A worker's confirmation blocks, so at most one waits.
fn waiting_draft(record: &DelegationRecord) -> Option<DelegationDraft> {
    let (request, draft) = record
        .pending
        .iter()
        .find_map(|interaction| Some((interaction, interaction.draft.as_ref()?)))?;
    Some(DelegationDraft {
        request_id: request.id.clone(),
        hash: draft.hash.clone(),
        kind: draft.kind.clone(),
        target: draft.target.clone(),
        fields: draft
            .fields
            .iter()
            .map(|field| DelegationDraftField {
                name: field.name.clone(),
                value: field.value.clone(),
            })
            .collect(),
        // Rounded down to the second, as the delegation's other times: never later than the
        // expiry the executor holds the answer to.
        expires_at: draft.expires_at.div_euclid(1000),
    })
}

pub(crate) fn list(
    manager: &ExecutorManager,
    params: DelegationListParams,
) -> Result<DelegationListResponse, JSONRPCErrorError> {
    let DelegationListParams {
        cursor,
        limit,
        open,
    } = params;
    let records = manager
        .list()
        .map_err(|error| internal_error(format!("failed to read delegations: {error}")))?;
    let anchor = cursor
        .as_deref()
        .map(|cursor| {
            let (updated_at, id) = cursor
                .split_once('|')
                .filter(|(_, id)| !id.is_empty())
                .ok_or_else(|| invalid_request(format!("invalid cursor: {cursor}")))?;
            let updated_at = updated_at
                .parse::<i64>()
                .map_err(|_| invalid_request(format!("invalid cursor: {cursor}")))?;
            Ok((updated_at, id))
        })
        .transpose()?;
    let mut records: Vec<DelegationRecord> = records
        .into_iter()
        .filter(|record| open != Some(true) || is_open(record.status))
        .filter(|record| {
            anchor.is_none_or(|anchor| (record.updated_at, record.id.as_str()) < anchor)
        })
        .collect();
    // Anchor to the last row's values: completed work can leave the open list between pages.
    records.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    let page = limit.map_or(DEFAULT_PAGE, |limit| limit.max(1) as usize);
    let end = page.min(records.len());
    Ok(DelegationListResponse {
        data: records[..end].iter().map(delegation).collect(),
        next_cursor: (end < records.len()).then(|| {
            let last = &records[end - 1];
            format!("{}|{}", last.updated_at, last.id)
        }),
    })
}

/// One delegation with what its executor reported doing: its plan, and a page of its actions.
pub(crate) fn read(
    manager: &ExecutorManager,
    params: DelegationReadParams,
) -> Result<DelegationReadResponse, JSONRPCErrorError> {
    let DelegationReadParams { id, cursor, limit } = params;
    let failed = |error: DelegationError| match error {
        DelegationError::Unknown(_) => invalid_request(format!("no delegation {id}")),
        error => internal_error(format!("failed to read delegation {id}: {error}")),
    };
    let start = cursor
        .as_deref()
        .map(|cursor| {
            cursor
                .parse::<usize>()
                .map_err(|_| invalid_request(format!("invalid cursor: {cursor}")))
        })
        .transpose()?
        .unwrap_or(0);
    let record = manager.get(&id).map_err(failed)?;
    let journal = manager.journal(&id).map_err(failed)?;
    let page = limit.map_or(DEFAULT_ACTIONS, |limit| limit.max(1) as usize);
    let end = start.saturating_add(page).min(journal.actions.len());
    Ok(DelegationReadResponse {
        delegation: delegation(&record),
        plan: journal
            .plan
            .into_iter()
            .map(|step| DelegationPlanStep {
                text: step.text,
                state: match step.state {
                    StepState::Pending => DelegationStepState::Pending,
                    StepState::Running => DelegationStepState::Running,
                    StepState::Done => DelegationStepState::Done,
                },
            })
            .collect(),
        actions: journal
            .actions
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .map(|action| DelegationAction {
                id: action.id.clone(),
                title: action.title.clone(),
                kind: action.kind.clone(),
                started_at: action.started_at / 1000,
                ended_at: action.ended_at.map(|ended| ended / 1000),
                outcome: match action.outcome {
                    ActionOutcome::Running => DelegationActionOutcome::Running,
                    ActionOutcome::Succeeded => DelegationActionOutcome::Succeeded,
                    ActionOutcome::Failed => DelegationActionOutcome::Failed,
                    ActionOutcome::Unknown => DelegationActionOutcome::Unknown,
                },
            })
            .collect(),
        next_cursor: (end < journal.actions.len()).then(|| end.to_string()),
    })
}

async fn send(outgoing: &OutgoingMessageSender, record: &DelegationRecord) {
    outgoing
        .send_server_notification(ServerNotification::DelegationUpdated(
            DelegationUpdatedNotification {
                delegation: delegation(record),
            },
        ))
        .await;
}

/// Sends each change of the runtime's delegations: a change of state at once, the executor's
/// words as they come but at most once per `WORDS_INTERVAL` for each delegation.
pub(crate) async fn forward(
    manager: ExecutorManager,
    mut events: broadcast::Receiver<DelegationEvent>,
    outgoing: Arc<OutgoingMessageSender>,
) {
    let mut talking: HashSet<String> = HashSet::new();
    let mut words = tokio::time::interval(WORDS_INTERVAL);
    words.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // When events were missed, the records changed since then are sent again.
    let mut sent_up_to = codex_executor::now_millis();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(DelegationEvent::Changed(record)) => {
                    talking.remove(&record.id);
                    sent_up_to = sent_up_to.max(record.updated_at);
                    send(&outgoing, &record).await;
                }
                Ok(DelegationEvent::Update { id, .. }) => {
                    talking.insert(id);
                }
                Err(RecvError::Lagged(_)) => {
                    let since = sent_up_to;
                    sent_up_to = codex_executor::now_millis();
                    match manager.list() {
                        Ok(records) => {
                            for record in records.iter().filter(|record| record.updated_at >= since) {
                                send(&outgoing, record).await;
                            }
                        }
                        Err(error) => tracing::warn!("could not read delegations: {error}"),
                    }
                }
                Err(RecvError::Closed) => break,
            },
            _ = words.tick(), if !talking.is_empty() => {
                for id in std::mem::take(&mut talking) {
                    if let Ok(record) = manager.get(&id) {
                        send(&outgoing, &record).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "delegations_tests.rs"]
mod tests;
