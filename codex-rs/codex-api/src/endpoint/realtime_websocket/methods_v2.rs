use crate::endpoint::realtime_websocket::methods_common::REALTIME_AUDIO_SAMPLE_RATE;
use crate::endpoint::realtime_websocket::protocol::AudioFormatType;
use crate::endpoint::realtime_websocket::protocol::NoiseReductionType;
use crate::endpoint::realtime_websocket::protocol::RealtimeInputMode;
use crate::endpoint::realtime_websocket::protocol::RealtimeOutputModality;
use crate::endpoint::realtime_websocket::protocol::RealtimeSessionMode;
use crate::endpoint::realtime_websocket::protocol::RealtimeVoice;
use crate::endpoint::realtime_websocket::protocol::SessionAudio;
use crate::endpoint::realtime_websocket::protocol::SessionAudioFormat;
use crate::endpoint::realtime_websocket::protocol::SessionAudioInput;
use crate::endpoint::realtime_websocket::protocol::SessionAudioOutput;
use crate::endpoint::realtime_websocket::protocol::SessionAudioOutputFormat;
use crate::endpoint::realtime_websocket::protocol::SessionFunctionTool;
use crate::endpoint::realtime_websocket::protocol::SessionInputAudioTranscription;
use crate::endpoint::realtime_websocket::protocol::SessionNoiseReduction;
use crate::endpoint::realtime_websocket::protocol::SessionToolType;
use crate::endpoint::realtime_websocket::protocol::SessionTurnDetection;
use crate::endpoint::realtime_websocket::protocol::SessionType;
use crate::endpoint::realtime_websocket::protocol::SessionUpdateSession;
use crate::endpoint::realtime_websocket::protocol::TurnDetectionType;

const REALTIME_V2_OUTPUT_MODALITY_AUDIO: &str = "audio";
const REALTIME_V2_OUTPUT_MODALITY_TEXT: &str = "text";
const REALTIME_V2_TOOL_CHOICE: &str = "auto";
/// The model that transcribes the user's speech when the session names none.
pub const REALTIME_V2_INPUT_TRANSCRIPTION_MODEL: &str = "gpt-transcribe";

/// Silence that ends a speech turn for the server's voice detection.
pub(super) const REALTIME_V2_SERVER_VAD_SILENCE_MS: u32 = 500;

/// The server's voice detection in both input modes. Push to talk keeps the same
/// judgment of speech but leaves replies and interruptions to the client.
pub(super) fn session_turn_detection(input_mode: RealtimeInputMode) -> SessionTurnDetection {
    let automatic = input_mode == RealtimeInputMode::AlwaysListening;
    SessionTurnDetection {
        r#type: TurnDetectionType::ServerVad,
        interrupt_response: automatic,
        create_response: automatic,
        silence_duration_ms: REALTIME_V2_SERVER_VAD_SILENCE_MS,
    }
}

pub(super) fn session_update_session(
    instructions: String,
    session_mode: RealtimeSessionMode,
    output_modality: RealtimeOutputModality,
    voice: RealtimeVoice,
    input_mode: RealtimeInputMode,
    transcription_model: Option<&str>,
) -> SessionUpdateSession {
    let transcription = Some(SessionInputAudioTranscription {
        model: transcription_model
            .unwrap_or(REALTIME_V2_INPUT_TRANSCRIPTION_MODEL)
            .to_string(),
    });
    match session_mode {
        RealtimeSessionMode::Conversational => SessionUpdateSession {
            id: None,
            r#type: SessionType::Realtime,
            model: None,
            instructions: Some(instructions),
            output_modalities: Some(vec![output_modality_value(output_modality).to_string()]),
            audio: SessionAudio {
                input: SessionAudioInput {
                    format: SessionAudioFormat {
                        r#type: AudioFormatType::AudioPcm,
                        rate: REALTIME_AUDIO_SAMPLE_RATE,
                    },
                    noise_reduction: Some(SessionNoiseReduction {
                        r#type: NoiseReductionType::NearField,
                    }),
                    transcription,
                    turn_detection: Some(session_turn_detection(input_mode)),
                },
                output: Some(SessionAudioOutput {
                    format: Some(SessionAudioOutputFormat {
                        r#type: AudioFormatType::AudioPcm,
                        rate: REALTIME_AUDIO_SAMPLE_RATE,
                    }),
                    voice,
                }),
            },
            tools: Some(vec![{
                let silence = codex_voice::remain_silent_tool();
                SessionFunctionTool {
                    r#type: SessionToolType::Function,
                    name: silence.name,
                    description: silence.description,
                    parameters: silence.parameters,
                }
            }]),
            tool_choice: Some(REALTIME_V2_TOOL_CHOICE.to_string()),
        },
        RealtimeSessionMode::Transcription => SessionUpdateSession {
            id: None,
            r#type: SessionType::Transcription,
            model: None,
            instructions: None,
            output_modalities: None,
            audio: SessionAudio {
                input: SessionAudioInput {
                    format: SessionAudioFormat {
                        r#type: AudioFormatType::AudioPcm,
                        rate: REALTIME_AUDIO_SAMPLE_RATE,
                    },
                    noise_reduction: None,
                    transcription,
                    turn_detection: None,
                },
                output: None,
            },
            tools: None,
            tool_choice: None,
        },
    }
}

fn output_modality_value(output_modality: RealtimeOutputModality) -> &'static str {
    match output_modality {
        RealtimeOutputModality::Text => REALTIME_V2_OUTPUT_MODALITY_TEXT,
        RealtimeOutputModality::Audio => REALTIME_V2_OUTPUT_MODALITY_AUDIO,
    }
}

pub(super) fn websocket_intent() -> Option<&'static str> {
    None
}
