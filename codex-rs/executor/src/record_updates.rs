//! How a delegation's record follows what its executor reports.

use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::GoalRecord;
use crate::GoalStatus;
use crate::InteractionOption;
use crate::PendingInteraction;
use crate::PermissionRequest;
use crate::Strategy;
use crate::acp_client::native_thread_status;
use crate::journal::ActionOutcome;
use crate::journal::JournalEntry;
use crate::journal::PlanStep;
use crate::journal::StepState;
use crate::manager::Live;
use crate::protocol::GoalSnapshotStatus;
use crate::protocol::SessionNotification;
use crate::protocol::SessionUpdate;
use crate::protocol::StopReason;
use crate::protocol::ToolCallInfo;
use crate::records::DraftField;
use crate::records::PendingDraft;
use crate::registry;

/// How much of the executor's latest message a record keeps.
const LAST_MESSAGE_CHARS: usize = 2_000;

/// The executor's message that its next chunk may continue, with the id the executor gave it.
#[derive(Debug)]
pub(crate) struct OpenMessage {
    id: Option<String>,
}

/// Keeps the executor's latest message as a record's last message. A chunk continues the open
/// message unless the two carry different ids; a chunk after another kind of report, or with a
/// new id, starts a new message that replaces it.
pub(crate) fn note_update(
    record: &mut DelegationRecord,
    open: &mut Option<OpenMessage>,
    notification: &SessionNotification,
) {
    match &notification.update {
        SessionUpdate::AgentMessage(text) => {
            let id = notification.message_id.as_ref();
            match open {
                Some(message)
                    if message.id.is_none() || id.is_none() || message.id.as_ref() == id =>
                {
                    if message.id.is_none() {
                        message.id = id.cloned();
                    }
                }
                _ => {
                    record.last_message = None;
                    *open = Some(OpenMessage { id: id.cloned() });
                }
            }
            if let Some(text) = text {
                let mut message = record.last_message.take().unwrap_or_default();
                message.push_str(text);
                let excess = message.chars().count().saturating_sub(LAST_MESSAGE_CHARS);
                if excess > 0 {
                    message = message.chars().skip(excess).collect();
                }
                record.last_message = Some(message);
            }
        }
        // A thought, the user's words, a new tool call or a plan come between two messages.
        SessionUpdate::AgentThought(_)
        | SessionUpdate::UserMessage(_)
        | SessionUpdate::ToolCall(_)
        | SessionUpdate::Plan(_) => *open = None,
        // What a call produced, the session's details and other reports leave the message open.
        SessionUpdate::ToolCallUpdate(_)
        | SessionUpdate::SessionInfo { .. }
        | SessionUpdate::Other { .. } => {}
    }
}

/// What the task's journal keeps of an executor's report made at `at`: its plan, replaced whole on
/// each report, and its tool calls as actions by their id.
pub(crate) fn journal_entry(update: &SessionUpdate, at: i64) -> Option<JournalEntry> {
    match update {
        SessionUpdate::Plan(entries) => Some(JournalEntry::Plan {
            at,
            steps: entries
                .iter()
                .map(|entry| PlanStep {
                    text: entry.content.clone(),
                    state: match entry.status.as_deref() {
                        Some("in_progress") => StepState::Running,
                        Some("completed") => StepState::Done,
                        _ => StepState::Pending,
                    },
                })
                .collect(),
        }),
        // A call's first report is pending unless it says otherwise.
        SessionUpdate::ToolCall(call) => Some(action_entry(
            call,
            at,
            Some(action_outcome(call.status.as_deref()).unwrap_or(ActionOutcome::Running)),
        )),
        // A report that only shows what a call produced, such as a screen, changes no action.
        SessionUpdate::ToolCallUpdate(call)
            if call.title.is_none() && call.status.is_none() && call.kind.is_none() =>
        {
            None
        }
        SessionUpdate::ToolCallUpdate(call) => Some(action_entry(
            call,
            at,
            action_outcome(call.status.as_deref()),
        )),
        _ => None,
    }
}

fn action_outcome(status: Option<&str>) -> Option<ActionOutcome> {
    match status? {
        "pending" | "in_progress" => Some(ActionOutcome::Running),
        "completed" => Some(ActionOutcome::Succeeded),
        "failed" => Some(ActionOutcome::Failed),
        _ => None,
    }
}

fn action_entry(call: &ToolCallInfo, at: i64, outcome: Option<ActionOutcome>) -> JournalEntry {
    JournalEntry::Action {
        at,
        id: call.tool_call_id.clone(),
        title: call.title.clone(),
        kind: call.kind.clone(),
        outcome,
    }
}

/// Whether `record`'s executor goes on by itself: its goal is active, and it starts its next
/// turn on its own once idle.
fn goal_goes_on(record: &DelegationRecord) -> bool {
    record.strategy == Strategy::Goal
        && record
            .goal
            .is_some_and(|goal| goal.status == GoalStatus::Active)
}

/// Keeps the goal the executor reports on the record. A report without a budget keeps the one
/// the record has; `limited` is the budget's limit once usage has reached it, otherwise the
/// executor's usage limit. A cleared goal leaves the record's last copy. Between its turns the
/// goal's work runs on while the goal is active, and ends once the goal has ended; a pause is
/// the user's, whose control sets it.
pub(crate) fn note_goal(live: &mut Live, update: &SessionUpdate) -> bool {
    let Some(snapshot) = update.goal() else {
        return false;
    };
    let previous = live.record.goal;
    let token_budget = snapshot
        .token_budget
        .or(previous.and_then(|goal| goal.token_budget));
    let tokens_used = snapshot
        .tokens_used
        .or(previous.map(|goal| goal.tokens_used))
        .unwrap_or_default();
    let status = match snapshot.status {
        GoalSnapshotStatus::Active => GoalStatus::Active,
        GoalSnapshotStatus::Paused => GoalStatus::Paused,
        GoalSnapshotStatus::Blocked => GoalStatus::Blocked,
        GoalSnapshotStatus::Complete => GoalStatus::Complete,
        GoalSnapshotStatus::Limited if token_budget.is_some_and(|budget| tokens_used >= budget) => {
            GoalStatus::BudgetLimited
        }
        GoalSnapshotStatus::Limited => GoalStatus::UsageLimited,
    };
    let goal = GoalRecord {
        status,
        token_budget,
        tokens_used,
        time_used_seconds: snapshot
            .time_used_seconds
            .or(previous.map(|goal| goal.time_used_seconds))
            .unwrap_or_default(),
        created_at: snapshot
            .created_at
            .or(previous.map(|goal| goal.created_at))
            .unwrap_or_default(),
        updated_at: snapshot
            .updated_at
            .or(previous.map(|goal| goal.updated_at))
            .unwrap_or_default(),
    };
    if previous == Some(goal) {
        return false;
    }
    live.record.goal = Some(goal);
    if !live.turn_running && live.record.strategy == Strategy::Goal {
        match live.record.status {
            DelegationStatus::Idle if status == GoalStatus::Active => {
                live.record.status = DelegationStatus::Running;
            }
            DelegationStatus::Running if status.is_end() => {
                live.record.status = DelegationStatus::Idle;
            }
            _ => {}
        }
    }
    true
}

/// Whether `update` reports a screen: an image in what a call produced.
pub(crate) fn shows_screen(update: &SessionUpdate) -> bool {
    let (SessionUpdate::ToolCall(call) | SessionUpdate::ToolCallUpdate(call)) = update else {
        return false;
    };
    call.content
        .iter()
        .any(|item| item["type"] == "content" && item["content"]["type"] == "image")
}

/// Native goal and steering turns have no JT prompt waiting for a reply. Codex reports their state
/// through session metadata instead.
pub(crate) fn note_thread_status(live: &mut Live, update: &SessionUpdate) -> bool {
    let status = native_thread_status(update);
    match status {
        Some("active") => {
            if !live.turn_running {
                live.record.last_message = None;
                live.open_message = None;
                live.record.last_stop_reason = None;
            }
            live.turn_running = true;
            // The user's stop or pause holds whatever the executor reports.
            if !matches!(
                live.record.status,
                DelegationStatus::Stopped | DelegationStatus::Paused
            ) {
                live.record.status = if live.record.pending.is_empty() {
                    DelegationStatus::Running
                } else {
                    DelegationStatus::Waiting
                };
            }
        }
        Some("idle" | "systemError") => {
            live.turn_running = false;
            live.permissions.clear();
            live.record.pending.clear();
            // The user's stop or pause holds whatever the executor reports.
            if !matches!(
                live.record.status,
                DelegationStatus::Stopped | DelegationStatus::Paused
            ) {
                live.record.status = if status == Some("systemError") {
                    live.record.last_error =
                        Some("the executor reported a system error".to_string());
                    DelegationStatus::Failed
                } else if goal_goes_on(&live.record) {
                    // The executor starts the goal's next turn by itself.
                    DelegationStatus::Running
                } else {
                    DelegationStatus::Idle
                };
            }
        }
        _ => return false,
    }
    live.thread_status_seen = true;
    true
}

/// The longest a draft's review lasts, from when JT received the request.
pub(crate) const DRAFT_REVIEW_MILLIS: i64 = 30 * 60 * 1000;

/// The request `request` of `executor`'s work, received at `received_at`, as it waits for the
/// user; a request whose draft JT refuses is not asked, and the error says why.
pub(crate) fn pending_interaction(
    id: &str,
    request: &PermissionRequest,
    executor: &str,
    received_at: i64,
) -> Result<PendingInteraction, &'static str> {
    let tool_call = &request.request.tool_call;
    let draft = match tool_call.raw_input.as_ref() {
        Some(raw_input) => pending_draft(executor, raw_input, received_at)?,
        None => None,
    };
    Ok(PendingInteraction {
        id: id.to_string(),
        tool_call_id: tool_call.tool_call_id.clone(),
        title: tool_call.title.clone(),
        options: request
            .request
            .options
            .iter()
            .map(|option| InteractionOption {
                id: option.option_id.clone(),
                name: option.name.clone(),
                kind: option.kind.clone(),
            })
            .collect(),
        note: None,
        draft,
    })
}

/// The draft one of JT's own agents asks the user to approve, received at `received_at`:
/// `draft {kind, target, fields: [{name, value}]}` with the request's `authorization_class` and
/// `message`, its `draft_hash` and `expires_at`.
/// - Another executor's tool input is its own, so it carries no draft, whatever it holds.
/// - A draft is whole or refused: anything missing is an error, never a plain request.
/// - The hash is JT's: SHA-256 of the canonical JSON of `{authorization_class, message, draft}`,
///   and a request that gives another is refused.
/// - The review ends at `expires_at`, and at most 30 minutes after JT received it.
pub(crate) fn pending_draft(
    executor: &str,
    raw_input: &serde_json::Value,
    received_at: i64,
) -> Result<Option<PendingDraft>, &'static str> {
    const INCOMPLETE: &str = "the draft is incomplete";
    if !registry::executor(executor).is_some_and(|definition| definition.in_process) {
        return Ok(None);
    }
    let Some(draft) = raw_input.get("draft").filter(|draft| !draft.is_null()) else {
        return Ok(None);
    };
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .ok_or(INCOMPLETE)
    };
    let fields = draft
        .get("fields")
        .and_then(serde_json::Value::as_array)
        .ok_or(INCOMPLETE)?
        .iter()
        .map(|field| {
            Ok(DraftField {
                name: text(field, "name")?,
                value: text(field, "value")?,
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let kind = text(draft, "kind")?;
    let target = text(draft, "target")?;
    let request = serde_json::json!({
        "authorization_class": text(raw_input, "authorization_class")?,
        "message": text(raw_input, "message")?,
        "draft": {
            "kind": kind,
            "target": target,
            "fields": fields
                .iter()
                .map(|field| serde_json::json!({ "name": field.name, "value": field.value }))
                .collect::<Vec<_>>(),
        },
    });
    let given = text(raw_input, "draft_hash")?;
    let expires_at = raw_input
        .get("expires_at")
        .and_then(serde_json::Value::as_i64)
        .ok_or(INCOMPLETE)?;
    let hash = sha256_hex(&canonical_json(&request));
    if !given.eq_ignore_ascii_case(&hash) {
        return Err("the draft's hash is not JT's hash of it");
    }
    Ok(Some(PendingDraft {
        kind,
        target,
        fields,
        hash,
        expires_at: expires_at.min(received_at.saturating_add(DRAFT_REVIEW_MILLIS)),
    }))
}

/// `value` as JSON with its keys sorted and no spaces.
fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries = map.iter().collect::<Vec<_>>();
            entries.sort_by_key(|(key, _)| *key);
            let entries = entries
                .into_iter()
                .map(|(key, value)| {
                    format!(
                        "{}:{}",
                        serde_json::Value::String(key.clone()),
                        canonical_json(value)
                    )
                })
                .collect::<Vec<_>>();
            format!("{{{}}}", entries.join(","))
        }
        serde_json::Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => other.to_string(),
    }
}

fn sha256_hex(text: &str) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(text.as_bytes()))
}

pub(crate) fn stop_reason_name(reason: StopReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{reason:?}"))
}

#[cfg(test)]
#[path = "record_updates_tests.rs"]
mod tests;
