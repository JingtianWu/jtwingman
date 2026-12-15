//! JT's own loop toward a goal, for an executor that offers no goal control of its own (Claude
//! Code, Gemini CLI); Codex runs its goals itself. After each turn the conversation's judge reads
//! the executor's latest reply against the goal and its completion contract: done ends the goal
//! met, blocked ends it blocked and never done, and otherwise JT sends the executor on with the
//! judge's reason, up to a budget of turns. A judge that keeps failing pauses the goal, so a
//! broken judge cannot spend every turn.

use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use crate::AcpClient;
use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::ExecutorManager;
use crate::GoalContract;
use crate::GoalJudge;
use crate::GoalLoop;
use crate::GoalRecord;
use crate::GoalStatus;
use crate::GoalVerdict;
use crate::Judgement;
use crate::Strategy;
use crate::manager::Live;
use crate::manager::begin_turn;
use crate::now_millis;
use crate::protocol::ContentBlock;
use crate::protocol::SessionId;
use tokio_util::sync::CancellationToken;

/// Turns a goal may take, since it was set or resumed, before it ends blocked.
pub(crate) const MAX_TURNS: u32 = 20;
/// The judge's unreadable answers in a row that pause the goal.
const MAX_CONSECUTIVE_PARSE_FAILURES: u32 = 3;
/// The judge's failed calls in a row that pause the goal: a broken sign-in fails every call.
const MAX_CONSECUTIVE_TRANSPORT_FAILURES: u32 = 5;
/// How much of the judge's reason the executor is told.
const REASON_CHARS: usize = 400;
/// What comes before a goal's completion contract in its objective, as `delegate` writes it.
const CONTRACT_HEADING: &str = "\n\nCompletion contract:\n";
/// Why a goal's turn is judged by no judge.
const NO_JUDGE: &str = "goal judge unavailable: JT has no judge for this conversation";

/// Whether JT drives `record`'s goal itself.
pub(crate) fn drives(record: &DelegationRecord) -> bool {
    record.strategy == Strategy::Goal && record.goal_loop.is_some()
}

/// Whether `record`'s goal is one JT drives and ended blocked, by its judge, its turn budget or
/// failed work; the user can resume it as the same goal.
pub(crate) fn ended_blocked(record: &DelegationRecord) -> bool {
    drives(record)
        && record
            .goal
            .is_some_and(|goal| goal.status == GoalStatus::Blocked)
}

/// Whether JT paused `record`'s goal, one it drives, because its judge kept failing: the work and
/// the goal are paused with the reason on the record. The user's own pause gives none.
pub(crate) fn paused_by_jt(record: &DelegationRecord) -> bool {
    record.status == DelegationStatus::Paused
        && drives(record)
        && record
            .goal
            .is_some_and(|goal| goal.status == GoalStatus::Paused)
        && record.last_error.is_some()
}

/// Whether JT goes on with `record`'s goal after a turn: it drives the goal, and the goal is
/// active.
pub(crate) fn goes_on(record: &DelegationRecord) -> bool {
    drives(record)
        && record
            .goal
            .is_some_and(|goal| goal.status == GoalStatus::Active)
}

/// Makes `record`'s goal one JT drives: active, with nothing spent and no turn taken yet.
pub(crate) fn start(record: &mut DelegationRecord) {
    let now = now_millis();
    record.goal = Some(GoalRecord {
        status: GoalStatus::Active,
        token_budget: None,
        tokens_used: 0,
        time_used_seconds: 0,
        created_at: now,
        updated_at: now,
    });
    record.goal_loop = Some(GoalLoop::default());
}

/// The goal set again to new words: active, keeping what it has spent, with a fresh loop.
pub(crate) fn set_again(live: &mut Live) {
    account_time(live);
    let now = now_millis();
    live.record.goal = Some(match live.record.goal {
        Some(goal) => GoalRecord {
            status: GoalStatus::Active,
            updated_at: now,
            ..goal
        },
        None => GoalRecord {
            status: GoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 0,
            created_at: now,
            updated_at: now,
        },
    });
    live.record.goal_loop = Some(GoalLoop::default());
    live.goal_clock = Some(Instant::now());
    // A judgement of the goal's earlier words no longer applies.
    live.goal_ticket = live.goal_ticket.wrapping_add(1);
}

/// The goal resumed: active again, with its turns counted afresh.
pub(crate) fn resume(live: &mut Live) {
    if !drives(&live.record) {
        return;
    }
    live.goal_ticket = live.goal_ticket.wrapping_add(1);
    if let Some(goal) = live.record.goal.as_mut() {
        goal.status = GoalStatus::Active;
        goal.updated_at = now_millis();
    }
    if let Some(state) = live.record.goal_loop.as_mut() {
        state.turns_used = 0;
    }
    live.record.last_error = None;
    live.goal_clock = Some(Instant::now());
}

/// The goal JT ended blocked, resumed by the user as the same goal: active again with its turns
/// counted afresh, and the turn that sends the executor on toward it and its contract, with why
/// it stopped.
pub(crate) fn resume_blocked(live: &mut Live) -> String {
    let reason = live.record.last_error.clone().unwrap_or_default();
    let (goal, contract) = goal_and_contract(&live.record);
    resume(live);
    continuation(&reason, &goal, &contract)
}

/// The goal stops going on as `status`: its time so far is counted, and no more.
pub(crate) fn halt(live: &mut Live, status: GoalStatus) {
    if !drives(&live.record) {
        return;
    }
    // A judgement of a turn before it no longer applies.
    live.goal_ticket = live.goal_ticket.wrapping_add(1);
    account_time(live);
    live.goal_clock = None;
    if let Some(goal) = live.record.goal.as_mut() {
        goal.status = status;
        goal.updated_at = now_millis();
    }
}

/// Adds the whole seconds the goal has been active since it was last counted to its time used.
fn account_time(live: &mut Live) {
    let (Some(since), Some(goal)) = (live.goal_clock.as_mut(), live.record.goal.as_mut()) else {
        return;
    };
    let seconds = since.elapsed().as_secs();
    if seconds == 0 {
        return;
    }
    goal.time_used_seconds = goal
        .time_used_seconds
        .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX));
    goal.updated_at = now_millis();
    *since += Duration::from_secs(seconds);
}

/// The goal as the judge and the executor are told it, and its completion contract: the goal's
/// words without the contract `delegate` wrote below them. A goal set again to other words has no
/// contract.
fn goal_and_contract(record: &DelegationRecord) -> (String, GoalContract) {
    let objective = record
        .goal_objective
        .clone()
        .unwrap_or_else(|| record.instruction.clone());
    let Some(contract) = record
        .contract
        .as_ref()
        .filter(|contract| !contract.is_empty())
    else {
        return (objective, GoalContract::default());
    };
    let written = format!("{CONTRACT_HEADING}{}", contract.block());
    if objective.contains(&written) {
        (objective.replacen(&written, "", 1), contract.clone())
    } else {
        (objective, GoalContract::default())
    }
}

/// A turn of a goal waiting for its judgement.
pub(crate) struct Judging {
    /// The turn it judges; a later turn, pause or stop makes the judgement stale.
    ticket: u64,
    goal: String,
    contract: GoalContract,
    reply: String,
    conversation: Option<String>,
}

/// A turn of the goal ended: its time is counted, the turn too, and it waits for its judgement.
pub(crate) fn judging(live: &mut Live) -> Judging {
    account_time(live);
    if let Some(state) = live.record.goal_loop.as_mut() {
        state.turns_used = state.turns_used.saturating_add(1);
    }
    live.goal_ticket = live.goal_ticket.wrapping_add(1);
    let (goal, contract) = goal_and_contract(&live.record);
    Judging {
        ticket: live.goal_ticket,
        goal,
        contract,
        reply: live.record.last_message.clone().unwrap_or_default(),
        conversation: live.record.conversation_id.clone(),
    }
}

/// A judgement applied to the goal: the turn it began, with its text, or the goal's end.
enum Applied {
    Continue(Option<((Arc<AcpClient>, SessionId), String)>),
    Ended,
}

/// What a judgement leads to.
enum Next {
    /// Send the executor on with this text.
    Continue(String),
    /// The goal ended or paused.
    Ended,
}

/// Applies `judgement` to the goal's loop: its failure counts first, then its verdict, a wait
/// counting as continue. Returns what follows.
fn after_judgement(
    live: &mut Live,
    judgement: Judgement,
    goal: &str,
    contract: &GoalContract,
) -> Next {
    let Some(state) = live.record.goal_loop.as_mut() else {
        return Next::Ended;
    };
    state.consecutive_parse_failures = if judgement.parse_failed {
        state.consecutive_parse_failures.saturating_add(1)
    } else {
        0
    };
    state.consecutive_transport_failures = if judgement.transport_failed {
        state.consecutive_transport_failures.saturating_add(1)
    } else {
        0
    };
    let state = *state;
    let reason = judgement.reason;
    match judgement.verdict {
        // Not done: the user sees why and can set the goal again, instead of turns spent on a
        // goal that cannot be met.
        GoalVerdict::Blocked => {
            end(
                live,
                GoalStatus::Blocked,
                Some(format!("judged unachievable: {reason}")),
            );
            Next::Ended
        }
        GoalVerdict::Done => {
            end(live, GoalStatus::Complete, /*reason*/ None);
            Next::Ended
        }
        // The executor goes on by JT's turns, so it never parks: a wait is one more turn.
        GoalVerdict::Continue | GoalVerdict::Wait(_) => {
            let transport = state.consecutive_transport_failures;
            let parse = state.consecutive_parse_failures;
            if transport >= MAX_CONSECUTIVE_TRANSPORT_FAILURES {
                pause(
                    live,
                    format!("judge API unreachable {transport} turns in a row"),
                );
                return Next::Ended;
            }
            if parse >= MAX_CONSECUTIVE_PARSE_FAILURES {
                pause(
                    live,
                    format!("judge model returned unparseable output {parse} turns in a row"),
                );
                return Next::Ended;
            }
            // The budget is checked before another turn is spent.
            if state.turns_used >= MAX_TURNS {
                end(
                    live,
                    GoalStatus::Blocked,
                    Some(format!(
                        "turn budget exhausted ({}/{MAX_TURNS})",
                        state.turns_used
                    )),
                );
                return Next::Ended;
            }
            Next::Continue(continuation(&reason, goal, contract))
        }
    }
}

/// What sends the executor on toward `goal` and its `contract`, with `reason`.
fn continuation(reason: &str, goal: &str, contract: &GoalContract) -> String {
    let reason = truncated(reason, REASON_CHARS);
    if contract.is_empty() {
        codex_prompts::goal::continuation(&reason, goal)
    } else {
        codex_prompts::goal::continuation_contract(&reason, goal, &contract.block())
    }
}

/// The goal ends as `status`, and the work with it; `reason` says why when the judge ended it.
fn end(live: &mut Live, status: GoalStatus, reason: Option<String>) {
    halt(live, status);
    live.record.status = DelegationStatus::Idle;
    live.record.last_error = reason;
}

/// The goal pauses, and the work with it, for `reason`; it waits for the user to resume it.
fn pause(live: &mut Live, reason: String) {
    halt(live, GoalStatus::Paused);
    live.record.status = DelegationStatus::Paused;
    live.record.last_error = Some(reason);
}

/// `text` cut to `limit` characters, marked where it was cut.
fn truncated(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}… [truncated]")
}

/// Where a test holds a goal's judgement: `applied` once it is applied, then it waits for `gate`
/// before its turn goes to the executor; `finished` once nothing more follows from it.
#[cfg(test)]
pub(crate) struct JudgementHold {
    pub(crate) gate: tokio::sync::Semaphore,
    pub(crate) applied: tokio::sync::Notify,
    pub(crate) finished: tokio::sync::Notify,
}

#[cfg(test)]
impl Default for JudgementHold {
    fn default() -> Self {
        Self {
            gate: tokio::sync::Semaphore::new(1),
            applied: tokio::sync::Notify::new(),
            finished: tokio::sync::Notify::new(),
        }
    }
}

impl ExecutorManager {
    /// The most turns a goal JT drives takes, since it was set or resumed, before it ends blocked.
    pub const GOAL_MAX_TURNS: u32 = MAX_TURNS;

    /// Sets the judge of the goals JT drives for conversation `conversation_id`'s delegations.
    pub fn set_judge(&self, conversation_id: &str, judge: Arc<dyn GoalJudge>) {
        self.inner
            .judges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(conversation_id.to_string(), judge);
    }

    /// Judges the turn of delegation `id`'s goal that `judging` holds, in run `run`, then sends
    /// the executor on or ends the goal; a judgement the work has moved past is dropped.
    pub(crate) fn spawn_judgement(&self, id: String, run: Weak<AcpClient>, judging: Judging) {
        let judge = judging.conversation.as_deref().and_then(|conversation| {
            self.inner
                .judges
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(conversation)
                .cloned()
        });
        let manager = self.clone();
        tokio::spawn(async move {
            let judgement = match judge {
                Some(judge) => {
                    judge
                        .judge(&id, &judging.goal, &judging.contract, &judging.reply)
                        .await
                }
                // As a judge that cannot be reached: the goal stays open, and pauses if it stays so.
                None => Judgement {
                    verdict: GoalVerdict::Continue,
                    reason: NO_JUDGE.to_string(),
                    parse_failed: false,
                    transport_failed: true,
                },
            };
            let scheduled = CancellationToken::new();
            let next = manager.inner.with_run(&id, &run, |live| {
                let current = live.goal_ticket == judging.ticket
                    && live.record.status == DelegationStatus::Running
                    && !live.turn_running
                    && !live.prompt_pending
                    && goes_on(&live.record);
                if !current {
                    return None;
                }
                Some(
                    match after_judgement(live, judgement, &judging.goal, &judging.contract) {
                        // The next turn starts with the verdict, so a pause or stop given after
                        // it finds the turn and cancels it. None starts while JT shuts down.
                        Next::Continue(text) => Applied::Continue(
                            (!manager.inner.shutting_down.load(Ordering::SeqCst))
                                .then(|| (begin_turn(live, &scheduled), text)),
                        ),
                        Next::Ended => Applied::Ended,
                    },
                )
            });
            #[cfg(test)]
            {
                manager.inner.judgement_hold.applied.notify_one();
                drop(manager.inner.judgement_hold.gate.acquire().await);
            }
            match next.flatten() {
                Some(Applied::Continue(Some((executor, text)))) => {
                    manager.send_turn(id, executor, scheduled, vec![ContentBlock::text(text)])
                }
                Some(Applied::Ended) => manager.inner.changed(&id),
                Some(Applied::Continue(None)) | None => {}
            }
            #[cfg(test)]
            manager.inner.judgement_hold.finished.notify_one();
        });
    }
}

#[cfg(test)]
#[path = "goal_loop_tests.rs"]
mod tests;
