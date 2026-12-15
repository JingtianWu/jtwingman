use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeListParams {
    /// Opaque pagination cursor returned by a previous call.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    /// Optional page size; defaults to a reasonable server-side value.
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
    /// When true, only notices not yet read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeListResponse {
    /// The data folder's notices, most recently changed first.
    pub data: Vec<Notice>,
    /// Opaque cursor to pass to the next call to continue after the last item.
    /// If None, there are no more items to return.
    pub next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeReadParams {
    pub id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeReadResponse {
    /// The notice, now read. Reading a waiting notice does not resolve it.
    pub notice: Notice,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeDismissParams {
    /// The notices to dismiss, at most 100, each named once. Waiting work not yet answered or
    /// withdrawn is not dismissed.
    pub ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeDismissResponse {
    /// The notices removed, in the order named; unknown ids and waiting work are left out.
    pub dismissed: Vec<String>,
}

/// Puts a notice off: it leaves the list with `notice/removed`, and comes back at `until` unread
/// and undelivered with `notice/updated`, as a new notice arrives.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeSnoozeParams {
    /// A notice that can be dismissed; waiting work not yet answered or withdrawn is refused.
    pub id: String,
    /// When it comes back, in Unix seconds: still to come, and at most 30 days ahead.
    #[ts(type = "number")]
    pub until: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeSnoozeResponse {
    pub id: String,
    /// When it comes back, in Unix seconds.
    #[ts(type = "number")]
    pub until: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeUpdatedNotification {
    pub notice: Notice,
}

/// Notices that left the inbox: dismissed, snoozed, or aged out once dealt with.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct NoticeRemovedNotification {
    pub ids: Vec<String>,
}

/// Something JT reports to the user, kept in its inbox.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct Notice {
    pub id: String,
    pub kind: NoticeKind,
    pub title: String,
    pub body: String,
    /// The conversation the news belongs to.
    pub thread_id: Option<String>,
    /// The background work it is about.
    pub delegation_id: Option<String>,
    /// The schedule or watch that raised it.
    pub schedule_id: Option<String>,
    /// JT's id of the waiting request it asks the user about.
    pub request_id: Option<String>,
    pub read: bool,
    /// How it reached the user.
    pub delivery: NoticeDelivery,
    /// Waiting work was answered or withdrawn.
    pub resolved: bool,
    /// How many times it happened: a failure with the same cause counts again.
    pub occurrences: u32,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum NoticeKind {
    /// Background work finished.
    Finished,
    /// Background work failed.
    Failed,
    /// Background work waits for the user.
    Waiting,
    /// A reminder the user asked for.
    Reminder,
    /// A watch saw what it was watching for.
    Watch,
    /// Something JT runs on its own needs the user.
    Attention,
    /// A summary of what the user had not dealt with. JT no longer raises these.
    Digest,
}

/// How a notice reached the user. JT's code decides it, never a model.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum NoticeDelivery {
    /// Not yet delivered.
    Pending,
    /// Voice is telling it.
    Speaking,
    /// Its audio played: the user heard it.
    Heard,
    /// Not heard: voice was off, on another conversation, or cut it off.
    Unheard,
    /// Kept without telling, such as a changed failure cause within the cooldown.
    Silent,
}
