//! When a job runs, and its next run after a given time.

use serde::Deserialize;
use serde::Serialize;

use crate::cron::CronSchedule;

/// When a job runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Schedule {
    /// Once, at a Unix millisecond.
    At { at_ms: i64 },
    /// Every `every_ms`, counted from `anchor_ms` (the time it was made when absent).
    Every {
        every_ms: i64,
        anchor_ms: Option<i64>,
    },
    /// A cron expression in an IANA time zone (the user's when absent).
    Cron { expr: String, tz: Option<String> },
}

/// The first run after `now_ms`, or none when the schedule has no more.
pub fn next_run_at(schedule: &Schedule, now_ms: i64) -> Option<i64> {
    match schedule {
        Schedule::At { at_ms } => (*at_ms > now_ms).then_some(*at_ms),
        Schedule::Every {
            every_ms,
            anchor_ms,
        } => {
            if *every_ms < 1 || anchor_ms.is_some_and(|anchor| anchor < 0) {
                return None;
            }
            let anchor = anchor_ms.unwrap_or(now_ms).max(0);
            if now_ms < anchor {
                return Some(anchor);
            }
            let steps = (now_ms - anchor) / every_ms + 1;
            steps
                .checked_mul(*every_ms)
                .and_then(|elapsed| anchor.checked_add(elapsed))
        }
        Schedule::Cron { expr, tz } => CronSchedule::new(expr, tz.as_deref())
            .ok()?
            .next_after(now_ms),
    }
}
