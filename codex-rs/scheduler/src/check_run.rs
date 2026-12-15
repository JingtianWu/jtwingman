//! A run of a job's typed check: the check runs with what its last runs kept, and what it found
//! is recorded on the job as it is stored when the run ends. A check that keeps failing is tried
//! again sooner than its schedule, then less and less often, and is paused after the fifth failure
//! in a row, with a notice when its failures start and when it is paused.

use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use serde_json::Value;

use crate::book::Edited;
use crate::check::CheckOutcome;
use crate::check::CheckResolver;
use crate::job::Job;
use crate::schedule::Schedule;

/// Failures in a row that pause a check.
const PAUSE_AFTER: u32 = 5;
/// The longest a failed check waits before it runs again, in minutes.
const MAX_RETRY_MINUTES: i64 = 60;
const MINUTE_MS: i64 = 60_000;

/// What one run of a job's check found, until it is recorded.
pub(crate) struct CheckRun {
    outcome: CheckOutcome,
    /// Whether the stored check was one JT knows, so that it ran.
    ran: bool,
}

/// Runs the stored `check` with `state`, what the job's check kept from its last runs.
pub(crate) async fn run(
    checks: &dyn CheckResolver,
    check: &Value,
    state: Option<&Value>,
) -> CheckRun {
    match checks.resolve(check) {
        Ok(check) => CheckRun {
            outcome: crate::within_time_limit("the check", check.run(state))
                .await
                .unwrap_or_else(|error| CheckOutcome::Failed { error }),
            ran: true,
        },
        Err(error) => CheckRun {
            outcome: CheckOutcome::Failed { error },
            ran: false,
        },
    }
}

impl CheckRun {
    /// Records the run on `job`, the job as stored when it ended: raises what the check found for
    /// the time the run was `due`, and keeps the check's new state once that news is kept, unless
    /// the check was edited while it ran. When a check that ran failed, a repeating job's next run
    /// moves to `min(60, 2^n)` minutes after this one ends, the `n`-th failure in a row, and the fifth
    /// pauses it, unless when the job runs was edited while it ran; the first failure of a streak
    /// and the pause each raise one notice. The run's error, if it failed.
    pub(crate) fn record(
        self,
        job: &mut Job,
        due: i64,
        ended_at_ms: i64,
        edited: Edited,
        inbox: &Inbox,
    ) -> Option<String> {
        match self.outcome {
            CheckOutcome::Evaluated {
                fire,
                message,
                state,
            } => {
                if fire
                    && let Err(error) = crate::raise(
                        inbox,
                        job,
                        due,
                        ItemKind::Watch,
                        message.unwrap_or_default(),
                    )
                {
                    return Some(format!("could not keep the news: {error}"));
                }
                if let Some(state) = state
                    && !edited.payload
                {
                    job.state.check_state = Some(state);
                }
                None
            }
            CheckOutcome::Failed { error } if !self.ran => Some(error),
            CheckOutcome::Failed { error } => {
                // This run's place in its streak; the book counts it once the run is recorded.
                let failures = job.state.consecutive_errors.saturating_add(1);
                let name = job.name.clone();
                let repeats = !matches!(job.schedule, Schedule::At { .. });
                let notice = if edited.schedule || !repeats {
                    // When the job runs was changed meanwhile, that change stands; a one-shot has
                    // no schedule to come back to, and the book keeps a failed one paused.
                    (failures == 1).then(|| Notice::Failing(format!("{name}: {error}.")))
                } else {
                    let minutes = 2_i64
                        .checked_pow(failures)
                        .map_or(MAX_RETRY_MINUTES, |minutes| minutes.min(MAX_RETRY_MINUTES));
                    job.state.next_run_at_ms =
                        Some(ended_at_ms.saturating_add(minutes * MINUTE_MS));
                    if failures >= PAUSE_AFTER {
                        job.enabled = false;
                        Some(Notice::Paused(format!(
                            "{name}: {error}. Paused after {failures} failed checks in a row; \
                             resume it to check again."
                        )))
                    } else {
                        (failures == 1).then(|| {
                            Notice::Failing(format!(
                                "{name}: {error}. Checking again in {minutes} minutes."
                            ))
                        })
                    }
                };
                match notice.map(|notice| notice.raise(inbox, job, due)) {
                    Some(Err(raising)) => {
                        Some(format!("{error}; could not keep its notice: {raising}"))
                    }
                    Some(Ok(())) | None => Some(error),
                }
            }
        }
    }
}

/// A notice that a check needs the user.
enum Notice {
    /// The first failure of a streak.
    Failing(String),
    /// The failure that paused the check.
    Paused(String),
}

impl Notice {
    /// Raises the notice for the run that was `due`; the same run raises it once.
    fn raise(self, inbox: &Inbox, job: &Job, due: i64) -> std::io::Result<()> {
        let (which, title, body) = match self {
            Notice::Failing(body) => ("failing", "Watch needs attention", body),
            Notice::Paused(body) => ("paused", "Watch paused after repeated failures", body),
        };
        inbox
            .raise(NewItem {
                body,
                schedule_id: Some(job.id.clone()),
                ..NewItem::new(
                    format!("schedule:{}:{due}:{which}", job.id),
                    ItemKind::Attention,
                    title,
                )
            })
            .map(|_| ())
    }
}

#[cfg(test)]
#[path = "check_run_tests.rs"]
mod tests;
