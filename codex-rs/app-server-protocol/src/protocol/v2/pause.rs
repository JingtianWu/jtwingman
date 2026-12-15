use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct PauseReadParams {}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct PauseReadResponse {
    /// The pause, or none when everything runs.
    pub pause: Option<Pause>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct PauseSetParams {
    /// True pauses everything: no schedule fires and no new background work starts, and the
    /// work in flight is paused. False resumes what the pause paused.
    pub paused: bool,
    /// Why, when pausing.
    #[ts(optional = nullable)]
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct PauseSetResponse {
    /// The pause now, or none when everything runs.
    pub pause: Option<Pause>,
    /// The work in flight the pause could not pause.
    pub not_paused: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct PauseChangedNotification {
    /// The pause now, or none when everything runs.
    pub pause: Option<Pause>,
}

/// Everything paused: what JT holds until the user resumes.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct Pause {
    pub reason: Option<String>,
    /// When everything was paused; none when the pause's file cannot be read, which still
    /// pauses.
    #[ts(type = "number | null")]
    pub paused_at: Option<i64>,
    /// The background work the pause paused, which resuming resumes.
    pub paused_work: Vec<String>,
}
