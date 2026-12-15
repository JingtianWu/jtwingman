use crate::endpoint::realtime_websocket::methods_v2::REALTIME_V2_SERVER_VAD_SILENCE_MS;
use crate::endpoint::realtime_websocket::methods_v2::session_update_session as v2_session_update_session;
use crate::endpoint::realtime_websocket::methods_v2::websocket_intent as v2_websocket_intent;
use crate::endpoint::realtime_websocket::protocol::RealtimeInputMode;
use crate::endpoint::realtime_websocket::protocol::RealtimeOutboundMessage;
use crate::endpoint::realtime_websocket::protocol::RealtimeOutputModality;
use crate::endpoint::realtime_websocket::protocol::RealtimeSessionMode;
use crate::endpoint::realtime_websocket::protocol::RealtimeVoice;

pub(super) const REALTIME_AUDIO_SAMPLE_RATE: u32 = 24_000;

/// Silence the server's voice detection needs to end a speech turn.
pub const REALTIME_SERVER_VAD_SILENCE_MS: u32 = REALTIME_V2_SERVER_VAD_SILENCE_MS;

pub(super) fn session_update_message(
    instructions: String,
    session_mode: RealtimeSessionMode,
    output_modality: RealtimeOutputModality,
    voice: RealtimeVoice,
    input_mode: RealtimeInputMode,
    transcription_model: Option<&str>,
) -> RealtimeOutboundMessage {
    RealtimeOutboundMessage::SessionUpdate {
        session: v2_session_update_session(
            instructions,
            session_mode,
            output_modality,
            voice,
            input_mode,
            transcription_model,
        ),
    }
}

pub(super) fn websocket_intent() -> Option<&'static str> {
    v2_websocket_intent()
}
