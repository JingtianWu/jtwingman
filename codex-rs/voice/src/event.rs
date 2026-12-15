//! What JT hears from a voice session, in the order it happened.

use crate::ItemId;
use crate::ReplyId;
use crate::RequestId;
use crate::SpeechId;
use crate::VoiceError;

/// Where an audio chunk belongs: its reply, the reply's item, and the part within the item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioPosition {
    pub reply: ReplyId,
    pub item: ItemId,
    pub part: u32,
}

/// Spoken output: base64 PCM16 audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunk {
    pub position: Option<AudioPosition>,
    /// The item the audio belongs to, when the provider names it.
    pub item: Option<ItemId>,
    pub data: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub samples_per_channel: Option<u32>,
}

/// The item a new item follows in the provider's copy of the conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PreviousItem {
    /// The provider did not say; the item follows the latest known item.
    #[default]
    Unknown,
    /// The item is the first in the conversation.
    First,
    Item(ItemId),
}

/// What an added item holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// What the user said.
    UserSpeech,
    /// Something in the user's role that was not spoken, such as typed text.
    UserMessage,
    /// A message of the voice model's.
    AssistantMessage,
    Other,
}

/// What a voice reply or a transcription used, as the provider reports it; a count the
/// provider leaves out is 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VoiceUsage {
    /// Every input token, text and audio, cached or not.
    pub input_tokens: u64,
    /// The part of the input read from the provider's cache.
    pub cached_tokens: u64,
    pub output_tokens: u64,
    /// The part of the output spent on reasoning.
    pub reasoning_tokens: u64,
    /// The audio part of the input.
    pub input_audio_tokens: u64,
    /// The audio part of the output.
    pub output_audio_tokens: u64,
    pub total_tokens: u64,
}

/// How a reply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyStatus {
    Completed,
    Cancelled,
    Failed,
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    /// The provider applied the session's configuration.
    SessionUpdated {
        instructions: Option<String>,
        /// When the provider ends the session, where it says.
        expires_at: Option<std::time::SystemTime>,
    },
    /// The user started speaking; `audio_start_ms` counts all audio sent in the session.
    SpeechStarted {
        speech: Option<SpeechId>,
        audio_start_ms: Option<u64>,
    },
    SpeechStopped {
        speech: Option<SpeechId>,
        audio_end_ms: Option<u64>,
    },
    /// The user's speech became an item; its transcript follows.
    SpeechCommitted {
        speech: SpeechId,
        previous: PreviousItem,
    },
    InputTranscriptDelta {
        speech: Option<SpeechId>,
        delta: String,
    },
    InputTranscriptDone {
        speech: Option<SpeechId>,
        text: String,
        /// What transcribing the speech used, when the provider says.
        usage: Option<VoiceUsage>,
    },
    /// The user's speech will get no transcript.
    InputTranscriptFailed {
        speech: SpeechId,
    },
    /// The provider emptied the input audio it held, after everything sent before the clear.
    InputCleared,
    /// A reply started; `request` names the request it answers, none when the provider replied
    /// by itself.
    ReplyStarted {
        reply: ReplyId,
        request: Option<RequestId>,
    },
    ReplyCancelled {
        reply: Option<ReplyId>,
    },
    ReplyDone {
        reply: Option<ReplyId>,
        status: ReplyStatus,
        /// The reply called a tool whose result gets a reply of its own.
        awaits_tool_result: bool,
        /// What the reply used, when the provider says.
        usage: Option<VoiceUsage>,
    },
    /// Usage from one isolated readout attempt, independent of playback and conversation context.
    ReadoutUsage(VoiceUsage),
    OutputTranscriptDelta {
        item: Option<ItemId>,
        delta: String,
    },
    OutputTranscriptDone {
        item: Option<ItemId>,
        text: String,
    },
    AudioOut(AudioChunk),
    AudioStarted(AudioPosition),
    AudioDone(AudioPosition),
    /// An item was added to the provider's copy of the conversation.
    ItemAdded {
        item: ItemId,
        previous: PreviousItem,
        kind: ItemKind,
    },
    ItemDone {
        item: ItemId,
    },
    /// The model called a tool and its arguments are complete.
    ToolCall {
        call_id: String,
        item: ItemId,
        name: String,
        arguments: String,
    },
    /// The model chose to say nothing; the call needs a result but no reply.
    Silence {
        call_id: String,
        item: ItemId,
    },
    /// The provider dropped tool calls it had made, such as when the user interrupted.
    ToolCallsCancelled {
        call_ids: Vec<String>,
    },
    Error(VoiceError),
}
