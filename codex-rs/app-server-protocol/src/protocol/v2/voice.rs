use crate::JsonSchema;
use crate::TS;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::RealtimeAudioFrame as CoreRealtimeAudioFrame;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeItemKind;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use codex_protocol::realtime::BemItemPresentation as CoreBemItemPresentation;
use codex_protocol::realtime::RealtimeItem as CoreRealtimeItem;
use codex_protocol::realtime::RealtimeItemContent as CoreRealtimeItemContent;
use codex_protocol::realtime::RealtimeSessionOutcome as CoreRealtimeSessionOutcome;
use codex_protocol::realtime::RealtimeTranscriptRole as CoreRealtimeTranscriptRole;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_protocol::sketch::SketchBeat;
use codex_protocol::voice_capabilities::AudioFormat;
use codex_protocol::voice_capabilities::VoiceCapabilities;
use serde::Deserialize;
use serde::Serialize;

/// EXPERIMENTAL - a thread-scoped realtime item in the canonical timeline.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceItem {
    pub id: String,
    pub voice_session_id: String,
    /// When the record was made, in Unix milliseconds.
    pub created_at_ms: i64,
    #[serde(flatten)]
    pub content: ThreadVoiceItemContent,
}

/// EXPERIMENTAL - durable facts describing realtime speech and promoted work.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(tag = "type", rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceItemContent {
    VoiceSessionStarted,
    TranscriptSegment {
        role: ThreadVoiceTranscriptRole,
        text: String,
    },
    BemItemPromoted {
        turn_id: String,
        item_id: String,
        presentation: ThreadVoiceBemItemPresentation,
    },
    VoiceSessionClosed {
        outcome: ThreadVoiceSessionOutcome,
    },
}

/// EXPERIMENTAL - how an existing agent item appears in a realtime conversation.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(tag = "type", rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceBemItemPresentation {
    WholeItem,
    InlineMarkdown,
    InlineVisualization { index: u32 },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceTranscriptRole {
    User,
    Assistant,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceSessionOutcome {
    Ended,
    Failed,
}

impl From<CoreRealtimeItem> for ThreadVoiceItem {
    fn from(item: CoreRealtimeItem) -> Self {
        let CoreRealtimeItem {
            id,
            realtime_session_id: voice_session_id,
            created_at_ms,
            content,
        } = item;
        let content = match content {
            CoreRealtimeItemContent::RealtimeSessionStarted => {
                ThreadVoiceItemContent::VoiceSessionStarted
            }
            CoreRealtimeItemContent::TranscriptSegment { role, text, .. } => {
                ThreadVoiceItemContent::TranscriptSegment {
                    role: match role {
                        CoreRealtimeTranscriptRole::User => ThreadVoiceTranscriptRole::User,
                        CoreRealtimeTranscriptRole::Assistant => {
                            ThreadVoiceTranscriptRole::Assistant
                        }
                    },
                    text,
                }
            }
            CoreRealtimeItemContent::BemItemPromoted {
                turn_id,
                item_id,
                presentation,
            } => ThreadVoiceItemContent::BemItemPromoted {
                turn_id,
                item_id,
                presentation: match presentation {
                    CoreBemItemPresentation::WholeItem => ThreadVoiceBemItemPresentation::WholeItem,
                    CoreBemItemPresentation::InlineMarkdown => {
                        ThreadVoiceBemItemPresentation::InlineMarkdown
                    }
                    CoreBemItemPresentation::InlineVisualization { index } => {
                        ThreadVoiceBemItemPresentation::InlineVisualization { index }
                    }
                },
            },
            CoreRealtimeItemContent::RealtimeSessionClosed { outcome } => {
                ThreadVoiceItemContent::VoiceSessionClosed {
                    outcome: match outcome {
                        CoreRealtimeSessionOutcome::Ended => ThreadVoiceSessionOutcome::Ended,
                        CoreRealtimeSessionOutcome::Failed => ThreadVoiceSessionOutcome::Failed,
                    },
                }
            }
        };
        Self {
            id,
            voice_session_id,
            created_at_ms,
            content,
        }
    }
}

/// EXPERIMENTAL - thread realtime audio chunk.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAudioChunk {
    pub position: Option<codex_protocol::realtime_playback::RealtimeAudioPosition>,
    pub data: String,
    pub sample_rate: u32,
    pub num_channels: u16,
    pub samples_per_channel: Option<u32>,
    pub item_id: Option<String>,
}

impl From<CoreRealtimeAudioFrame> for ThreadVoiceAudioChunk {
    fn from(value: CoreRealtimeAudioFrame) -> Self {
        let CoreRealtimeAudioFrame {
            position,
            data,
            sample_rate,
            num_channels,
            samples_per_channel,
            item_id,
        } = value;
        Self {
            position,
            data,
            sample_rate,
            num_channels,
            samples_per_channel,
            item_id,
        }
    }
}

impl From<ThreadVoiceAudioChunk> for CoreRealtimeAudioFrame {
    fn from(value: ThreadVoiceAudioChunk) -> Self {
        let ThreadVoiceAudioChunk {
            position,
            data,
            sample_rate,
            num_channels,
            samples_per_channel,
            item_id,
        } = value;
        Self {
            position,
            data,
            sample_rate,
            num_channels,
            samples_per_channel,
            item_id,
        }
    }
}

/// EXPERIMENTAL - response for starting thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceStartResponse {}

/// EXPERIMENTAL - append audio input to thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendAudioParams {
    pub thread_id: String,
    pub audio: ThreadVoiceAudioChunk,
}

/// EXPERIMENTAL - response for appending realtime audio input.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendAudioResponse {}

/// EXPERIMENTAL - append text input to thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendTextParams {
    pub thread_id: String,
    /// The client's id for this message, returned as the recorded user message's `clientId`.
    #[ts(optional = nullable)]
    pub client_user_message_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub role: ConversationTextRole,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub request_response: bool,
    /// The user clicked something, and the client wrote these words about it. They never answer a
    /// request that waits for the user.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clicked: bool,
    /// Files the user attached to this message. Only user messages carry attachments.
    #[ts(optional = nullable)]
    pub attachments: Option<Vec<ThreadVoiceAttachment>>,
}

/// EXPERIMENTAL - a file attached to typed realtime input, sent with its contents.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAttachment {
    /// The file's name as the user sees it.
    pub name: String,
    /// The file's media type as reported by the client; may be empty.
    pub mime_type: String,
    /// The file's contents, base64-encoded.
    pub data: String,
}

/// EXPERIMENTAL - response for appending realtime text input.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendTextResponse {}

/// EXPERIMENTAL - append speakable text to thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendSpeechParams {
    pub thread_id: String,
    pub text: String,
}

/// EXPERIMENTAL - response for appending realtime speech.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAppendSpeechResponse {}

/// EXPERIMENTAL - stop thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceStopParams {
    pub thread_id: String,
}

/// EXPERIMENTAL - response for stopping thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceStopResponse {}

/// EXPERIMENTAL - read what typed realtime input accepts as attachments.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAttachmentLimitsParams {}

/// EXPERIMENTAL - the attachments one message may carry; a message over a limit is refused.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceAttachmentLimitsResponse {
    /// Files one message may carry.
    pub max_files: u32,
    /// Size of one file that is not an image, in bytes.
    pub max_file_bytes: u32,
    /// Size of one image, in bytes.
    pub max_image_bytes: u32,
}

/// EXPERIMENTAL - list voices supported by thread realtime.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceListVoicesParams {}

/// EXPERIMENTAL - response for listing supported realtime voices.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceListVoicesResponse {
    /// The voices of the settings' voice provider and model, its default first.
    pub voices: Vec<String>,
}

/// EXPERIMENTAL - one voice event of a thread's voice session: the event's `type` and fields sit
/// beside the thread and session ids.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceEventNotification {
    pub thread_id: String,
    pub voice_session_id: Option<String>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub event: ThreadVoiceEvent,
}

/// EXPERIMENTAL - what happened in a voice session.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(tag = "type", rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceEvent {
    /// The session is open: what its provider can do and the audio it takes and speaks, with
    /// the adapter and model as metadata.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    Ready {
        provider: Option<String>,
        model: Option<String>,
        capabilities: Option<VoiceCapabilities>,
        input_audio: Option<AudioFormat>,
        output_audio: Option<AudioFormat>,
    },
    /// A chunk of the reply's audio.
    Audio { audio: ThreadVoiceAudioChunk },
    /// A reply's audio part started playing at the provider.
    AudioStarted { position: RealtimeAudioPosition },
    /// A reply's audio part is complete.
    AudioDone { position: RealtimeAudioPosition },
    /// The next audio speaks one sentence of an explanation JT draws, in the reply the beat
    /// names; the client draws the beat as that audio plays.
    SketchBeat { beat: SketchBeat },
    /// What the user or voice said: an increment while `final` is false, then the whole text.
    Transcript {
        role: ThreadVoiceTranscriptRole,
        text: String,
        #[serde(rename = "final")]
        #[ts(rename = "final")]
        r#final: bool,
    },
    /// The user started speaking.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    SpeechStarted { item_id: Option<String> },
    /// The user stopped speaking.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    SpeechStopped { item_id: Option<String> },
    /// A push-to-talk turn ended.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    TurnEnded {
        reply_requested: bool,
        discarded: bool,
    },
    /// A reply was cancelled.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    ReplyCancelled { reply_id: Option<String> },
    /// A reply finished; a tool call's continuation follows when it awaits a tool result.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    ReplyDone {
        reply_id: Option<String>,
        awaits_tool_result: bool,
    },
    /// An item joined the voice provider's conversation.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    ItemAdded {
        item_id: String,
        kind: RealtimeItemKind,
    },
    /// Voice called a tool.
    #[serde(rename_all = "camelCase")]
    #[ts(rename_all = "camelCase")]
    ToolCall {
        item_id: String,
        call_id: String,
        name: String,
    },
    /// The session failed, or the provider ended it for idleness (kind `idle`).
    Error {
        kind: ThreadVoiceErrorKind,
        message: String,
    },
    /// The session closed.
    Close { reason: Option<String> },
}

/// EXPERIMENTAL - a realtime timeline item started before its content streams.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceItemStartedNotification {
    pub thread_id: String,
    pub item: ThreadVoiceItem,
}

/// EXPERIMENTAL - text appended to an active realtime transcript item.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceItemTranscriptDeltaNotification {
    pub thread_id: String,
    pub item_id: String,
    pub delta: String,
}

/// EXPERIMENTAL - a realtime timeline item published after canonical commit.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceItemCompletedNotification {
    pub thread_id: String,
    pub item: ThreadVoiceItem,
}

/// EXPERIMENTAL - what a thread realtime error means for recovery.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum ThreadVoiceErrorKind {
    /// Reconnecting can repair the connection.
    Transient,
    /// The native player could not play output audio; reconnecting replaces the session.
    Playback,
    /// Authentication, quota or billing failure that reconnecting cannot repair.
    Permanent,
    /// The provider ended the session because nothing happened in it for too long. Voice rests
    /// until the user next asks for it, rather than reconnecting.
    Idle,
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;

/// EXPERIMENTAL - start a thread-scoped realtime session.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct LocalThreadVoiceStartParams {
    pub thread_id: String,
    /// Overrides the configured realtime model for this session only.
    #[ts(optional = nullable)]
    pub model: Option<String>,
    /// Selects text or audio output for the realtime session. Transport and voice stay
    /// independent so clients can choose how they connect separately from what the model emits.
    pub output_modality: RealtimeOutputModality,
    /// Set to false to start without Codex's startup context. Omitted or null includes it.
    #[ts(optional = nullable)]
    pub include_startup_context: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::protocol::serde_helpers::deserialize_double_option",
        serialize_with = "crate::protocol::serde_helpers::serialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable)]
    pub prompt: Option<Option<String>>,
    #[ts(optional = nullable)]
    pub voice_session_id: Option<String>,
    /// A voice name `thread/voice/listVoices` offers; the voice adapter's default when absent.
    #[ts(optional = nullable)]
    pub voice: Option<String>,
    /// How the user's turns end. Omitted or null is `alwaysListening`.
    #[ts(optional = nullable)]
    pub input_mode: Option<RealtimeInputMode>,
}

/// EXPERIMENTAL - change how the running realtime session ends the user's turns.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceInputModeParams {
    pub thread_id: String,
    pub input_mode: RealtimeInputMode,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceInputModeResponse {}

/// EXPERIMENTAL - a push-to-talk key action, ordered with the audio appended around it.
/// The turn's outcome arrives as a `thread/voice/event` notification of type `turnEnded`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceVoiceTurnParams {
    pub thread_id: String,
    pub action: RealtimeVoiceTurnAction,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoiceVoiceTurnResponse {}

/// EXPERIMENTAL - native output results for one connection attempt.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoicePlaybackParams {
    pub thread_id: String,
    pub report: codex_protocol::realtime_playback::RealtimePlaybackReport,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ThreadVoicePlaybackResponse {}
