use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

/// The provider audio part whose source frames are consumed by the native player.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, Hash, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "VoiceAudioPosition")]
pub struct RealtimeAudioPosition {
    /// The voice reply the part belongs to.
    #[serde(rename = "replyId")]
    #[ts(rename = "replyId")]
    pub response_id: String,
    pub item_id: String,
    /// The part's index within its item.
    #[serde(rename = "part")]
    #[ts(rename = "part")]
    pub content_index: u32,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(rename = "VoicePlaybackOutcome")]
pub enum RealtimePlaybackOutcome {
    /// The item's first frames have played; its result follows.
    Playing,
    Completed,
    Interrupted,
    Failed,
}

/// An item's first played frames, then its result. Stopped buffers and queue starvation never
/// add played frames.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "VoicePlaybackItem")]
pub struct RealtimePlaybackItem {
    pub position: RealtimeAudioPosition,
    pub played_frames: u64,
    pub outcome: RealtimePlaybackOutcome,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "VoicePlaybackReport")]
pub struct RealtimePlaybackReport {
    #[serde(rename = "voiceSessionId")]
    #[ts(rename = "voiceSessionId")]
    pub realtime_session_id: String,
    pub items: Vec<RealtimePlaybackItem>,
}
