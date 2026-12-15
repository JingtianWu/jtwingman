//! `schedule`: JT's one tool for the user's schedules, which are reminders, tasks started as
//! background work, and watches. A new schedule is proposed first and kept only once the user has
//! agreed in their own words since it was put to them; the other actions list, change, pause,
//! resume and remove what the data folder's job book holds. A proposal left unanswered expires at
//! its first run time. Slow thinking has every action; fast thinking's copy proposes, keeps, lists
//! and changes, keeping each schedule's kind, and thinks deeper for the rest.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use codex_executor::BRIEFING_EXECUTOR_ID;
use codex_executor::BROWSER_USE_EXECUTOR_ID;
use codex_executor::CLAUDE_CODE_EXECUTOR_ID;
use codex_executor::CODEX_EXECUTOR_ID;
use codex_executor::COMPUTER_USE_EXECUTOR_ID;
use codex_executor::GEMINI_CLI_EXECUTOR_ID;
use codex_executor::GoalContract;
use codex_scheduler::Clock;
use codex_scheduler::Job;
use codex_scheduler::JobEdit;
use codex_scheduler::JobKind;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use codex_scheduler::ScheduleChange;
use codex_scheduler::ScheduleRequest;
use codex_scheduler::Summary;
use codex_scheduler::SystemClock;
use codex_scheduler::What;
use codex_scheduler::When;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use codex_watches::Watch;
use codex_watches::WatchChecks;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use tokio_util::task::AbortOnDropHandle;

use crate::ScheduledTask;
use crate::executor_notices::OpenRequest;
use crate::executor_notices::UserAnswers;
use crate::executors::ScheduledGoal;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const TOOL_NAME: &str = "schedule";
/// Every action, slow thinking's.
const ACTIONS: &[&str] = &[
    "create", "confirm", "list", "update", "pause", "resume", "remove",
];
/// Fast thinking's actions. Pausing, resuming and removing act at once, with no proposal put to
/// the user, so they take thinking deeper.
const FAST_ACTIONS: &[&str] = &["create", "confirm", "list", "update"];
/// The executors a scheduled task can start: `delegate`'s, and the briefing agent.
const EXECUTORS: [&str; 6] = [
    CODEX_EXECUTOR_ID,
    CLAUDE_CODE_EXECUTOR_ID,
    GEMINI_CLI_EXECUTOR_ID,
    COMPUTER_USE_EXECUTOR_ID,
    BROWSER_USE_EXECUTOR_ID,
    BRIEFING_EXECUTOR_ID,
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleArgs {
    action: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    when: Option<When>,
    #[serde(default)]
    reminder: Option<String>,
    #[serde(default)]
    task: Option<TaskArgs>,
    #[serde(default)]
    watch: Option<Value>,
    #[serde(default)]
    interval_minutes: Option<u32>,
    #[serde(default)]
    proposal_id: Option<String>,
    #[serde(default)]
    schedule_id: Option<String>,
}

/// A task to start at each run, as `delegate` takes one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskArgs {
    instruction: String,
    #[serde(default)]
    executor: Option<String>,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    browser: Option<String>,
    #[serde(default)]
    attachments: Vec<String>,
    /// `goal` when its runs work toward a goal until it is met.
    #[serde(default)]
    strategy: Option<String>,
    /// For a goal: what done means.
    #[serde(default)]
    contract: Option<GoalContract>,
}

/// The schedules this conversation proposed and has not kept yet, by proposal id.
#[derive(Default)]
struct Proposals {
    requests: Mutex<HashMap<String, Proposed<ScheduleRequest>>>,
    /// Proposed changes of what a kept schedule runs or when, by the schedule's id.
    changes: Mutex<HashMap<String, Proposed<(String, ScheduleChange)>>>,
    /// The latest proposals that lapsed unanswered at their first run time, at most
    /// [`LAPSED_KEPT`], so a later yes is told what happened.
    lapsed: Mutex<VecDeque<String>>,
}

/// How many lapsed proposal ids are remembered.
const LAPSED_KEPT: usize = 16;

impl Proposals {
    fn requests(&self) -> std::sync::MutexGuard<'_, HashMap<String, Proposed<ScheduleRequest>>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changes(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Proposed<(String, ScheduleChange)>>> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops the proposals whose first run time has come by `now_ms`: unanswered, they lapse.
    fn expire(&self, now_ms: i64) {
        let mut lapsed = Vec::new();
        self.requests().retain(|proposal_id, request| {
            let open = request.open_at(now_ms);
            if !open {
                lapsed.push(proposal_id.clone());
            }
            open
        });
        self.changes().retain(|proposal_id, change| {
            let open = change.open_at(now_ms);
            if !open {
                lapsed.push(proposal_id.clone());
            }
            open
        });
        for proposal_id in lapsed {
            self.remember_lapsed(proposal_id);
        }
    }

    /// The proposal `proposal_id` lapses at its first run time, if it is still open.
    fn lapse(&self, proposal_id: &str) {
        if self.remove(proposal_id) {
            self.remember_lapsed(proposal_id.to_string());
        }
    }

    fn remember_lapsed(&self, proposal_id: String) {
        let mut lapsed = self.lapsed.lock().unwrap_or_else(PoisonError::into_inner);
        if lapsed.len() == LAPSED_KEPT {
            lapsed.pop_front();
        }
        lapsed.push_back(proposal_id);
    }

    /// Whether the proposal `proposal_id` lapsed unanswered.
    fn has_lapsed(&self, proposal_id: &str) -> bool {
        self.lapsed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|lapsed| lapsed == proposal_id)
    }

    /// Drops the proposal `proposal_id`, a new schedule or a change; whether it was open.
    fn remove(&self, proposal_id: &str) -> bool {
        let request = self.requests().remove(proposal_id).is_some();
        request || self.changes().remove(proposal_id).is_some()
    }
}

/// A proposal put to the user: the user's words can answer it only while it is kept here, and
/// it is kept until its first run time at the latest.
struct Proposed<T> {
    proposal: T,
    /// When the schedule would first run as proposed; none when it runs at no set time.
    expires_at_ms: Option<i64>,
    _open: OpenRequest,
    _expiry: Option<AbortOnDropHandle<()>>,
}

impl<T> Proposed<T> {
    /// `proposal`, put to the user of `session` as `proposal_id` and kept among `proposals` until
    /// `expires_at_ms`, when a timer drops it if nothing has.
    fn put(
        session: &Session,
        proposals: &Arc<Proposals>,
        proposal_id: &str,
        proposal: T,
        expires_at_ms: Option<i64>,
    ) -> Self {
        Self {
            proposal,
            expires_at_ms,
            _open: UserAnswers::of(session).open_while(request_key(proposal_id)),
            _expiry: expires_at_ms.and_then(|at_ms| expiry(proposals, proposal_id, at_ms)),
        }
    }

    /// Whether it is still open at `now_ms`.
    fn open_at(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_none_or(|at_ms| now_ms < at_ms)
    }
}

/// A timer that drops the proposal `proposal_id` at `at_ms` by the system clock, so its key
/// leaves the open requests then even when nothing reads the proposals; none outside a runtime.
/// The proposals are also expired whenever they are read, for a timer that wakes late.
fn expiry(
    proposals: &Arc<Proposals>,
    proposal_id: &str,
    at_ms: i64,
) -> Option<AbortOnDropHandle<()>> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    let wait = Duration::from_millis(
        u64::try_from(at_ms.saturating_sub(SystemClock.now_ms())).unwrap_or_default(),
    );
    let proposals = Arc::downgrade(proposals);
    let proposal_id = proposal_id.to_string();
    Some(AbortOnDropHandle::new(runtime.spawn(async move {
        tokio::time::sleep(wait).await;
        if let Some(proposals) = proposals.upgrade() {
            proposals.lapse(&proposal_id);
        }
    })))
}

/// When `job` would first run with `edit` kept, as the job book works it out: from now on the
/// edit's new schedule, or on its own. None while it is paused, when it runs at no set time.
fn first_run_changed(job: &Job, edit: &JobEdit, now_ms: i64) -> Option<i64> {
    if !job.enabled {
        return None;
    }
    let schedule = match (&edit.schedule, &job.schedule) {
        // The same interval given again keeps the job's anchor.
        (
            Some(Schedule::Every {
                every_ms,
                anchor_ms: None,
            }),
            Schedule::Every {
                every_ms: kept_ms, ..
            },
        ) if every_ms == kept_ms => &job.schedule,
        (Some(schedule), _) => schedule,
        (None, schedule) => schedule,
    };
    codex_scheduler::next_run_at(schedule, now_ms)
}

/// The kind of schedule `what` makes.
fn kind_of(what: &What) -> JobKind {
    match what {
        What::Reminder { .. } => JobKind::Reminder,
        What::Task { .. } => JobKind::Task,
        What::Watch { .. } => JobKind::Watch,
    }
}

/// A kind's name, as a list of schedules gives it.
fn kind_name(kind: JobKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|name| name.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The key a proposal is put to the user under.
fn request_key(proposal_id: &str) -> String {
    format!("schedule:{proposal_id}")
}

/// A schedule, or a change of a kept one, proposed in this conversation and not kept yet;
/// `confirm` with its id keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenProposal {
    pub(crate) proposal_id: String,
    /// The kept schedule it changes, for a proposed change.
    pub(crate) schedule_id: Option<String>,
    /// The schedule's name, or the new name a change gives it.
    pub(crate) name: Option<String>,
}

impl OpenProposal {
    /// The key the user's answers to it are bound under.
    pub(crate) fn key(&self) -> String {
        request_key(&self.proposal_id)
    }
}

fn required<'a>(
    value: &'a Option<String>,
    name: &str,
    action: &str,
) -> Result<&'a str, FunctionCallError> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid_arguments(format!("{action} needs {name}")))
}

/// The tool with every action, or fast thinking's copy with its own.
pub(crate) fn spec(fast: bool) -> ToolSpec {
    let actions = if fast { FAST_ACTIONS } else { ACTIONS };
    let string = |description: &str| JsonSchema::string(Some(description.to_string()));
    let when = JsonSchema::object(
        BTreeMap::from([
            (
                "kind".to_string(),
                JsonSchema::string_enum(
                    vec![json!("at"), json!("in"), json!("every"), json!("cron")],
                    Some(
                        "at: once, at a local date and time; in: once, after a duration; every: \
                         again and again, a duration apart; cron: a cron expression."
                            .to_string(),
                    ),
                ),
            ),
            (
                "at".to_string(),
                string(
                    "For at: the date and time as the user's clock shows it, with no offset, \
                     such as 2026-10-22 17:00.",
                ),
            ),
            (
                "duration".to_string(),
                string("For in and every: such as 20m, 2h or 1h30m."),
            ),
            (
                "expr".to_string(),
                string(
                    "For cron: five or six fields, read as wall time in tz; never converted to \
                     UTC.",
                ),
            ),
            (
                "tz".to_string(),
                string("For cron: an IANA time zone, only when the user named one."),
            ),
        ]),
        Some(vec!["kind".to_string()]),
        Some(false.into()),
    );
    let task = JsonSchema::object(
        BTreeMap::from([
            (
                "instruction".to_string(),
                string(
                    "What the work should do at each run, complete enough to act on without \
                     this conversation.",
                ),
            ),
            (
                "executor".to_string(),
                JsonSchema::string_enum(
                    EXECUTORS.iter().map(|executor| json!(executor)).collect(),
                    Some(
                        "Who does the work, as for delegate; briefing writes the user's spoken \
                         briefing of the weather and the news from web search."
                            .to_string(),
                    ),
                ),
            ),
            (
                "app".to_string(),
                string("For computer_use: the one application the task operates."),
            ),
            (
                "browser".to_string(),
                JsonSchema::string_enum(
                    vec![json!("jt"), json!("user")],
                    Some("For browser_use: jt (the default) or user.".to_string()),
                ),
            ),
            (
                "attachments".to_string(),
                JsonSchema::array(
                    JsonSchema::string(None),
                    Some("Paths of files the work concerns.".to_string()),
                ),
            ),
            (
                "strategy".to_string(),
                JsonSchema::string_enum(
                    vec![json!("execute"), json!("goal")],
                    Some(
                        "execute (the default): do the task at each run. goal: work toward it at \
                         each run until JT's judge finds it met; only when the user asks to keep \
                         trying until something happens, never inferred from an ordinary task. \
                         For codex, claude and gemini."
                            .to_string(),
                    ),
                ),
            ),
            ("contract".to_string(), super::delegate::contract_schema()),
        ]),
        Some(vec!["instruction".to_string()]),
        Some(false.into()),
    );
    let watch = JsonSchema::object(
        BTreeMap::from([
            (
                "kind".to_string(),
                JsonSchema::string_enum(
                    vec![
                        json!("pageChange"),
                        json!("textAppears"),
                        json!("textDisappears"),
                        json!("priceBelow"),
                        json!("priceChange"),
                        json!("newFiles"),
                    ],
                    Some(
                        "What JT checks, with no model: a page's text changing, text appearing \
                         on or disappearing from a page, a page's price falling below a value or \
                         changing by a percentage, or new files in a folder."
                            .to_string(),
                    ),
                ),
            ),
            (
                "url".to_string(),
                string("For the page kinds: the page's address."),
            ),
            (
                "text".to_string(),
                string("For textAppears and textDisappears: the text, 1 to 300 characters."),
            ),
            (
                "price".to_string(),
                JsonSchema::number(Some("For priceBelow: the price.".to_string())),
            ),
            (
                "percent".to_string(),
                JsonSchema::number(Some(
                    "For priceChange: the change, above 0 and at most 100.".to_string(),
                )),
            ),
            (
                "folder".to_string(),
                string("For newFiles: the folder's absolute path."),
            ),
        ]),
        Some(vec!["kind".to_string()]),
        Some(false.into()),
    );
    let properties = BTreeMap::from([
        (
            "action".to_string(),
            JsonSchema::string_enum(
                actions.iter().map(|action| json!(action)).collect(),
                Some(if !fast {
                    "create: propose a schedule, keeping nothing. confirm: keep a proposal once \
                     the user agreed to it. list: the schedules. update, pause, resume, remove: \
                     one schedule."
                        .to_string()
                } else {
                    "create: propose a schedule, keeping nothing. confirm: keep a proposal once \
                     the user agreed to it. list: the schedules. update: one schedule."
                        .to_string()
                }),
            ),
        ),
        (
            "name".to_string(),
            string("For create and update: the schedule in the user's words."),
        ),
        ("when".to_string(), when),
        (
            "reminder".to_string(),
            string("For a reminder: the words to tell the user at the time."),
        ),
        ("task".to_string(), task),
        ("watch".to_string(), watch),
        (
            "interval_minutes".to_string(),
            JsonSchema::integer(Some(
                "For a watch: minutes between checks, 1 to 10080; 15 when the user names none."
                    .to_string(),
            )),
        ),
        (
            "proposal_id".to_string(),
            string("For confirm: the proposal_id create returned."),
        ),
        (
            "schedule_id".to_string(),
            string(if !fast {
                "For update, pause, resume and remove: the schedule's id from list."
            } else {
                "For update: the schedule's id from list."
            }),
        ),
    ]);
    let description = if !fast {
        "The user's schedules: reminders told back at a time, tasks started as background work \
         at their times, and watches JT checks with no model. create proposes one and keeps \
         nothing; confirm keeps it once the user agreed. list, update, pause, resume and remove \
         act on kept schedules."
    } else {
        "The user's schedules: reminders told back at a time, tasks started as background work \
         at their times, and watches JT checks with no model. create proposes one and keeps \
         nothing; confirm keeps it once the user agreed. list and update act on kept schedules. \
         To pause, resume or remove one, or to change its kind, think deeper."
    };
    ToolSpec::Function(FunctionTool {
        name: TOOL_NAME.to_string(),
        description: description.to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["action".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub struct ScheduleHandler {
    fast: bool,
}

impl ScheduleHandler {
    /// Slow thinking's copy: every action.
    pub(crate) fn new() -> Self {
        Self { fast: false }
    }

    /// Fast thinking's copy: proposing, keeping, listing and changing, each with the guards of
    /// slow thinking's; a change keeps the schedule's kind.
    pub(crate) fn for_fast_thinking() -> Self {
        Self { fast: true }
    }

    /// The proposals `session`'s conversation has open, by id; those whose first run time has
    /// come expire.
    pub(crate) fn open_proposals(session: &Session) -> Vec<OpenProposal> {
        Self::open_proposals_at(session, SystemClock.now_ms())
    }

    fn open_proposals_at(session: &Session, now_ms: i64) -> Vec<OpenProposal> {
        let Some(proposals) = session.services.thread_extension_data.get::<Proposals>() else {
            return Vec::new();
        };
        proposals.expire(now_ms);
        let mut open: Vec<OpenProposal> = proposals
            .requests()
            .iter()
            .map(|(proposal_id, request)| OpenProposal {
                proposal_id: proposal_id.clone(),
                schedule_id: None,
                name: Some(request.proposal.name.clone()),
            })
            .collect();
        open.extend(proposals.changes().iter().map(|(proposal_id, change)| {
            let (schedule_id, change) = &change.proposal;
            OpenProposal {
                proposal_id: proposal_id.clone(),
                schedule_id: Some(schedule_id.clone()),
                name: change.name.clone(),
            }
        }));
        open.sort_by(|left, right| left.proposal_id.cmp(&right.proposal_id));
        open
    }

    /// Drops the proposal `proposal_id` of `session`'s conversation, a new schedule or a change,
    /// which the user declined; nothing is kept. Returns whether it was open: an expired one is
    /// not.
    pub(crate) fn drop_proposal(session: &Session, proposal_id: &str) -> bool {
        let Some(proposals) = session.services.thread_extension_data.get::<Proposals>() else {
            return false;
        };
        proposals.expire(SystemClock.now_ms());
        proposals.remove(proposal_id)
    }
}

impl ToolExecutor<ToolInvocation> for ScheduleHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        spec(self.fast)
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{TOOL_NAME} handler received unsupported payload"
                )));
            };
            let args: ScheduleArgs = parse_arguments(arguments)?;
            let result = self.act(&invocation, args)?;
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                result.to_string(),
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for ScheduleHandler {}

impl ScheduleHandler {
    /// Carries out one action; an action of the tool this copy doesn't offer is refused, as
    /// fast thinking's copy of `manage_delegation` refuses one.
    fn act(
        &self,
        invocation: &ToolInvocation,
        args: ScheduleArgs,
    ) -> Result<Value, FunctionCallError> {
        self.act_at(invocation, args, SystemClock.now_ms())
    }

    /// Carries out one action at `now_ms`.
    fn act_at(
        &self,
        invocation: &ToolInvocation,
        args: ScheduleArgs,
        now_ms: i64,
    ) -> Result<Value, FunctionCallError> {
        let action = args.action.as_str();
        if self.fast && ACTIONS.contains(&action) && !FAST_ACTIONS.contains(&action) {
            return Err(FunctionCallError::RespondToModel(format!(
                "`{action}` is not available here: only create, confirm, list and update are. \
                 Think deeper to pause, resume or remove a schedule."
            )));
        }
        // Fast thinking's confirm uses the user's input it answers with: it answers no other
        // request that waited with this one.
        let answering = (self.fast && action == "confirm")
            .then(|| {
                required(&args.proposal_id, "proposal_id", action)
                    .ok()
                    .and_then(|proposal_id| {
                        UserAnswers::of(&invocation.session)
                            .input_answering(&request_key(proposal_id))
                    })
            })
            .flatten();
        let kept = act(invocation, args, self.fast, now_ms)?;
        if let Some(input) = answering {
            UserAnswers::of(&invocation.session).spend(input);
        }
        Ok(kept)
    }
}

/// Carries out one action at `now`, by fast thinking's copy when `fast`; proposals whose first
/// run time has come expire first.
fn act(
    invocation: &ToolInvocation,
    args: ScheduleArgs,
    fast: bool,
    now: i64,
) -> Result<Value, FunctionCallError> {
    let store = JobStore::new(
        invocation
            .turn
            .config
            .codex_home
            .as_path()
            .join("schedules"),
    );
    let kept = |error: std::io::Error| FunctionCallError::RespondToModel(error.to_string());
    let missing =
        |id: &str| FunctionCallError::RespondToModel(format!("no schedule has the id {id}"));
    let proposals = invocation
        .session
        .services
        .thread_extension_data
        .get_or_init(Proposals::default);
    proposals.expire(now);
    let action = args.action.clone();
    let action = action.as_str();
    match action {
        "create" => {
            let name = required(&args.name, "name", action)?.to_string();
            let (when, what) = request_parts(invocation, args, /*creating*/ true)?;
            let (when, what) = match (when, what) {
                (Some(when), Some(what)) => (when, what),
                (None, Some(_)) => {
                    return Err(invalid_arguments("a reminder or a task needs when it runs"));
                }
                (_, None) => {
                    return Err(invalid_arguments(
                        "create needs one of reminder, task or watch",
                    ));
                }
            };
            let request = ScheduleRequest { name, when, what };
            let draft = request
                .draft(&WatchChecks, now)
                .map_err(invalid_arguments)?;
            // The proposal goes by the call that made it, and lasts until its first run.
            let proposal_id = invocation.call_id.clone();
            proposals.requests().insert(
                proposal_id.clone(),
                Proposed::put(
                    &invocation.session,
                    &proposals,
                    &proposal_id,
                    request.clone(),
                    draft.job.state.next_run_at_ms,
                ),
            );
            let summary = Summary::of(&draft.job);
            Ok(json!({
                "proposal_id": proposal_id,
                "kept": false,
                "name": summary.name,
                "kind": summary.kind,
                "schedule": summary.schedule,
                "time_zone": codex_scheduler::user_zone(),
                "next_runs": draft.next_runs,
                "what": request.what,
                "next_step": "Nothing is scheduled yet. Restate the schedule and what it does \
                              in plain words, and confirm it only after the user agrees.",
            }))
        }
        "confirm" => {
            let proposal_id = required(&args.proposal_id, "proposal_id", action)?;
            let request = proposals
                .requests()
                .get(proposal_id)
                .map(|request| request.proposal.clone());
            let change = proposals
                .changes()
                .get(proposal_id)
                .map(|change| change.proposal.clone());
            if request.is_none() && change.is_none() {
                if proposals.has_lapsed(proposal_id) {
                    return Err(FunctionCallError::RespondToModel(
                        "That proposal lapsed at its first run time: create it again.".to_string(),
                    ));
                }
                return Err(FunctionCallError::RespondToModel(format!(
                    "no proposal has the id {proposal_id}: create it again"
                )));
            }
            // Only the user's words after the proposal was put to them agree to it.
            if !UserAnswers::of(&invocation.session).answered_request(&request_key(proposal_id)) {
                return Err(FunctionCallError::RespondToModel(
                    "The user has not agreed since this was put to them: restate it, ask, and \
                     confirm only after they agree."
                        .to_string(),
                ));
            }
            if let (None, Some((id, change))) = (&request, change) {
                let edit = change.edit(&WatchChecks, now).map_err(invalid_arguments)?;
                let job = store.update(&id, edit, now).map_err(kept)?;
                proposals.changes().remove(proposal_id);
                return Ok(json!({
                    "kept": true,
                    "schedule": Summary::of(&job.ok_or_else(|| missing(&id))?),
                }));
            }
            let Some(request) = request else {
                return Err(FunctionCallError::RespondToModel(format!(
                    "no proposal has the id {proposal_id}: create it again"
                )));
            };
            // Made at the user's yes: a time given as a duration counts from now.
            let draft = request
                .draft(&WatchChecks, now)
                .map_err(invalid_arguments)?;
            store.add(&draft.job).map_err(kept)?;
            proposals.requests().remove(proposal_id);
            Ok(json!({
                "kept": true,
                "schedule": Summary::of(&draft.job),
                "next_runs": draft.next_runs,
            }))
        }
        "list" => {
            let jobs = store.list().map_err(kept)?;
            Ok(json!(jobs.iter().map(Summary::of).collect::<Vec<_>>()))
        }
        "update" => {
            let id = required(&args.schedule_id, "schedule_id", action)?.to_string();
            let job = store.load(&id).map_err(kept)?.ok_or_else(|| missing(&id))?;
            let was_watch = matches!(job.payload, Payload::Check { .. });
            let is_watch = args.watch.is_some()
                || (was_watch && args.reminder.is_none() && args.task.is_none());
            if is_watch && args.when.is_some() {
                return Err(invalid_arguments(
                    "a watch is checked every interval_minutes: leave out when",
                ));
            }
            if !is_watch && args.interval_minutes.is_some() {
                return Err(invalid_arguments("interval_minutes is only for a watch"));
            }
            let name = args.name.clone();
            let (when, what) = request_parts(invocation, args, /*creating*/ !was_watch)?;
            // Turning a schedule into another kind ends what it did, as removing it would, so
            // fast thinking leaves it to slow thinking.
            if fast && let Some(what) = &what {
                let (was, would_be) = (Summary::of(&job).kind, kind_of(what));
                if was != would_be {
                    return Err(FunctionCallError::RespondToModel(format!(
                        "This {} can't become a {} here: update keeps a schedule's kind. Think \
                         deeper to change its kind.",
                        kind_name(was),
                        kind_name(would_be)
                    )));
                }
            }
            if name.is_none() && when.is_none() && what.is_none() {
                return Err(invalid_arguments(
                    "update needs what changes: name, when, reminder, task, watch or \
                     interval_minutes",
                ));
            }
            // A change of the work a schedule starts, or of when a reminder or a task runs, is
            // proposed, restated and kept only after the user agrees, as a new schedule is. A
            // watch's checks run no model, so its interval changes at once.
            let agreed_first =
                matches!(what, Some(What::Task { .. })) || (when.is_some() && !is_watch);
            let change = ScheduleChange { name, when, what };
            let edit = change.edit(&WatchChecks, now).map_err(invalid_arguments)?;
            if agreed_first {
                let proposal_id = invocation.call_id.clone();
                let first_run = first_run_changed(&job, &edit, now);
                proposals.changes().insert(
                    proposal_id.clone(),
                    Proposed::put(
                        &invocation.session,
                        &proposals,
                        &proposal_id,
                        (id, change.clone()),
                        first_run,
                    ),
                );
                return Ok(json!({
                    "proposal_id": proposal_id,
                    "kept": false,
                    "schedule": Summary::of(&job),
                    "change": change,
                    "time_zone": codex_scheduler::user_zone(),
                    "next_step": "Nothing is changed yet. Restate the change in plain words, and \
                                  confirm it only after the user agrees.",
                }));
            }
            let job = store.update(&id, edit, now).map_err(kept)?;
            Ok(json!(Summary::of(&job.ok_or_else(|| missing(&id))?)))
        }
        "pause" | "resume" => {
            let id = required(&args.schedule_id, "schedule_id", action)?;
            let job = if action == "pause" {
                store.pause(id, now)
            } else {
                store.resume(id, now)
            }
            .map_err(kept)?;
            Ok(json!(Summary::of(&job.ok_or_else(|| missing(id))?)))
        }
        "remove" => {
            let id = required(&args.schedule_id, "schedule_id", action)?;
            if !store.remove(id).map_err(kept)? {
                return Err(missing(id));
            }
            Ok(json!({ "removed": id }))
        }
        other => Err(invalid_arguments(format!(
            "unknown action `{other}`: use create, confirm, list, update, pause, resume or remove"
        ))),
    }
}

/// When a schedule runs and what it runs, as the arguments give them: a reminder, a task the
/// turn starts with its working folder, conversation and authority, or a watch checked every
/// `interval_minutes` (a new one every 15 when none is given). At most one of the three; a watch
/// takes no `when`.
fn request_parts(
    invocation: &ToolInvocation,
    args: ScheduleArgs,
    creating: bool,
) -> Result<(Option<When>, Option<What>), FunctionCallError> {
    let ScheduleArgs {
        when,
        reminder,
        task,
        watch,
        interval_minutes,
        ..
    } = args;
    let given = [reminder.is_some(), task.is_some(), watch.is_some()]
        .into_iter()
        .filter(|given| *given)
        .count();
    if given > 1 {
        return Err(invalid_arguments(
            "a schedule runs one of reminder, task or watch",
        ));
    }
    if interval_minutes.is_some() && (reminder.is_some() || task.is_some()) {
        return Err(invalid_arguments(
            "interval_minutes is only for a watch: give a reminder or a task when it runs",
        ));
    }
    if let Some(watch) = watch {
        if when.is_some() {
            return Err(invalid_arguments(
                "a watch is checked every interval_minutes: leave out when",
            ));
        }
        let watch = Watch::deserialize(&watch)
            .map_err(|error| invalid_arguments(format!("not a watch: {error}")))?;
        watch.validate().map_err(invalid_arguments)?;
        let minutes = interval_minutes.or(creating.then_some(Watch::DEFAULT_INTERVAL_MINUTES));
        let when = minutes
            .map(|minutes| {
                Watch::validate_interval(minutes).map(|()| When::Every {
                    duration: format!("{minutes}m"),
                })
            })
            .transpose()
            .map_err(invalid_arguments)?;
        let check = serde_json::to_value(&watch)
            .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
        return Ok((when, Some(What::Watch { check })));
    }
    if let Some(minutes) = interval_minutes {
        // A watch's new interval.
        if when.is_some() {
            return Err(invalid_arguments(
                "give a watch's interval_minutes or when, not both",
            ));
        }
        Watch::validate_interval(minutes).map_err(invalid_arguments)?;
        return Ok((
            Some(When::Every {
                duration: format!("{minutes}m"),
            }),
            None,
        ));
    }
    let what = match (reminder, task) {
        (Some(text), None) => Some(What::Reminder { text }),
        (None, Some(task)) => Some(What::Task {
            task: serde_json::to_value(scheduled_task(invocation, task)?)
                .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?,
        }),
        _ => None,
    };
    Ok((when, what))
}

/// The task as it is kept: started at each run in this turn's working folder, for this
/// conversation, with what this turn may do without asking.
fn scheduled_task(
    invocation: &ToolInvocation,
    task: TaskArgs,
) -> Result<ScheduledTask, FunctionCallError> {
    if task.instruction.trim().is_empty() {
        return Err(invalid_arguments("a task needs its instruction"));
    }
    let executor = task
        .executor
        .unwrap_or_else(|| CODEX_EXECUTOR_ID.to_string());
    if !EXECUTORS.contains(&executor.as_str()) {
        return Err(invalid_arguments(format!(
            "unknown executor `{executor}`: use {}",
            EXECUTORS.join(", ")
        )));
    }
    // Refused when proposed, rather than at each of its runs.
    if executor == BRIEFING_EXECUTOR_ID && (task.app.is_some() || task.browser.is_some()) {
        return Err(invalid_arguments(
            "a briefing operates no app and no browser: leave out app and browser",
        ));
    }
    let goal = match task.strategy.as_deref() {
        None | Some("execute") => {
            if task.contract.is_some() {
                return Err(invalid_arguments("contract is only for strategy goal"));
            }
            None
        }
        Some("goal") => {
            // JT's own agents only execute, one bounded objective at a time.
            if [
                COMPUTER_USE_EXECUTOR_ID,
                BROWSER_USE_EXECUTOR_ID,
                BRIEFING_EXECUTOR_ID,
            ]
            .contains(&executor.as_str())
            {
                return Err(invalid_arguments(format!(
                    "{executor} only executes: leave out strategy"
                )));
            }
            super::delegate::goal_objective(&task.instruction, task.contract.as_ref())?;
            Some(ScheduledGoal::new(task.contract.unwrap_or_default()))
        }
        Some(other) => {
            return Err(invalid_arguments(format!(
                "unknown strategy `{other}`: use execute or goal"
            )));
        }
    };
    let instruction = match goal {
        Some(_) => task.instruction.trim().to_string(),
        None => task.instruction,
    };
    let turn = &invocation.turn;
    #[allow(deprecated)]
    let cwd: PathBuf = turn
        .environments
        .local_environment_cwd()
        .unwrap_or_else(|| turn.cwd.clone())
        .into();
    let attachments = task
        .attachments
        .iter()
        .map(|path| {
            let path = PathBuf::from(path);
            if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }
        })
        .collect();
    Ok(ScheduledTask {
        instruction,
        executor,
        app: task.app,
        browser: task.browser,
        cwd,
        attachments,
        conversation_id: invocation.session.thread_id.to_string(),
        authority: crate::executors::authority(turn),
        goal,
    })
}

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;
