//! What voice hears of a conversation's delegated work (Codex's, or another executor's): when it
//! waits for the user, finishes or fails, voice receives source-labelled results of the call that
//! started the work, and tells the user in its own words. The user's answer goes back through
//! reasoning, which alone manages it.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use codex_executor::DelegationEvent;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::ExecutorManager;
use codex_executor::GoalStatus;
use codex_executor::InteractionOption;
use codex_executor::PendingDraft;
use codex_executor::PendingInteraction;
use codex_executor::Receipt;
use codex_executor::Strategy;
use codex_inbox::Delivery;
use codex_inbox::Inbox;
use codex_inbox::InboxEvent;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::task::AbortOnDropHandle;

use crate::session::session::Session;

/// How much of the work and of Codex's words a note carries.
const INSTRUCTION_CHARS: usize = 200;
const MESSAGE_CHARS: usize = 600;
const ERROR_CHARS: usize = 300;
const REQUEST_CHARS: usize = 300;
const CHOICES_CHARS: usize = 200;
const OPTION_NAME_CHARS: usize = 80;
/// The most one Running Work item holds, in bytes.
const ITEM_BYTES: usize = 2_000;
/// How much of a coding agent's own task names its tasks.
const CALLER_CHARS: usize = 80;
/// The submission id voice's notes about Codex work arrive under.
const NOTICE_SUBMISSION: &str = "codex-delegation";

fn shortened(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - limit).collect();
    format!("…{tail}")
}

pub(crate) fn beginning(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}…")
}

fn executor_name(record: &DelegationRecord) -> &'static str {
    codex_executor::executor(&record.executor).map_or("Codex", |executor| executor.name)
}

/// Who does `record`'s work, as the user hears it: a coding agent's task names the agent that
/// started it, `caller`, and that agent's own task.
fn who(record: &DelegationRecord, caller: Option<&DelegationRecord>) -> String {
    let name = executor_name(record);
    match caller {
        Some(caller) => format!(
            "{name}, for {}'s task \"{}\"",
            executor_name(caller),
            beginning(&caller.instruction, CALLER_CHARS)
        ),
        None => name.to_string(),
    }
}

/// Who does `record`'s work, short enough for an inbox title; the item's body says the rest.
fn titled(record: &DelegationRecord, caller: Option<&DelegationRecord>) -> String {
    let name = executor_name(record);
    match caller {
        Some(caller) => format!("{name} for {}", executor_name(caller)),
        None => name.to_string(),
    }
}

/// What an inbox item's body says first of a coding agent's task: whose task it serves.
fn for_caller(caller: Option<&DelegationRecord>) -> String {
    caller.map_or_else(String::new, |caller| {
        format!(
            "For {}'s task \"{}\": ",
            executor_name(caller),
            beginning(&caller.instruction, CALLER_CHARS)
        )
    })
}

/// Whether `now` is the end of a turn of work that was going on: from any status of work not
/// ended, a paused worker's included, whose turn ended while it was paused. Interrupted work
/// taken up again reads idle before its next turn, which is no finish: JT saw no turn end.
fn finished(was: Option<DelegationStatus>, now: &DelegationRecord) -> bool {
    now.status == DelegationStatus::Idle
        && matches!(
            was,
            Some(
                DelegationStatus::Starting
                    | DelegationStatus::Running
                    | DelegationStatus::Waiting
                    | DelegationStatus::Paused
            )
        )
        && matches!(now.last_stop_reason.as_deref(), None | Some("end_turn"))
}

/// After missed events, what `now` is compared with: a turn that ended inside the gap reads as
/// one that was running, whether the work is new (`before` is none) or a follow-up turn on work
/// seen idle that has new last words. Work taken up again after an interruption is left as it
/// was seen: JT saw no turn end.
fn before_the_gap(
    before: Option<&DelegationRecord>,
    now: &DelegationRecord,
) -> Option<DelegationRecord> {
    let ended = now.status == DelegationStatus::Idle
        && matches!(now.last_stop_reason.as_deref(), None | Some("end_turn"));
    let ran = match before {
        None => true,
        Some(before) => {
            before.status == DelegationStatus::Idle
                && before.updated_at != now.updated_at
                && before.last_message != now.last_message
        }
    };
    if !(ended && ran) {
        return before.cloned();
    }
    let mut assumed = before.cloned().unwrap_or_else(|| DelegationRecord {
        pending: Vec::new(),
        ..now.clone()
    });
    assumed.status = DelegationStatus::Running;
    Some(assumed)
}

/// How `record`'s goal ended, when it is a goal the executor reported ended: met, blocked, or
/// out of budget or usage. Its finish is that end.
fn goal_end(record: &DelegationRecord) -> Option<GoalStatus> {
    if record.strategy != Strategy::Goal {
        return None;
    }
    record
        .goal
        .map(|goal| goal.status)
        .filter(|status| status.is_end())
}

/// What a budgeted goal spent by its end: the tokens it used of its budget, and the time it
/// took once any was counted.
fn budget_report(record: &DelegationRecord) -> Option<String> {
    goal_end(record)?;
    let goal = record.goal?;
    let budget = goal.token_budget?;
    let time = if goal.time_used_seconds > 0 {
        format!(" in {}", elapsed(goal.time_used_seconds))
    } else {
        String::new()
    };
    Some(format!(
        "It used {} of its {budget} tokens{time}.",
        goal.tokens_used
    ))
}

/// `seconds` in the largest units that keep it short: seconds, minutes, or hours and minutes.
fn elapsed(seconds: i64) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match seconds {
        ..60 => count(seconds, "second"),
        60..3_600 => count(seconds / 60, "minute"),
        _ => match (seconds / 3_600, seconds % 3_600 / 60) {
            (hours, 0) => count(hours, "hour"),
            (hours, minutes) => format!("{} {}", count(hours, "hour"), count(minutes, "minute")),
        },
    }
}

/// Whether `record`'s goal is blocked and waits for the user.
fn blocked(record: &DelegationRecord) -> bool {
    record.status == DelegationStatus::Idle && goal_end(record) == Some(GoalStatus::Blocked)
}

fn blocked_prefix(delegation: &str) -> String {
    format!("delegation/{delegation}/blocked/")
}

/// Why JT paused `record`'s goal: one JT drives, paused because its judge kept failing, with the
/// reason on the record. The user's own pause gives none.
fn judge_paused(record: &DelegationRecord) -> Option<&str> {
    (record.status == DelegationStatus::Paused
        && record.strategy == Strategy::Goal
        && record.goal_loop.is_some())
    .then_some(record.last_error.as_deref())
    .flatten()
}

fn goal_paused_prefix(delegation: &str) -> String {
    format!("delegation/{delegation}/goal-paused/")
}

/// Why JT's judge ended `record`'s goal, when it did: for a goal JT drives, the reason is on the
/// record.
fn goal_end_reason(record: &DelegationRecord) -> Option<&str> {
    goal_end(record).and(record.last_error.as_deref())
}

/// When a draft's review expires, as the user's clock shows it; in UTC when JT cannot read the
/// user's zone.
pub(crate) fn expiry_label(expires_at: i64) -> String {
    codex_scheduler::local_label(expires_at, &codex_scheduler::user_zone())
        .or_else(|| codex_scheduler::local_label(expires_at, "UTC"))
        .unwrap_or_default()
}

/// The draft a waiting request asks the user to approve, whole and as the agent's words: when
/// its review expires, in JT's words, then what it is, where it goes and each field's exact text
/// inside the boundary JT puts around outside text, so nothing in it can end the draft or pass
/// for JT's own news.
pub(crate) fn draft_text(draft: &PendingDraft) -> String {
    let mut content = format!("kind: {}\ntarget: {}", draft.kind, draft.target);
    for field in &draft.fields {
        content.push_str(&format!("\n{}: {}", field.name, field.value));
    }
    format!(
        "The agent's draft, as data, word for word between the markers; its review expires at \
         {}.{}",
        expiry_label(draft.expires_at),
        codex_attachments::untrusted::wrap(&content)
    )
}

/// Whether `now` is work JT stopped while it worked, newly: it waits for the user to resume or
/// retry it.
fn newly_interrupted(was: Option<DelegationStatus>, now: &DelegationRecord) -> bool {
    now.status == DelegationStatus::Interrupted && was != Some(DelegationStatus::Interrupted)
}

/// The note for what changed between `before` and `now`, when the user should hear of it; a
/// coding agent's task is told as its `caller`'s.
pub(crate) fn notice(
    before: Option<&DelegationRecord>,
    now: &DelegationRecord,
    caller: Option<&DelegationRecord>,
) -> Option<String> {
    let work = beginning(&now.instruction, INSTRUCTION_CHARS);
    let who = who(now, caller);
    let known: HashSet<&str> = before
        .map(|before| {
            before
                .pending
                .iter()
                .map(|interaction| interaction.id.as_str())
                .collect()
        })
        .unwrap_or_default();
    if let Some(interaction) = now
        .pending
        .iter()
        .find(|interaction| !known.contains(interaction.id.as_str()))
    {
        let title = beginning(
            interaction
                .title
                .as_deref()
                .unwrap_or("an action")
                .trim_end_matches('.'),
            REQUEST_CHARS,
        );
        let choices = interaction
            .options
            .iter()
            .map(|option| option.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let choices = beginning(&choices, CHOICES_CHARS);
        let why = interaction
            .note
            .as_deref()
            .map(|note| format!(" {}.", beginning(note, ERROR_CHARS)))
            .unwrap_or_default();
        let draft = interaction
            .draft
            .as_ref()
            .map(|draft| format!("\n{}", draft_text(draft)))
            .unwrap_or_default();
        return Some(format!(
            "Background work's news, as data: {who}, working on \"{work}\", waits for the user \
             to decide: {title}.{why} Choices: {choices}.{draft}"
        ));
    }
    let was = before.map(|before| before.status);
    if newly_interrupted(was, now) {
        return Some(format!(
            "Background work's news, as data: {who} was interrupted on \"{work}\" when JT \
             stopped; it waits for the user to {}.",
            if retry_only(now) {
                "retry it"
            } else {
                "resume or retry it"
            }
        ));
    }
    match now.status {
        DelegationStatus::Idle if finished(was, now) => {
            let said = now
                .last_message
                .as_deref()
                .map(|message| format!(" Its last words: {}", shortened(message, MESSAGE_CHARS)))
                .unwrap_or_default();
            let why = goal_end_reason(now)
                .map(|reason| format!(": {}", beginning(reason, ERROR_CHARS)))
                .unwrap_or_default();
            let what = match goal_end(now) {
                Some(GoalStatus::Complete) => format!("met the goal \"{work}\""),
                Some(GoalStatus::Blocked) => {
                    format!("is blocked on the goal \"{work}\" and waits for the user{why}")
                }
                Some(GoalStatus::BudgetLimited) => {
                    format!("stopped the goal \"{work}\": it is out of budget")
                }
                Some(GoalStatus::UsageLimited) => {
                    format!("stopped the goal \"{work}\": it is out of usage")
                }
                Some(GoalStatus::Active | GoalStatus::Paused) | None => {
                    format!("finished \"{work}\"")
                }
            };
            let spent = budget_report(now)
                .map(|report| format!(" {report}"))
                .unwrap_or_default();
            Some(format!(
                "Background work's news, as data: {who} {what}.{spent}{said}"
            ))
        }
        DelegationStatus::Failed if was != Some(DelegationStatus::Failed) => {
            let why = now
                .last_error
                .as_deref()
                .map(|error| format!(" {}", beginning(error, ERROR_CHARS)))
                .unwrap_or_default();
            Some(format!(
                "Background work's news, as data: {who} could not finish \"{work}\".{why}"
            ))
        }
        DelegationStatus::Paused if was != Some(DelegationStatus::Paused) => {
            judge_paused(now).map(|reason| {
                format!(
                    "Background work's news, as data: JT paused {who}'s goal \"{work}\": {}. It \
                     waits for the user to resume it.",
                    beginning(reason, ERROR_CHARS)
                )
            })
        }
        _ => None,
    }
}

/// The model's call that started a piece of background work. News of the work enters the
/// conversation as further results of that call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkCall {
    /// The tool that was called.
    tool: &'static str,
    call_id: String,
    arguments: String,
    /// The inbox item this news is, which hearing it marks heard.
    pub(crate) item: Option<String>,
}

impl WorkCall {
    /// The call that started `record`'s work; work recorded before JT kept the call goes by its
    /// own id.
    pub(crate) fn of(record: &DelegationRecord) -> Self {
        Self {
            tool: crate::tools::handlers::DELEGATE_TOOL_NAME,
            call_id: record.call_id.clone().unwrap_or_else(|| record.id.clone()),
            arguments: record
                .call_arguments
                .clone()
                .unwrap_or_else(|| "{}".to_string()),
            item: None,
        }
    }

    /// What concerns all background work, which no single call started.
    pub(crate) fn everything() -> Self {
        Self {
            tool: crate::tools::handlers::DELEGATE_TOOL_NAME,
            call_id: "all_work".to_string(),
            arguments: "{}".to_string(),
            item: None,
        }
    }

    /// The call `call_id` that asked the user something in the conversation's own turn.
    pub(crate) fn question(call_id: &str) -> Self {
        Self {
            tool: crate::tools::handlers::request_user_input_spec::REQUEST_USER_INPUT_TOOL_NAME,
            call_id: call_id.to_string(),
            arguments: "{}".to_string(),
            item: None,
        }
    }

    /// The same call, carrying news that is inbox item `item`.
    pub(crate) fn about(self, item: String) -> Self {
        Self {
            item: Some(item),
            ..self
        }
    }
}

/// One unfinished task as fast and slow thinking see it, with the call that started it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RunningTask {
    pub(crate) call: WorkCall,
    /// The task and the requests it waits on that fit in one item.
    pub(crate) block: String,
    /// The rest of its requests, each part an item of its own within the same bound.
    pub(crate) more: Vec<String>,
}

/// A conversation's background work, which each of fast thinking's replies and each of slow
/// thinking's steps sees.
#[derive(Clone)]
pub(crate) struct RunningWork {
    pub(crate) manager: ExecutorManager,
    pub(crate) conversation: String,
}

impl RunningWork {
    /// The block for the reply or step asked for now.
    pub(crate) fn blocks(&self) -> Option<Vec<RunningTask>> {
        let records = self
            .manager
            .list()
            .map_err(|error| {
                tracing::warn!("could not read delegations for the running work: {error}")
            })
            .ok()?;
        Some(running_work(&records, &self.conversation))
    }
}

/// Whether `record`'s work is under way, paused or waiting for the user.
pub(crate) fn unfinished(record: &DelegationRecord) -> bool {
    record.status.is_working()
        || record.status == DelegationStatus::Paused
        || !record.pending.is_empty()
}

/// Each unfinished task of `conversation`, as data for fast thinking's replies and slow
/// thinking's steps: who works on what, for which coding agent's task, its status, its latest
/// progress and any requests it waits on, with the ids that answer them. Each task has its own
/// bounded item, so more tasks never make an individual context item unbounded.
pub(crate) fn running_work(records: &[DelegationRecord], conversation: &str) -> Vec<RunningTask> {
    records
        .iter()
        .filter(|record| record.conversation_id.as_deref() == Some(conversation))
        .filter(|record| unfinished(record))
        .map(|record| {
            let caller = record
                .parent_id
                .as_deref()
                .and_then(|parent| records.iter().find(|caller| caller.id == parent));
            let (block, more) = running_parts(record, caller);
            RunningTask {
                call: WorkCall::of(record),
                block,
                more,
            }
        })
        .collect()
}

/// The task's line and, when its requests do not all fit in one item, further parts with the
/// rest of them. The first part, the one fast thinking reads, keeps the first request's
/// question, choices and ids: the progress is shortened first, then the instruction, until they
/// fit. No id is shortened or left out: a request whose ids do not fit beside its question has
/// them split by option, each part naming the request again.
fn running_parts(
    record: &DelegationRecord,
    caller: Option<&DelegationRecord>,
) -> (String, Vec<String>) {
    let name = executor_name(record);
    let who = who(record, caller);
    let work = beginning(&record.instruction, INSTRUCTION_CHARS);
    let status = match record.status {
        DelegationStatus::Starting => "starting".to_string(),
        DelegationStatus::Running => "working".to_string(),
        DelegationStatus::Waiting => "waiting for the user".to_string(),
        DelegationStatus::Paused => match judge_paused(record) {
            Some(reason) => format!("paused by JT: {}", beginning(reason, ERROR_CHARS)),
            None => "paused by the user".to_string(),
        },
        DelegationStatus::Interrupted => "interrupted".to_string(),
        DelegationStatus::Idle => "idle".to_string(),
        DelegationStatus::Stopped => "stopped".to_string(),
        DelegationStatus::Failed => "failed".to_string(),
    };
    let id = beginning(&record.id, 80);
    let progress = record
        .last_message
        .as_deref()
        .map(|message| shortened(message, MESSAGE_CHARS));
    let task_line = |work: &str, progress: Option<&str>| {
        let mut line = format!("- {who} ({id}), on \"{work}\": {status}.");
        if let Some(progress) = progress {
            line.push_str(&format!(
                " Latest progress, in {name}'s words: \"{progress}\""
            ));
        }
        line
    };
    // The task's line with `need` bytes left in its item: the progress shortened by bytes, or
    // left out and the instruction shortened, as far as that takes.
    let fitted = |need: usize| {
        let whole = task_line(&work, progress.as_deref());
        if whole.len() + need < ITEM_BYTES {
            return Some(whole);
        }
        if let Some(progress) = &progress {
            let room = ITEM_BYTES.saturating_sub(task_line(&work, Some("")).len() + need + 1);
            if room > MARK_BYTES {
                return Some(task_line(&work, Some(&end_within(progress, room))));
            }
        }
        let room = ITEM_BYTES.saturating_sub(task_line("", None).len() + need + 1);
        (room > MARK_BYTES).then(|| task_line(&start_within(&work, room), None))
    };
    // The first request's question with all its ids, else its question alone, else neither.
    let needs = record
        .pending
        .first()
        .map(|interaction| {
            let question = request_question(interaction).len();
            vec![
                question + request_ids(record, interaction, 0, &interaction.options).len(),
                question,
            ]
        })
        .unwrap_or_default();
    let mut line = needs
        .into_iter()
        .chain([0])
        .find_map(fitted)
        .unwrap_or_else(|| task_line("", None));
    let continued = format!("- {who} ({id}), further requests:");
    let room = ITEM_BYTES.saturating_sub(continued.len());
    let mut parts = Vec::new();
    for interaction in &record.pending {
        // The question goes beside the task when it fits there, with what ids fit too.
        let first_room = ITEM_BYTES.saturating_sub(line.len());
        for segment in request_segments(record, interaction, first_room, room) {
            if line.len() + segment.len() >= ITEM_BYTES && line != continued {
                parts.push(std::mem::replace(&mut line, continued.clone()));
            }
            line.push_str(&segment);
        }
    }
    parts.push(line);
    let block = parts.remove(0);
    (block, parts)
}

/// The bytes of the mark a text shortened by bytes carries.
const MARK_BYTES: usize = '…'.len_utf8();

/// The end of `text` within `limit` bytes, marked when shortened.
fn end_within(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut start = text.len() - limit.saturating_sub(MARK_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// The start of `text` within `limit` bytes, marked when shortened.
fn start_within(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit.saturating_sub(MARK_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// What `interaction` asks the user, with its choices.
fn request_question(interaction: &PendingInteraction) -> String {
    let title = beginning(
        interaction
            .title
            .as_deref()
            .unwrap_or("an action")
            .trim_end_matches('.'),
        REQUEST_CHARS,
    );
    let choices = interaction
        .options
        .iter()
        .map(|option| option.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        " Waits for the user to decide: {title}. Choices: {}.",
        beginning(&choices, CHOICES_CHARS)
    )
}

/// What `interaction` asks and the ids that answer it, as segments that fit where whole ids
/// allow: the question with as many options' ids as fit in `first_room` (or, failing that, in
/// `room`), then the other options' ids in segments of less than `room` bytes.
fn request_segments(
    record: &DelegationRecord,
    interaction: &PendingInteraction,
    first_room: usize,
    room: usize,
) -> Vec<String> {
    let options = &interaction.options;
    let ids = |from: usize, to: usize| request_ids(record, interaction, from, &options[from..to]);
    let mut segments = Vec::new();
    let mut prefix = start_within(&request_question(interaction), room.saturating_sub(1));
    let mut taken = 0;
    // The question with its first option's ids stays beside the task when it fits there.
    let mut limit = if prefix.len() + ids(0, options.len().min(1)).len() < first_room {
        first_room
    } else {
        // Fast thinking reads only the task's first item. Keep its question there even
        // when the ids need a further item of their own.
        if prefix.len() < first_room || prefix.len() + ids(0, options.len().min(1)).len() >= room {
            segments.push(std::mem::take(&mut prefix));
        }
        room
    };
    loop {
        // As many of the remaining options as fit, and always at least one.
        let mut count = (options.len() - taken).min(1);
        while taken + count < options.len()
            && prefix.len() + ids(taken, taken + count + 1).len() < limit
        {
            count += 1;
        }
        segments.push(format!("{prefix}{}", ids(taken, taken + count)));
        taken += count;
        if taken >= options.len() {
            return segments;
        }
        prefix = String::new();
        limit = room;
    }
}

/// The ids that answer `interaction` with `options`, the options from position `from` on: the
/// delegation's and the request's, and each option's handle, which `respond` takes, with its name
/// and kind.
fn request_ids(
    record: &DelegationRecord,
    interaction: &PendingInteraction,
    from: usize,
    options: &[InteractionOption],
) -> String {
    #[derive(serde::Serialize)]
    struct Request<'a> {
        delegation_id: &'a str,
        interaction_id: &'a str,
        options: Vec<Choice>,
    }
    #[derive(serde::Serialize)]
    struct Choice {
        option_id: String,
        name: String,
        kind: String,
    }
    let request = Request {
        delegation_id: &record.id,
        interaction_id: &interaction.id,
        options: options
            .iter()
            .enumerate()
            .map(|(position, option)| Choice {
                option_id: ExecutorManager::option_handle(from + position),
                name: beginning(&option.name, OPTION_NAME_CHARS),
                kind: beginning(&option.kind, OPTION_NAME_CHARS),
            })
            .collect(),
    };
    format!(
        " Its ids: {}",
        serde_json::to_string(&request).unwrap_or_default()
    )
}

/// News of background work as a further call of the one that started it and its
/// source-labelled result, on live delivery and replay alike: the call id extends the original
/// one, unique to this news. The pair offers and runs no tool.
pub(crate) fn work_entries(call: &WorkCall, text: String) -> Vec<codex_history::entry::NewEntry> {
    use codex_history::entry::EntryBody;
    use codex_history::entry::NewEntry;
    use codex_history::entry::ToolCallEntry;
    use codex_history::entry::ToolKind;
    use codex_history::entry::ToolOutput;
    use codex_history::entry::ToolResultEntry;
    // JT's record outlives the process, so a counter could repeat; the random part of a new id
    // cannot.
    let unique = uuid::Uuid::now_v7().simple().to_string();
    let call_id = format!("{}_update_{}", call.call_id, &unique[unique.len() - 12..]);
    let name = call.tool;
    [
        EntryBody::ToolCall(ToolCallEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.clone()),
            name: name.to_string(),
            namespace: None,
            arguments: call.arguments.clone(),
            encrypted_arguments: None,
            thought_signature: None,
        }),
        EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id),
            name: Some(name.to_string()),
            namespace: None,
            output: ToolOutput::Text(text),
            success: Some(true),
        }),
    ]
    .into_iter()
    .map(|body| {
        let mut entry = NewEntry::new(body);
        entry.assign_missing_id();
        entry
    })
    .collect()
}

/// Which requests each real user input can answer: the requests pending when the user began
/// speaking or typing. Words that began before a request existed never answer it; a request
/// raised later needs the user's next words.
#[derive(Default)]
pub struct UserAnswers {
    state: std::sync::Mutex<UserAnswersState>,
}

#[derive(Default)]
struct UserAnswersState {
    /// The requests pending at the user's latest input: only these it answers.
    latest_input: HashSet<String>,
    /// How many inputs the user has begun: the latest one's number.
    inputs: u64,
    /// JT's own requests still open (a schedule proposal, a question of the active turn), by
    /// key.
    open: HashSet<String>,
}

impl UserAnswers {
    pub(crate) fn of(session: &Session) -> Arc<Self> {
        Self::of_thread(&session.services.thread_extension_data)
    }

    /// The answers of the thread whose extension data is `thread_store`, for a tool an extension
    /// serves.
    pub fn of_thread(thread_store: &codex_extension_api::ExtensionData) -> Arc<Self> {
        thread_store.get_or_init(Self::default)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, UserAnswersState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The user began saying or typing something while background work waited on `waiting`
    /// (keys from [`waiting_requests`]): it answers those and JT's own open requests.
    pub(crate) fn user_spoke(&self, waiting: impl IntoIterator<Item = String>) {
        let mut state = self.state();
        let mut targets: HashSet<String> = waiting.into_iter().collect();
        targets.extend(state.open.iter().cloned());
        state.latest_input = targets;
        state.inputs += 1;
    }

    /// The user clicked something that asks a question in words of the client's. It is their latest
    /// input, and answers nothing.
    pub(crate) fn user_clicked(&self) {
        let mut state = self.state();
        state.latest_input.clear();
        state.inputs += 1;
    }

    /// Binds the requests `waiting` reads when real speech starts. Transcription may arrive
    /// after a newer request, or be repeated when the connection recovers; neither is new user
    /// input.
    pub(crate) fn observe_voice(
        &self,
        event: &codex_protocol::protocol::RealtimeEvent,
        waiting: impl FnOnce() -> Vec<String>,
    ) {
        if matches!(
            event,
            codex_protocol::protocol::RealtimeEvent::InputAudioSpeechStarted(_)
        ) {
            self.user_spoke(waiting());
        }
    }

    /// Whether the user's latest input answers request `interaction` of delegation `delegation`.
    pub(crate) fn answered(&self, delegation: &str, interaction: &str) -> bool {
        self.answered_request(&work_request(delegation, interaction))
    }

    /// JT's own request `key` (any request JT puts to the user, under a key of its own) is open:
    /// the user's next words can answer it.
    pub(crate) fn put(&self, key: &str) {
        self.state().open.insert(key.to_string());
    }

    /// Whether the request `key` was pending when the user's latest input began.
    pub fn answered_request(&self, key: &str) -> bool {
        self.state().latest_input.contains(key)
    }

    /// The user's latest input, when it can answer the request `key`.
    pub fn input_answering(&self, key: &str) -> Option<UserInput> {
        let state = self.state();
        state
            .latest_input
            .contains(key)
            .then_some(UserInput(state.inputs))
    }

    /// `input` has answered one request, so it answers no other that was pending with it. A
    /// newer input keeps what it can answer.
    pub fn spend(&self, input: UserInput) {
        let mut state = self.state();
        if state.inputs == input.0 {
            state.latest_input.clear();
        }
    }

    /// JT's own request `key` is open while the returned guard lives: the user's words that
    /// begin meanwhile can answer it, and later words cannot.
    pub fn open_while(self: Arc<Self>, key: String) -> OpenRequest {
        self.put(&key);
        OpenRequest { answers: self, key }
    }
}

/// One of the user's inputs, by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserInput(u64);

/// A request of JT's own that is open until this is dropped.
pub struct OpenRequest {
    answers: Arc<UserAnswers>,
    key: String,
}

impl Drop for OpenRequest {
    fn drop(&mut self) {
        self.answers.state().open.remove(&self.key);
    }
}

/// The key request `interaction` of delegation `delegation` is answered under.
pub(crate) fn work_request(delegation: &str, interaction: &str) -> String {
    format!("{delegation}/{interaction}")
}

/// The key the question call `call_id` of turn `turn_id` put to the user is answered under.
pub(crate) fn turn_question(turn_id: &str, call_id: &str) -> String {
    format!("question:{turn_id}/{call_id}")
}

/// The keys of the requests `record` waits on.
pub(crate) fn waiting_in(record: &DelegationRecord) -> impl Iterator<Item = String> + '_ {
    record
        .pending
        .iter()
        .map(|interaction| work_request(&record.id, &interaction.id))
}

/// The requests background work waits on now, under their keys: the executor manager's, whether
/// or not this session has followed the work.
pub(crate) fn waiting_requests(manager: &ExecutorManager) -> Vec<String> {
    manager
        .list()
        .unwrap_or_else(|error| {
            tracing::warn!("could not read delegations for the user's answers: {error}");
            Vec::new()
        })
        .iter()
        .flat_map(waiting_in)
        .collect()
}

/// The user began saying or typing something in `session`: it can answer the requests pending
/// now.
pub(crate) async fn user_input(session: &Session) {
    let config = session.get_config().await;
    let manager =
        crate::executors::manager(&config.codex_home, config.executor_adapters_dir.as_deref());
    UserAnswers::of(session).user_spoke(waiting_requests(&manager));
}

/// Starts this session's inbox feed for the data folder's work, once for the session's lifetime.
pub(crate) fn watch(session: &Arc<Session>, manager: &ExecutorManager) {
    session.executor_notices.get_or_init(|| {
        let session = Arc::downgrade(session);
        let feed_manager = manager.clone();
        AbortOnDropHandle::new(tokio::spawn(async move {
            // Callers with no app-server start the data folder's inbox feed here.
            if let Some(session) = session.upgrade() {
                feed_inbox(
                    session.get_config().await.codex_home.as_path(),
                    &feed_manager,
                );
            }
        }))
    });
}

// The inbox: every piece of news is kept, whoever hears it.

/// Where a data folder keeps its inbox.
const INBOX_FOLDER: &str = "inbox";
/// How much of the work an item's title carries.
const TITLE_CHARS: usize = 120;

/// What a change of background work does to the inbox.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum InboxNews {
    /// News to keep: a finish, or a request waiting for the user.
    Raise(NewItem),
    /// The work failed with this cause: one incident per cause.
    Fail {
        source: String,
        cause: String,
        item: NewItem,
    },
    /// The waiting request was answered or withdrawn.
    Resolve { item: String },
    /// Every waiting item whose key starts with `prefix` no longer waits.
    ResolveAll { prefix: String },
    /// The work finished: its failure, if any, is over.
    Clear { source: String },
}

fn source(record: &DelegationRecord) -> String {
    format!("delegation/{}", record.id)
}

fn interrupted_prefix(delegation: &str) -> String {
    format!("delegation/{delegation}/interrupted/")
}

/// Whether interrupted `record` can only be retried: JT's own agents' tasks (`computer_use`,
/// `browser_use`) start over, as the task view offers them.
fn retry_only(record: &DelegationRecord) -> bool {
    codex_executor::executor(&record.executor).is_some_and(|executor| executor.in_process)
}

/// The item asking the user to resume or retry work JT stopped while it worked (only to retry
/// JT's own agents' tasks); one per interruption, by the time the record was last saved.
fn interrupted_item(record: &DelegationRecord, caller: Option<&DelegationRecord>) -> NewItem {
    let who = titled(record, caller);
    NewItem {
        body: format!(
            "{}\"{}\": JT stopped while it worked. {}",
            for_caller(caller),
            beginning(&record.instruction, TITLE_CHARS),
            if retry_only(record) {
                "Retry it."
            } else {
                "Resume or retry it."
            }
        ),
        conversation_id: record.conversation_id.clone(),
        delegation_id: Some(record.id.clone()),
        ..NewItem::new(
            format!("{}{}", interrupted_prefix(&record.id), record.updated_at),
            ItemKind::Waiting,
            format!("{who} was interrupted"),
        )
    }
}

fn waiting_key(delegation: &str, interaction: &str) -> String {
    format!("delegation/{delegation}/waiting/{interaction}")
}

/// The inbox's news for what changed between `before` and `now`, as `notice()` tells it to
/// voice: a new request, a finish, a failure; and a request no longer pending is resolved. A
/// coding agent's task is kept as its `caller`'s.
pub(crate) fn inbox_news(
    before: Option<&DelegationRecord>,
    now: &DelegationRecord,
    caller: Option<&DelegationRecord>,
) -> Vec<InboxNews> {
    let who = titled(now, caller);
    let work = format!(
        "{}\"{}\"",
        for_caller(caller),
        beginning(&now.instruction, TITLE_CHARS)
    );
    let item = |key: String, kind: ItemKind, title: String, body: String| NewItem {
        body,
        conversation_id: now.conversation_id.clone(),
        delegation_id: Some(now.id.clone()),
        ..NewItem::new(key, kind, title)
    };
    let mut news = Vec::new();
    let pending: HashSet<&str> = now
        .pending
        .iter()
        .map(|interaction| interaction.id.as_str())
        .collect();
    let known: HashSet<&str> = before
        .map(|before| {
            before
                .pending
                .iter()
                .map(|interaction| interaction.id.as_str())
                .collect()
        })
        .unwrap_or_default();
    for gone in known.difference(&pending) {
        news.push(InboxNews::Resolve {
            item: codex_inbox::item_id(&waiting_key(&now.id, gone)),
        });
    }
    for interaction in now
        .pending
        .iter()
        .filter(|interaction| !known.contains(interaction.id.as_str()))
    {
        let title = beginning(
            interaction
                .title
                .as_deref()
                .unwrap_or("an action")
                .trim_end_matches('.'),
            REQUEST_CHARS,
        );
        let choices = interaction
            .options
            .iter()
            .map(|option| option.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        news.push(InboxNews::Raise(NewItem {
            request_id: Some(interaction.id.clone()),
            ..item(
                waiting_key(&now.id, &interaction.id),
                ItemKind::Waiting,
                format!("{who} waits for you"),
                format!(
                    "{work}: {title}. Choices: {}.{}",
                    beginning(&choices, CHOICES_CHARS),
                    interaction
                        .draft
                        .as_ref()
                        .map(|draft| format!("\n\n{}", draft_text(draft)))
                        .unwrap_or_default()
                ),
            )
        }));
    }
    let was = before.map(|before| before.status);
    // Interrupted work waits for the user until it runs again, is stopped or ends otherwise.
    if was == Some(DelegationStatus::Interrupted) && now.status != DelegationStatus::Interrupted {
        news.push(InboxNews::ResolveAll {
            prefix: interrupted_prefix(&now.id),
        });
    }
    if newly_interrupted(was, now) {
        news.push(InboxNews::Raise(interrupted_item(now, caller)));
    }
    // A blocked goal waits for the user until it goes on, or the work is stopped.
    if before.is_some_and(blocked) && !blocked(now) {
        news.push(InboxNews::ResolveAll {
            prefix: blocked_prefix(&now.id),
        });
    }
    // So does a goal JT paused, until it is resumed or stopped.
    if before.and_then(judge_paused).is_some() && judge_paused(now).is_none() {
        news.push(InboxNews::ResolveAll {
            prefix: goal_paused_prefix(&now.id),
        });
    }
    match now.status {
        DelegationStatus::Idle if finished(was, now) => {
            let said = now
                .last_message
                .as_deref()
                .map(|message| shortened(message, MESSAGE_CHARS))
                .unwrap_or_default();
            let key = |what: &str| format!("delegation/{}/{what}/{}", now.id, now.updated_at);
            // A goal's end is its one item, named by how it ended.
            let ended = goal_end(now).map(|end| match end {
                GoalStatus::Blocked => (key("blocked"), ItemKind::Waiting, "is blocked"),
                GoalStatus::BudgetLimited => {
                    (key("out-of-budget"), ItemKind::Finished, "is out of budget")
                }
                GoalStatus::UsageLimited => {
                    (key("out-of-usage"), ItemKind::Finished, "is out of usage")
                }
                GoalStatus::Complete | GoalStatus::Active | GoalStatus::Paused => {
                    (key("met"), ItemKind::Finished, "is met")
                }
            });
            if let Some((key, kind, end)) = ended {
                let why = goal_end_reason(now)
                    .map(|reason| format!("{}\n", beginning(reason, ERROR_CHARS)))
                    .unwrap_or_default();
                let mut body = format!("{work}\n{why}{said}");
                if let Some(report) = budget_report(now) {
                    body.push_str(&format!("\n{report}"));
                }
                news.push(InboxNews::Clear {
                    source: source(now),
                });
                news.push(InboxNews::Raise(item(
                    key,
                    kind,
                    format!("{who}'s goal {end}"),
                    body,
                )));
            // What JT's own worker said its task came to, from the receipt its result ends with.
            } else if let Some(receipt) = Receipt::of(now).filter(Receipt::failed) {
                let cause = receipt.message;
                news.push(InboxNews::Fail {
                    source: source(now),
                    cause: cause.to_string(),
                    item: item(
                        key("failed"),
                        ItemKind::Failed,
                        format!("{who} could not finish"),
                        format!("{work}\n{said}"),
                    ),
                });
            } else {
                news.push(InboxNews::Clear {
                    source: source(now),
                });
                news.push(InboxNews::Raise(item(
                    key("finished"),
                    ItemKind::Finished,
                    format!("{who} finished"),
                    format!("{work}\n{said}"),
                )));
            }
        }
        DelegationStatus::Failed if was != Some(DelegationStatus::Failed) => {
            let cause = now.last_error.as_deref().unwrap_or("failed");
            news.push(InboxNews::Fail {
                source: source(now),
                cause: cause.to_string(),
                item: item(
                    format!("delegation/{}/failed/{}", now.id, now.updated_at),
                    ItemKind::Failed,
                    format!("{who} could not finish"),
                    format!("{work}\n{}", beginning(cause, ERROR_CHARS)),
                ),
            });
        }
        // A goal JT paused waits for the user's resume, with the reason.
        DelegationStatus::Paused if was != Some(DelegationStatus::Paused) => {
            if let Some(reason) = judge_paused(now) {
                news.push(InboxNews::Raise(item(
                    format!("{}{}", goal_paused_prefix(&now.id), now.updated_at),
                    ItemKind::Waiting,
                    format!("{who}'s goal is paused"),
                    format!("{work}\n{}", beginning(reason, ERROR_CHARS)),
                )));
            }
        }
        _ => {}
    }
    news
}

/// `now` as its finish is told, when it is a coding agent's finish: its report ends with what
/// JT's agents spent on its tasks among `records`, in all.
fn with_tasks_spent(
    before: Option<&DelegationRecord>,
    now: &DelegationRecord,
    records: &HashMap<String, DelegationRecord>,
) -> Option<DelegationRecord> {
    if !finished(before.map(|before| before.status), now) {
        return None;
    }
    let spent = crate::agent_tools_host::tasks_spent(now, records.values())?;
    let report = format!(
        "Its tasks through JT's agents: {}, taking {} steps and {} tokens in all.",
        spent.tasks, spent.steps, spent.tokens
    );
    let mut told = now.clone();
    told.last_message = Some(match &now.last_message {
        Some(message) => format!("{message}\n\n{report}"),
        None => report,
    });
    Some(told)
}

/// Keeps the news; the items it raised, which wait for their delivery. A repeated failure
/// raises none: it is not delivered again.
fn keep(inbox: &Inbox, news: Vec<InboxNews>) -> Vec<InboxItem> {
    let mut raised = Vec::new();
    for news in news {
        let kept = match news {
            InboxNews::Raise(item) => inbox.raise(item).map(|item| raised.extend(item)),
            InboxNews::Fail {
                source,
                cause,
                item,
            } => inbox
                .raise_failure(&source, &cause, item)
                .map(|news| match news {
                    Some(codex_inbox::FailureNews::New(item)) => raised.push(item),
                    Some(codex_inbox::FailureNews::Repeated(_)) | None => {}
                }),
            InboxNews::Resolve { item } => inbox.resolve(&item).map(drop),
            InboxNews::ResolveAll { prefix } => inbox.list().and_then(|items| {
                items
                    .iter()
                    .filter(|item| !item.resolved && item.key.starts_with(&prefix))
                    .try_for_each(|item| inbox.resolve(&item.id).map(drop))
            }),
            InboxNews::Clear { source } => inbox.clear_failure(&source),
        };
        if let Err(error) = kept {
            tracing::warn!("could not keep background news in the inbox: {error}");
        }
    }
    raised
}

fn set_delivery(inbox: &Inbox, id: &str, delivery: Delivery) {
    if let Err(error) = inbox.set_delivery(id, delivery) {
        tracing::warn!("could not record how news reached the user: {error}");
    }
}

/// An item its work's change did not deliver, decided by JT's code, never a model: one still
/// waiting for its delivery is spoken when it is background work's news back from a snooze and
/// voice runs on its conversation, and is unheard otherwise; one already delivered, silent or
/// snoozed stays as it is.
async fn decide(inbox: &Inbox, manager: &ExecutorManager, item: &InboxItem) {
    if item.delivery != Delivery::Pending {
        return;
    }
    let item = match inbox.get(&item.id) {
        Ok(Some(stored))
            if stored.delivery == Delivery::Pending && stored.snoozed_until.is_none() =>
        {
            stored
        }
        Ok(_) => return,
        Err(error) => {
            tracing::warn!("could not read the inbox: {error}");
            return;
        }
    };
    let voice = match item.conversation_id.as_deref() {
        Some(conversation) if !item.resolved => live_voice(conversation).await,
        _ => None,
    };
    match (voice, kept_news(manager, &item)) {
        (Some(session), Some((call, text))) => {
            speak(inbox, &session, &item.id, call, text).await;
        }
        _ => set_delivery(inbox, &item.id, Delivery::Unheard),
    }
}

/// Gives `item`'s news to `session`'s voice, which tells the user in a report that calls no
/// tools.
async fn speak(inbox: &Inbox, session: &Arc<Session>, item: &str, call: WorkCall, text: String) {
    set_delivery(inbox, item, Delivery::Speaking);
    given_to_voice(item, inbox);
    crate::realtime_conversation::handle_work_report(
        session,
        NOTICE_SUBMISSION.to_string(),
        call,
        text,
    )
    .await;
}

/// `item`'s news as voice is given it after the change it tells of, with the call that started
/// its work; none when it is not background work's.
fn kept_news(manager: &ExecutorManager, item: &InboxItem) -> Option<(WorkCall, String)> {
    let record = manager.get(item.delegation_id.as_deref()?).ok()?;
    // Waiting items can carry a draft: preserve its exact field text on replay.
    let body = if item.kind == ItemKind::Waiting {
        item.body.clone()
    } else {
        item.body.replace('\n', " ")
    };
    let text = format!("Background work's news, as data: {}. {body}", item.title);
    Some((WorkCall::of(&record).about(item.id.clone()), text))
}

/// Conversations voice runs on, by conversation id: voice's start registers its session.
fn voices() -> std::sync::MutexGuard<'static, HashMap<String, std::sync::Weak<Session>>> {
    static VOICES: OnceLock<Mutex<HashMap<String, std::sync::Weak<Session>>>> = OnceLock::new();
    VOICES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Items voice was given, by id, with the inbox that keeps them.
fn spoken() -> std::sync::MutexGuard<'static, HashMap<String, Inbox>> {
    static SPOKEN: OnceLock<Mutex<HashMap<String, Inbox>>> = OnceLock::new();
    SPOKEN
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Voice is given the news kept in `inbox` as `item`.
pub(crate) fn given_to_voice(item: &str, inbox: &Inbox) {
    spoken().insert(item.to_string(), inbox.clone());
}

/// Voice started on `session`'s conversation: its news goes to voice while voice runs.
pub(crate) fn voice_started(session: &Arc<Session>) {
    voices().insert(session.thread_id.to_string(), Arc::downgrade(session));
}

/// The session whose voice runs on `conversation` now.
async fn live_voice(conversation: &str) -> Option<Arc<Session>> {
    let session = voices()
        .get(conversation)
        .and_then(std::sync::Weak::upgrade)?;
    session
        .conversation
        .running_state()
        .await
        .is_some()
        .then_some(session)
}

/// The sessions whose voice runs on the data folder `data_folder` now.
pub(crate) async fn voices_in(data_folder: &Path) -> Vec<Arc<Session>> {
    let conversations = voices().keys().cloned().collect::<Vec<_>>();
    let mut live = Vec::new();
    for conversation in conversations {
        if let Some(session) = live_voice(&conversation).await
            && session.get_config().await.codex_home.as_path() == data_folder
        {
            live.push(session);
        }
    }
    live
}

/// Whether the news kept as inbox item `item` asks the user for something that no longer waits
/// for them: it was answered, however that was, withdrawn, its review expired, or the user took
/// the work over. `manager` says what its work waits on now, before the inbox has followed it.
pub(crate) fn no_longer_waits(item: &str, manager: Option<&ExecutorManager>) -> bool {
    let Some(inbox) = spoken().get(item).cloned() else {
        return false;
    };
    let Ok(Some(item)) = inbox.get(item) else {
        return false;
    };
    if item.kind != ItemKind::Waiting {
        return false;
    }
    if item.resolved {
        return true;
    }
    let Some(Ok(record)) = manager
        .zip(item.delegation_id.as_deref())
        .map(|(manager, delegation)| manager.get(delegation))
    else {
        return false;
    };
    match &item.request_id {
        Some(request) => {
            record.holder == codex_executor::Holder::User
                || !record.pending.iter().any(|interaction| {
                    interaction.id == *request
                        && interaction.draft.as_ref().is_none_or(|draft| {
                            !codex_executor::review_expired(
                                draft.expires_at,
                                codex_executor::now_millis(),
                            )
                        })
                })
        }
        None => {
            record.status != DelegationStatus::Interrupted
                && !blocked(&record)
                && judge_paused(&record).is_none()
        }
    }
}

/// News voice gave in a reply whose audio played: the user heard it, and it is read.
pub(crate) fn news_heard(items: &[String]) {
    for id in items {
        let inbox = spoken().remove(id);
        if let Some(inbox) = inbox {
            set_delivery(&inbox, id, Delivery::Heard);
        }
    }
}

/// News voice was given but the user did not hear: refused, or its reply played no audio.
pub(crate) fn news_unheard(items: &[String]) {
    for id in items {
        let inbox = spoken().get(id).cloned();
        if let Some(inbox) = inbox {
            set_delivery(&inbox, id, Delivery::Unheard);
        }
    }
}

/// The news of `conversation`'s background work that the user has not heard, read or answered,
/// oldest first, for voice starting on it: the reply to the user's next input gives it, as
/// further results of the calls that started the work. Items with no delegation have no call to
/// carry them and stay in the inbox.
pub(crate) fn unheard_news(
    codex_home: &Path,
    manager: &ExecutorManager,
    conversation: &str,
) -> Vec<(WorkCall, String)> {
    let inbox = Inbox::open(codex_home.join(INBOX_FOLDER));
    let mut items = match inbox.list() {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!("could not read the inbox: {error}");
            return Vec::new();
        }
    };
    items.reverse();
    items
        .into_iter()
        .filter(|item| {
            item.delivery == Delivery::Unheard
                && !item.read
                && !item.resolved
                && item.conversation_id.as_deref() == Some(conversation)
        })
        .filter_map(|item| {
            let news = kept_news(manager, &item)?;
            spoken().insert(item.id, inbox.clone());
            Some(news)
        })
        .collect()
}

/// How a new item reaches the user, decided by JT's code from the item and the voice state:
/// spoken when voice runs on its conversation and tells it, otherwise unheard; one already
/// delivered, or silent, keeps its delivery.
fn delivery(item: &InboxItem, voice_runs: bool, told: bool) -> Option<Delivery> {
    if item.delivery != Delivery::Pending {
        return None;
    }
    Some(if voice_runs && told {
        Delivery::Speaking
    } else {
        Delivery::Unheard
    })
}

/// Delivers the items `now`'s change raised: when voice runs on their conversation, the first
/// goes to voice as the change's news and is being spoken; any other is unheard. A coding
/// agent's task's result is kept silent while its `caller`'s turn runs: the caller has it.
async fn deliver(
    inbox: &Inbox,
    raised: Vec<InboxItem>,
    before: Option<&DelegationRecord>,
    now: &DelegationRecord,
    caller: Option<&DelegationRecord>,
) {
    if raised.is_empty() {
        return;
    }
    let voice = match now.conversation_id.as_deref() {
        Some(conversation) => live_voice(conversation).await,
        None => None,
    };
    let mut text = notice(before, now, caller);
    for item in raised {
        // The caller reads the result itself and reports it; a wait is the user's all the same.
        if matches!(item.kind, ItemKind::Finished | ItemKind::Failed)
            && caller.is_some_and(|caller| caller.status.is_working())
        {
            if item.delivery == Delivery::Pending {
                set_delivery(inbox, &item.id, Delivery::Silent);
            }
            continue;
        }
        match delivery(&item, voice.is_some(), text.is_some()) {
            Some(Delivery::Speaking) => {
                let (Some(session), Some(text)) = (&voice, text.take()) else {
                    continue;
                };
                let call = WorkCall::of(now).about(item.id.clone());
                speak(inbox, session, &item.id, call, text).await;
            }
            Some(delivery) => set_delivery(inbox, &item.id, delivery),
            None => {}
        }
    }
}

/// Waiting requests and interruptions answered or withdrawn while no listener ran.
fn resolve_withdrawn(inbox: &Inbox, records: &HashMap<String, DelegationRecord>) {
    let items = match inbox.list() {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!("could not read the inbox: {error}");
            return;
        }
    };
    for item in items
        .iter()
        .filter(|item| item.kind == ItemKind::Waiting && !item.resolved)
    {
        let Some(delegation) = item.delegation_id.as_deref() else {
            continue;
        };
        let pending = if item
            .key
            .starts_with(&format!("delegation/{delegation}/waiting/"))
        {
            records.get(delegation).is_some_and(|record| {
                record
                    .pending
                    .iter()
                    .any(|interaction| waiting_key(delegation, &interaction.id) == item.key)
            })
        } else if item.key.starts_with(&interrupted_prefix(delegation)) {
            records.get(delegation).is_some_and(|record| {
                record.status == DelegationStatus::Interrupted
                    && item.key
                        == format!("{}{}", interrupted_prefix(delegation), record.updated_at)
            })
        } else {
            continue;
        };
        if !pending {
            keep(
                inbox,
                vec![InboxNews::Resolve {
                    item: item.id.clone(),
                }],
            );
        }
    }
}

/// The coding agent whose task `record` is, as last seen.
fn caller_of<'a>(
    record: &DelegationRecord,
    records: &'a HashMap<String, DelegationRecord>,
) -> Option<&'a DelegationRecord> {
    records.get(record.parent_id.as_deref()?)
}

fn records_by_id(manager: &ExecutorManager) -> HashMap<String, DelegationRecord> {
    manager
        .list()
        .unwrap_or_else(|error| {
            tracing::warn!("could not read delegations for the inbox: {error}");
            Vec::new()
        })
        .into_iter()
        .map(|record| (record.id.clone(), record))
        .collect()
}

/// Keeps and delivers one change, using the same comparison for its inbox item and voice.
async fn deliver_change(
    inbox: &Inbox,
    before: Option<&DelegationRecord>,
    record: &DelegationRecord,
    records: &HashMap<String, DelegationRecord>,
) {
    let caller = caller_of(record, records);
    let told = with_tasks_spent(before, record, records);
    let told = told.as_ref().unwrap_or(record);
    let raised = keep(inbox, inbox_news(before, told, caller));
    deliver(inbox, raised, before, told, caller).await;
}

/// The most times a catch-up reads the records because work changed while they were read.
const MAX_CATCH_UP_READS: usize = 8;

/// Whether the listener has reconciled the gap or must continue after yielding.
#[derive(Debug, PartialEq, Eq)]
enum CatchUp {
    Complete,
    Pending,
}

/// After a gap, consume retained changes in order before reconciling the latest records.
/// Otherwise older buffered turns can repeat the finish already recovered from a snapshot.
async fn catch_up(
    inbox: &Inbox,
    manager: &ExecutorManager,
    seen: &mut HashMap<String, DelegationRecord>,
    work: &mut tokio::sync::broadcast::Receiver<DelegationEvent>,
) -> CatchUp {
    catch_up_with(inbox, || records_by_id(manager), seen, work).await
}

/// `catch_up`, with the latest records from `read`.
async fn catch_up_with(
    inbox: &Inbox,
    mut read: impl FnMut() -> HashMap<String, DelegationRecord>,
    seen: &mut HashMap<String, DelegationRecord>,
    work: &mut tokio::sync::broadcast::Receiver<DelegationEvent>,
) -> CatchUp {
    use tokio::sync::broadcast::error::TryRecvError;

    // The latest read, until a change that came after it makes it out of date.
    let mut latest = None;
    let mut reads = 0;
    loop {
        match work.try_recv() {
            Ok(DelegationEvent::Changed(record)) => {
                let before = before_the_gap(seen.get(&record.id), &record);
                deliver_change(inbox, before.as_ref(), &record, seen).await;
                seen.insert(record.id.clone(), *record);
                latest = None;
            }
            // Progress alone cannot change the state that raises an inbox item.
            Ok(DelegationEvent::Update { .. }) => {}
            // A lost event may have changed a record after the cached read.
            Err(TryRecvError::Lagged(_)) => latest = None,
            Err(TryRecvError::Empty | TryRecvError::Closed) => {
                let now = match latest.take() {
                    Some(now) => now,
                    None => {
                        if reads == MAX_CATCH_UP_READS {
                            // Keep recovery pending instead of reconciling a snapshot ahead
                            // of retained events, which could report the same finish twice.
                            return CatchUp::Pending;
                        }
                        reads += 1;
                        latest = Some(read());
                        // Changes that arrived during every read come first, including
                        // the last permitted read of this pass.
                        continue;
                    }
                };
                for record in now.values() {
                    let before = before_the_gap(seen.get(&record.id), record);
                    deliver_change(inbox, before.as_ref(), record, &now).await;
                }
                *seen = now;
                return CatchUp::Complete;
            }
        }
    }
}

/// The data folder's inbox, kept by one listener in the process whether or not any
/// conversation is loaded: each finish, failure and request of its background work becomes an
/// item, and each new item's delivery is decided. Interrupted work also raises its waiting item
/// at startup; waits withdrawn meanwhile are resolved.
pub fn feed_inbox(codex_home: &Path, manager: &ExecutorManager) -> Inbox {
    static FEEDS: OnceLock<Mutex<HashMap<PathBuf, tokio::task::JoinHandle<()>>>> = OnceLock::new();
    let inbox = Inbox::open(codex_home.join(INBOX_FOLDER));
    let mut feeds = FEEDS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if feeds
        .get(codex_home)
        .is_some_and(|feed| !feed.is_finished())
    {
        return inbox;
    }
    let mut work = manager.subscribe();
    let mut items = inbox.subscribe();
    let mut seen = records_by_id(manager);
    resolve_withdrawn(&inbox, &seen);
    // Work JT stopped while it worked, also by a crash, waits for the user; an interruption
    // already in the inbox is not raised again.
    for record in seen.values() {
        if record.status == DelegationStatus::Interrupted {
            let caller = caller_of(record, &seen);
            keep(
                &inbox,
                vec![InboxNews::Raise(interrupted_item(record, caller))],
            );
        }
    }
    // A prior process may have stored an item before deciding its delivery, or ended while its
    // voice was telling one: no voice runs before this listener, so neither was heard.
    match inbox.list() {
        Ok(all) => all
            .iter()
            .filter(|item| matches!(item.delivery, Delivery::Pending | Delivery::Speaking))
            .for_each(|item| set_delivery(&inbox, &item.id, Delivery::Unheard)),
        Err(error) => tracing::warn!("could not read the inbox: {error}"),
    }
    let manager = manager.clone();
    let feed = inbox.clone();
    feeds.insert(
        codex_home.to_path_buf(),
        tokio::spawn(async move {
            let mut recovery = CatchUp::Complete;
            loop {
                tokio::select! {
                    // Bound each recovery pass and let inbox decisions and other tasks run
                    // before retrying. Work events stay on the catch-up path until reconciled.
                    _ = tokio::task::yield_now(), if recovery == CatchUp::Pending => {
                        recovery = catch_up(&feed, &manager, &mut seen, &mut work).await;
                    },
                    event = work.recv(), if recovery == CatchUp::Complete => match event {
                        Ok(DelegationEvent::Changed(record)) => {
                            deliver_change(&feed, seen.get(&record.id), &record, &seen).await;
                            seen.insert(record.id.clone(), *record);
                        }
                        Ok(DelegationEvent::Update { .. }) => {}
                        // Changes were missed: what changed since is read whole.
                        Err(RecvError::Lagged(_)) => {
                            recovery = catch_up(&feed, &manager, &mut seen, &mut work).await;
                        }
                        Err(RecvError::Closed) => break,
                    },
                    event = items.recv() => match event {
                        Ok(InboxEvent::Changed(item)) => decide(&feed, &manager, &item).await,
                        Ok(InboxEvent::Removed(_)) => {}
                        Err(RecvError::Lagged(_)) => match feed.list() {
                            Ok(all) => {
                                for item in &all {
                                    decide(&feed, &manager, item).await;
                                }
                            }
                            Err(error) => tracing::warn!("could not read the inbox: {error}"),
                        },
                        Err(RecvError::Closed) => break,
                    },
                }
            }
        }),
    );
    inbox
}

#[cfg(test)]
#[path = "executor_notices_tests.rs"]
mod tests;
