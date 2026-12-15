use super::ThreadGoalStatus;
use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationListParams {
    /// Opaque pagination cursor returned by a previous call.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    /// Optional page size; defaults to a reasonable server-side value.
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
    /// When true, only work in progress: starting, running, waiting, paused or interrupted.
    #[ts(optional = nullable)]
    pub open: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationListResponse {
    /// The data folder's delegations, newest first.
    pub data: Vec<Delegation>,
    /// Opaque cursor to pass to the next call to continue after the last item.
    /// If None, there are no more items to return.
    pub next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationReadParams {
    pub id: String,
    /// Opaque cursor returned by a previous read: the actions after those it returned.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    /// Optional number of actions; defaults to a reasonable server-side value.
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationReadResponse {
    pub delegation: Delegation,
    /// The executor's plan as it last reported it; empty when it reported none.
    pub plan: Vec<DelegationPlanStep>,
    /// The work's actions, oldest first, from the cursor on. An action still running can
    /// change: reading with the same cursor again returns it as it is now.
    pub actions: Vec<DelegationAction>,
    /// Opaque cursor to pass to the next read to continue after the last action.
    /// If None, there are no more actions to return.
    pub next_cursor: Option<String>,
}

/// One step of an executor's plan.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationPlanStep {
    pub text: String,
    pub state: DelegationStepState,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationStepState {
    Pending,
    Running,
    Done,
}

/// Something the executor did for the work, with how it came out.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationAction {
    /// The executor's id for it.
    pub id: String,
    pub title: Option<String>,
    /// The executor's kind of action, such as `read`, `edit` or `execute`.
    pub kind: Option<String>,
    #[ts(type = "number")]
    pub started_at: i64,
    /// When it succeeded or failed.
    #[ts(type = "number | null")]
    pub ended_at: Option<i64>,
    pub outcome: DelegationActionOutcome,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationActionOutcome {
    /// Under way.
    Running,
    Succeeded,
    Failed,
    /// Its turn, or JT, ended before the executor said how it came out: it may or may not have
    /// happened.
    Unknown,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationControlParams {
    pub id: String,
    pub action: DelegationControlAction,
    /// The work's status as the user saw it; the control is refused if it has changed since.
    pub expected_status: DelegationStatus,
}

/// What the user asks of their background work.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationControlAction {
    /// From starting, running or waiting; on other work it changes nothing.
    Pause,
    /// From paused or interrupted.
    Resume,
    /// From any work that has not ended.
    Stop,
    /// From failed or interrupted.
    Retry,
    /// Take control of what one of JT's background agents acts on, from starting, running,
    /// waiting or paused: the agent pauses before its next action, and its window comes
    /// forward. A second take changes nothing.
    Take,
    /// Hand control back, only while the user has it: the agent looks again before it acts.
    Release,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationControlResponse {
    /// The work after the control.
    pub delegation: Delegation,
}

/// The user's answer to one of their background work's waiting requests.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationRespondParams {
    pub id: String,
    /// The request's `id` in `waitingFor`.
    pub request_id: String,
    /// The chosen option's `id` in that request: one the request offers. The same answer
    /// again is accepted without effect; a different one, once the request is answered, is
    /// refused.
    pub option_id: String,
    /// For a request with a draft: the `hash` of the draft the user answers, as shown in
    /// `waitingDraft`. Approving a draft needs it, and is taken only from JT.app itself; an answer
    /// that names another version is refused.
    #[ts(optional = nullable)]
    pub draft_hash: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationRespondResponse {
    /// The work after the answer.
    pub delegation: Delegation,
}

/// Something a delegation's work waits for the user to decide.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationRequest {
    /// JT's id for it, unique within the delegation.
    pub id: String,
    pub title: String,
    /// The answers it offers, in the executor's order; only these can answer it.
    pub options: Vec<DelegationRequestOption>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationRequestOption {
    /// JT's short handle for the option, which `delegation/respond` takes.
    pub id: String,
    pub name: String,
    pub kind: DelegationOptionKind,
}

/// How far an option of a waiting request reaches.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationOptionKind {
    /// Allow this action only this time.
    AllowOnce,
    /// Allow this action and remember the choice.
    AllowAlways,
    /// Refuse this action only this time.
    RejectOnce,
    /// Refuse this action and remember the choice.
    RejectAlways,
    /// A kind JT does not know, of unknown reach.
    Other,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationUpdatedNotification {
    pub delegation: Delegation,
}

/// Work JT handed to an executor.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct Delegation {
    pub id: String,
    /// The executor doing it: `codex`, `claude` or `gemini`.
    pub executor: String,
    /// The conversation that delegated it.
    pub thread_id: Option<String>,
    /// The work as JT handed it over.
    pub instruction: String,
    pub status: DelegationStatus,
    /// The executor's latest words, cut to their end.
    pub last_message: Option<String>,
    pub last_error: Option<String>,
    /// What the work waits for the user to decide, oldest first.
    pub waiting_for: Vec<DelegationRequest>,
    /// The content a waiting request asks the user to approve, whole.
    pub waiting_draft: Option<DelegationDraft>,
    /// Who controls what the work acts on.
    pub holder: DelegationHolder,
    /// The user handed control back and the agent has not looked at its target since; what
    /// it saw before is stale.
    pub resume_observation_required: bool,
    /// The executor's goal, for work it runs as one, as it last reported it; none before its
    /// first report.
    pub goal: Option<DelegationGoal>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Where a delegation's goal stands: its status, what it has spent, and its budget; for a goal
/// JT drives, its turns and why JT paused or blocked it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationGoal {
    /// The goal JT last set for the executor.
    pub objective: String,
    pub status: ThreadGoalStatus,
    /// Tokens the goal may spend; none without a budget.
    #[ts(type = "number | null")]
    pub token_budget: Option<i64>,
    /// Tokens the goal has used; unknown when its executor reports none spent.
    #[ts(type = "number | null")]
    pub tokens_used: Option<i64>,
    /// For a goal JT drives: the turns it has taken since it was set or last resumed.
    pub turns_used: Option<u32>,
    /// For a goal JT drives: the most turns it takes before it ends blocked.
    pub max_turns: Option<u32>,
    /// For a goal JT drives: why JT paused or blocked it.
    pub reason: Option<String>,
    /// What is left of the budget, never below zero; none without a budget.
    #[ts(type = "number | null")]
    pub remaining_tokens: Option<i64>,
    #[ts(type = "number")]
    pub time_used_seconds: i64,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Content the work asks the user to approve, exactly as it would go out. It is the agent's
/// words, shown for the user to read; it is never the user's answer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationDraft {
    /// The request in `waitingFor` that asks for its approval.
    pub request_id: String,
    /// Names this exact content, as its answer must.
    pub hash: String,
    /// What the content is: a message, post, form, booking or other.
    pub kind: String,
    /// Where it goes: the recipient, site or place.
    pub target: String,
    /// The whole content, each part with its exact text.
    pub fields: Vec<DelegationDraftField>,
    /// When the review expires; the work cannot be approved with this draft after it.
    #[ts(type = "number")]
    pub expires_at: i64,
}

/// One part of a draft and its exact text.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DelegationDraftField {
    pub name: String,
    pub value: String,
}

/// Who controls what a delegation acts on.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationHolder {
    /// JT's agent.
    Agent,
    /// The user, who took control and has not handed it back.
    User,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum DelegationStatus {
    Starting,
    /// A turn is running.
    Running,
    /// A turn waits for the user's answer.
    Waiting,
    /// The user paused it; it waits for them to resume it.
    Paused,
    /// JT stopped while it worked; it waits for the user to resume or retry it, and never runs
    /// again by itself.
    Interrupted,
    /// No turn is running; more can be sent.
    Idle,
    /// The user stopped it.
    Stopped,
    /// The executor failed or exited.
    Failed,
}
