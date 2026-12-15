//! What the user asks to have scheduled, in JT's own shape: checked before anything is stored,
//! made into a draft job to restate with its next runs in the user's local time, and the compact
//! summaries a list of jobs is told with.

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::check::CheckResolver;
use crate::cron::CronSchedule;
use crate::job::Job;
use crate::job::JobEdit;
use crate::job::Payload;
use crate::job::RunStatus;
use crate::schedule::Schedule;
use crate::schedule::next_run_at;
use crate::zone::local_label;
use crate::zone::local_time_ms;
use crate::zone::user_zone;

/// How many next runs a draft shows.
const NEXT_RUNS: usize = 3;
/// The longest duration a request may name: the span of a JavaScript date.
const MAX_DURATION_MS: i64 = 8_640_000_000_000_000;
/// The shortest time between two runs of a repeating schedule: a task's run can start a model's
/// work, so a schedule that repeats faster would run away.
const MIN_REPEAT_MS: i64 = 60_000;
/// How many runs of a cron schedule are looked at for two that come too close: a cron
/// expression runs at most 60 times in one minute, so 61 runs in a row include two in the same
/// minute whenever it runs more than once a minute.
const CRON_RUNS_CHECKED: usize = 61;
/// Why a repeating schedule is refused for repeating too fast.
const TOO_OFTEN: &str = "a repeating schedule runs at most once a minute";

/// When a requested schedule runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum When {
    /// Once, at a date and time in the user's time zone, written with no offset.
    At { at: String },
    /// Once, after a duration such as `20m` or `1h30m`.
    In { duration: String },
    /// Again and again, a duration apart, from now.
    Every { duration: String },
    /// A cron expression, read as wall time in an IANA time zone (the user's when none).
    Cron { expr: String, tz: Option<String> },
}

/// What a requested schedule runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum What {
    /// The user's words, told back at the time.
    Reminder { text: String },
    /// Background work started at the time.
    Task { task: Value },
    /// A watch: a check JT runs with no model call.
    Watch { check: Value },
}

/// A new schedule as the user asked for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRequest {
    /// The schedule in the user's words.
    pub name: String,
    pub when: When,
    pub what: What,
}

/// A change to a schedule as the user asked for it: each part given replaces the schedule's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleChange {
    pub name: Option<String>,
    pub when: Option<When>,
    pub what: Option<What>,
}

/// A request made into a job that is not stored yet, to restate before it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub job: Job,
    /// Its next runs, at most three, as the user's clock shows them.
    pub next_runs: Vec<String>,
}

impl When {
    /// The schedule this names at `now_ms`; an error says why it is not one that runs.
    pub fn schedule(&self, now_ms: i64) -> Result<Schedule, String> {
        let schedule = match self {
            Self::At { at } => {
                let zone = user_zone();
                let at_ms = local_time_ms(at, &zone)
                    .map_err(|error| format!("\"{at}\" in {zone}: {error}"))?;
                Schedule::At { at_ms }
            }
            Self::In { duration } => Schedule::At {
                at_ms: now_ms.saturating_add(duration_ms(duration)?),
            },
            Self::Every { duration } => {
                let every_ms = duration_ms(duration)?;
                if every_ms < MIN_REPEAT_MS {
                    return Err(format!("{TOO_OFTEN}: \"{duration}\" is less than a minute"));
                }
                Schedule::Every {
                    every_ms,
                    anchor_ms: None,
                }
            }
            Self::Cron { expr, tz } => {
                let cron = CronSchedule::new(expr, tz.as_deref())?;
                let runs: Vec<i64> =
                    std::iter::successors(cron.next_after(now_ms), |&at| cron.next_after(at))
                        .take(CRON_RUNS_CHECKED)
                        .collect();
                if runs
                    .windows(2)
                    .any(|pair| pair[1].saturating_sub(pair[0]) < MIN_REPEAT_MS)
                {
                    return Err(format!("{TOO_OFTEN}: \"{}\" runs more often", expr.trim()));
                }
                Schedule::Cron {
                    expr: expr.trim().to_string(),
                    tz: tz
                        .as_deref()
                        .map(str::trim)
                        .filter(|tz| !tz.is_empty())
                        .map(str::to_string),
                }
            }
        };
        if next_run_at(&schedule, now_ms).is_none() {
            return Err(match self {
                Self::At { .. } | Self::In { .. } => "that time has already passed".to_string(),
                Self::Every { .. } | Self::Cron { .. } => "it would never run".to_string(),
            });
        }
        Ok(schedule)
    }
}

impl What {
    /// What a job runs for this; a watch must be a check `checks` can run. An error says why
    /// it cannot be run.
    pub fn payload(&self, checks: &dyn CheckResolver) -> Result<Payload, String> {
        match self {
            Self::Reminder { text } => {
                let text = text.trim();
                if text.is_empty() {
                    return Err("a reminder needs its words".to_string());
                }
                Ok(Payload::Reminder {
                    text: text.to_string(),
                })
            }
            Self::Task { task } => {
                if task.is_null() {
                    return Err("a task needs what to do".to_string());
                }
                Ok(Payload::Task { task: task.clone() })
            }
            Self::Watch { check } => {
                checks
                    .resolve(check)
                    .map_err(|error| format!("not a watch JT can run: {error}"))?;
                Ok(Payload::Check {
                    check: check.clone(),
                })
            }
        }
    }
}

impl ScheduleRequest {
    /// The request checked and made into a job at `now_ms`, with its next runs; an error says
    /// why it cannot be scheduled. Nothing is stored.
    pub fn draft(&self, checks: &dyn CheckResolver, now_ms: i64) -> Result<Draft, String> {
        let name = checked_name(&self.name)?;
        let job = Job::new(
            name,
            self.when.schedule(now_ms)?,
            self.what.payload(checks)?,
            now_ms,
        );
        let zone = user_zone();
        let next_runs = std::iter::successors(job.state.next_run_at_ms, |&at| {
            next_run_at(&job.schedule, at)
        })
        .take(NEXT_RUNS)
        .filter_map(|at| local_label(at, &zone))
        .collect();
        Ok(Draft { job, next_runs })
    }
}

impl ScheduleChange {
    /// The change checked as a new schedule's parts are, made into an edit at `now_ms`.
    pub fn edit(&self, checks: &dyn CheckResolver, now_ms: i64) -> Result<JobEdit, String> {
        Ok(JobEdit {
            name: self.name.as_deref().map(checked_name).transpose()?,
            schedule: self
                .when
                .as_ref()
                .map(|when| when.schedule(now_ms))
                .transpose()?,
            payload: self
                .what
                .as_ref()
                .map(|what| what.payload(checks))
                .transpose()?,
        })
    }
}

fn checked_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a schedule needs a name".to_string());
    }
    Ok(name.to_string())
}

/// A duration in milliseconds: `500ms`, `30s`, `5m`, `2h`, `1d`, or parts together such as
/// `1h30m`, each with its unit; a lone bare number is milliseconds. It must be more than
/// nothing.
fn duration_ms(raw: &str) -> Result<i64, String> {
    let invalid =
        || format!("not a duration: \"{raw}\"; use values like 500ms, 30s, 5m, 2h, or 1h30m");
    let text = raw.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err(invalid());
    }
    let mut total = 0.0_f64;
    let mut rest = text.as_str();
    let mut parts = 0;
    while !rest.is_empty() {
        let number_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let (number, after) = rest.split_at(number_end);
        let unit_end = after
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(after.len());
        let (unit, next) = after.split_at(unit_end);
        let well_formed = !number.is_empty()
            && !number.starts_with('.')
            && !number.ends_with('.')
            && number.matches('.').count() <= 1;
        let unit_ms = match unit {
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            "d" => 86_400_000.0,
            "" if parts == 0 && next.is_empty() => 1.0,
            _ => return Err(invalid()),
        };
        let value: f64 = number.parse().map_err(|_| invalid())?;
        if !well_formed {
            return Err(invalid());
        }
        total += value * unit_ms;
        parts += 1;
        rest = next;
    }
    let total = total.round();
    if !(total > 0.0 && total <= MAX_DURATION_MS as f64) {
        return Err(invalid());
    }
    Ok(total as i64)
}

/// What kind of thing a job runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    Watch,
    Reminder,
    Task,
}

/// A job's last run, told compactly.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    /// When it started, as the user's clock showed it.
    pub at: String,
    pub status: Option<RunStatus>,
    pub error: Option<String>,
    /// When it was due, if it started more than five minutes late.
    pub late_from: Option<String>,
}

/// A job told compactly, as a list of jobs tells each.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub kind: JobKind,
    pub paused: bool,
    /// When it runs, in words.
    pub schedule: String,
    /// Its next run, as the user's clock shows it.
    pub next_run: Option<String>,
    pub last_run: Option<LastRun>,
}

impl Summary {
    pub fn of(job: &Job) -> Self {
        let zone = user_zone();
        let label = |at_ms: i64| local_label(at_ms, &zone);
        Self {
            id: job.id.clone(),
            name: job.name.clone(),
            kind: match job.payload {
                Payload::Check { .. } => JobKind::Watch,
                Payload::Reminder { .. } => JobKind::Reminder,
                Payload::Task { .. } => JobKind::Task,
            },
            paused: !job.enabled,
            schedule: match &job.schedule {
                Schedule::At { at_ms } => {
                    format!("at {}", label(*at_ms).unwrap_or_else(|| at_ms.to_string()))
                }
                Schedule::Every { every_ms, .. } => format!("every {}", exact_duration(*every_ms)),
                Schedule::Cron { expr, tz: Some(tz) } => format!("cron {expr} @ {tz}"),
                Schedule::Cron { expr, tz: None } => format!("cron {expr}"),
            },
            next_run: job.state.next_run_at_ms.and_then(label),
            last_run: job.state.last_run_at_ms.and_then(|at| {
                Some(LastRun {
                    at: label(at)?,
                    status: job.state.last_status,
                    error: job.state.last_error.clone(),
                    late_from: job
                        .last_occurrence
                        .filter(|occurrence| occurrence.late)
                        .and_then(|occurrence| label(occurrence.due_at_ms)),
                })
            }),
        }
    }
}

/// A duration written exactly in days, hours, minutes, seconds and milliseconds: `1h 30m`.
fn exact_duration(ms: i64) -> String {
    let mut rest = ms.max(0);
    let mut parts = Vec::new();
    for (unit_ms, unit) in [
        (86_400_000, "d"),
        (3_600_000, "h"),
        (60_000, "m"),
        (1_000, "s"),
        (1, "ms"),
    ] {
        let count = rest / unit_ms;
        if count > 0 {
            parts.push(format!("{count}{unit}"));
            rest %= unit_ms;
        }
    }
    if parts.is_empty() {
        "0ms".to_string()
    } else {
        parts.join(" ")
    }
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
