//! A scheduled job as JT stores it: when it runs, what it runs, and what its runs left.

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::schedule::Schedule;
use crate::schedule::next_run_at;

/// What a job runs when it is due.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Payload {
    /// A typed check, run with no model call (`crate::CheckResolver` reads it).
    Check { check: Value },
    /// The user's words, told back to them as they are, with no model call.
    Reminder { text: String },
    /// Background work started at the time (`crate::TaskStarter` reads it).
    Task { task: Value },
}

/// How a job's last run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Ok,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobState {
    /// Unix milliseconds of the next run; none when it will not run again.
    pub next_run_at_ms: Option<i64>,
    pub last_run_at_ms: Option<i64>,
    pub last_status: Option<RunStatus>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub consecutive_errors: u32,
    /// What the job's check keeps between runs.
    pub check_state: Option<Value>,
}

/// The time a run was due, kept with the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Occurrence {
    /// Unix milliseconds of the time the run was due.
    pub due_at_ms: i64,
    /// The run started more than five minutes after that time.
    pub late: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    /// The job in the user's words.
    pub name: String,
    pub enabled: bool,
    pub schedule: Schedule,
    pub payload: Payload,
    #[serde(default)]
    pub state: JobState,
    /// The time the last run was due; `state.last_run_at_ms` is when it started.
    #[serde(default)]
    pub last_occurrence: Option<Occurrence>,
    /// Set by the save that starts a run and cleared by the one that records its result: a job
    /// still marked when JT starts was cut off by JT stopping.
    #[serde(default)]
    pub running: bool,
    /// A schedule or enablement edit made during this run owns its future scheduling, including
    /// when the run is recovered after JT restarts.
    #[serde(default)]
    pub running_schedule_changed: bool,
    /// Unix milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
}

impl Job {
    /// An enabled job made now, its first run worked out from `now_ms`.
    pub fn new(name: String, mut schedule: Schedule, payload: Payload, now_ms: i64) -> Self {
        if let Schedule::Every { anchor_ms, .. } = &mut schedule {
            anchor_ms.get_or_insert(now_ms.max(0));
        }
        let state = JobState {
            next_run_at_ms: next_run_at(&schedule, now_ms),
            ..JobState::default()
        };
        Self {
            id: format!("sch_{}", uuid::Uuid::now_v7().simple()),
            name,
            enabled: true,
            schedule,
            payload,
            state,
            last_occurrence: None,
            running: false,
            running_schedule_changed: false,
            created_at: now_ms,
            updated_at: now_ms,
        }
    }
}

/// A change to a job: each part given replaces the job's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JobEdit {
    pub name: Option<String>,
    pub schedule: Option<Schedule>,
    pub payload: Option<Payload>,
}
