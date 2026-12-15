//! What a voice provider can do: part of the voice contract (`codex-voice`), and sent to the
//! HUD when a voice session opens. JT uses a provider's strengths where it has them and its own
//! fallback where it does not, and refuses a provider that lacks what a session needs.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

/// How far the provider's copy of the conversation can be changed during a session.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema, TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case", rename = "VoiceContextEditing")]
pub enum ContextEditing {
    /// Context is set when the session starts and cannot be changed.
    Fixed,
    /// Items can be added after the ones already there.
    Append,
    /// Items can be added anywhere and removed.
    Edit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case", rename = "VoiceAudioEncoding")]
pub enum AudioEncoding {
    /// Signed 16-bit little-endian PCM.
    Pcm16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "VoiceAudioFormat")]
pub struct AudioFormat {
    pub encoding: AudioEncoding,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

/// What an adapter's provider can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCapabilities {
    /// A reply cut off while playing can be truncated to what was heard.
    pub message_truncation: bool,
    /// The provider detects when the user starts and stops speaking.
    pub turn_detection: bool,
    /// That detection can be switched off so JT decides when a turn ends.
    pub can_disable_turn_detection: bool,
    /// The provider transcribes what the user says.
    pub user_transcription: bool,
    /// The provider replies by itself once a tool's result arrives.
    pub auto_tool_reply_generation: bool,
    /// The provider speaks its replies.
    pub audio_output: bool,
    /// A tool call already in the context can be answered later.
    pub manual_function_calls: bool,
    /// The model and the user may speak at once, the model deciding when to yield.
    pub supports_overlapping_speech: bool,
    pub context_editing: ContextEditing,
    pub mutable_instructions: bool,
    pub mutable_tools: bool,
    /// Instructions and tool choice can be given for one reply.
    pub per_response_tool_choice: bool,
    /// The provider can speak given text word for word.
    pub supports_say: bool,
    /// The most characters the provider speaks word for word at once; longer text goes in
    /// parts. None when it sets no limit.
    pub max_say_chars: Option<u32>,
    pub input_audio_formats: Vec<AudioFormat>,
    pub output_audio_formats: Vec<AudioFormat>,
    /// The provider stops its reply itself when the user starts speaking.
    pub handles_input_audio_barge_in: bool,
    pub supports_tool_calls: bool,
    /// Images in the conversation reach the model.
    pub image_input: bool,
    /// Where the model takes no images, the provider answers a question about one as text,
    /// through a session of its own.
    pub supports_image_description: bool,
    pub supports_video_frames: bool,
    /// A dropped session can be resumed with what the provider kept.
    pub supports_session_resumption: bool,
    /// The provider can hand a request to another model itself.
    pub provider_native_delegation: bool,
}

/// What a voice session needs from its provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceRequirements {
    pub audio_output: bool,
    pub tool_calls: bool,
    pub user_transcription: bool,
    pub video_frames: bool,
    /// The least context editing the session's fallbacks can work with.
    pub context_editing: Option<ContextEditing>,
    pub input_audio_format: Option<AudioFormat>,
    pub output_audio_format: Option<AudioFormat>,
}

impl VoiceCapabilities {
    /// Names what `requirements` asks for and the provider cannot do; empty when it can do all.
    pub fn missing(&self, requirements: &VoiceRequirements) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if requirements.audio_output && !self.audio_output {
            missing.push("audio output");
        }
        if requirements.tool_calls && !self.supports_tool_calls {
            missing.push("tool calls");
        }
        if requirements.user_transcription && !self.user_transcription {
            missing.push("user transcription");
        }
        if requirements.video_frames && !self.supports_video_frames {
            missing.push("video frames");
        }
        if requirements
            .context_editing
            .is_some_and(|needed| self.context_editing < needed)
        {
            missing.push("context editing");
        }
        if requirements
            .input_audio_format
            .is_some_and(|format| !self.input_audio_formats.contains(&format))
        {
            missing.push("input audio format");
        }
        if requirements
            .output_audio_format
            .is_some_and(|format| !self.output_audio_formats.contains(&format))
        {
            missing.push("output audio format");
        }
        missing
    }
}

#[cfg(test)]
#[path = "voice_capabilities_tests.rs"]
mod tests;
