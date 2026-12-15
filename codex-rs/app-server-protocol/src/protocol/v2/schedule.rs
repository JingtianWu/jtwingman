use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ScheduleListParams {
    /// Opaque pagination cursor returned by a previous call.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    /// Optional page size; defaults to a reasonable server-side value.
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ScheduleListResponse {
    /// The data folder's schedules, the soonest to run first; those that will not run last.
    pub data: Vec<ScheduledJob>,
    /// Opaque cursor to pass to the next call to continue after the last item.
    /// If None, there are no more items to return.
    pub next_cursor: Option<String>,
}

/// Something JT runs on a schedule: a watch, a reminder or a task.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ScheduledJob {
    pub id: String,
    /// The schedule in the user's words.
    pub name: String,
    pub enabled: bool,
    pub kind: ScheduledJobKind,
    pub timing: ScheduleTiming,
    #[ts(type = "number | null")]
    pub next_run_at: Option<i64>,
    #[ts(type = "number | null")]
    pub last_run_at: Option<i64>,
    pub last_status: Option<ScheduleRunStatus>,
    pub last_error: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum ScheduledJobKind {
    /// A watch: a check JT runs with no model call.
    Watch,
    /// A reminder: the user's words, told back with no model call.
    Reminder,
    /// A task: background work JT starts at the time.
    Task,
}

/// When a schedule runs; times in Unix seconds.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(tag = "type")]
#[ts(export_to = "v2/")]
pub enum ScheduleTiming {
    /// Once.
    #[serde(rename = "at", rename_all = "camelCase")]
    #[ts(rename = "at", rename_all = "camelCase")]
    At {
        #[ts(type = "number")]
        at: i64,
    },
    /// Repeatedly, `everySeconds` apart.
    #[serde(rename = "every", rename_all = "camelCase")]
    #[ts(rename = "every", rename_all = "camelCase")]
    Every {
        #[ts(type = "number")]
        every_seconds: i64,
    },
    /// A cron expression in an IANA time zone (the user's when none).
    #[serde(rename = "cron", rename_all = "camelCase")]
    #[ts(rename = "cron", rename_all = "camelCase")]
    Cron { expr: String, tz: Option<String> },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum ScheduleRunStatus {
    Ok,
    Error,
}
