use pretty_assertions::assert_eq;

use super::*;

const PCM_24K: AudioFormat = AudioFormat {
    encoding: AudioEncoding::Pcm16,
    sample_rate_hz: 24_000,
    channels: 1,
};
const PCM_16K: AudioFormat = AudioFormat {
    encoding: AudioEncoding::Pcm16,
    sample_rate_hz: 16_000,
    channels: 1,
};

/// A provider that can append to its context but not edit it, speaks 24 kHz audio and has
/// no tools, transcription or video.
fn append_only() -> VoiceCapabilities {
    VoiceCapabilities {
        message_truncation: false,
        turn_detection: true,
        can_disable_turn_detection: true,
        user_transcription: false,
        auto_tool_reply_generation: false,
        audio_output: true,
        manual_function_calls: false,
        supports_overlapping_speech: false,
        context_editing: ContextEditing::Append,
        mutable_instructions: false,
        mutable_tools: false,
        per_response_tool_choice: false,
        supports_say: false,
        max_say_chars: None,
        input_audio_formats: vec![PCM_16K],
        output_audio_formats: vec![PCM_24K],
        handles_input_audio_barge_in: true,
        supports_tool_calls: false,
        image_input: false,
        supports_image_description: false,
        supports_video_frames: false,
        supports_session_resumption: true,
        provider_native_delegation: false,
    }
}

#[test]
fn a_provider_with_everything_needed_misses_nothing() {
    let requirements = VoiceRequirements {
        audio_output: true,
        context_editing: Some(ContextEditing::Append),
        input_audio_format: Some(PCM_16K),
        output_audio_format: Some(PCM_24K),
        ..VoiceRequirements::default()
    };

    assert_eq!(append_only().missing(&requirements), Vec::<&str>::new());
}

#[test]
fn every_missing_capability_is_named() {
    let requirements = VoiceRequirements {
        audio_output: true,
        tool_calls: true,
        user_transcription: true,
        video_frames: true,
        context_editing: Some(ContextEditing::Edit),
        input_audio_format: Some(PCM_24K),
        output_audio_format: Some(PCM_16K),
    };

    assert_eq!(
        append_only().missing(&requirements),
        vec![
            "tool calls",
            "user transcription",
            "video frames",
            "context editing",
            "input audio format",
            "output audio format",
        ]
    );
}
