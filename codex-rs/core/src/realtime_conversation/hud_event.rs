//! The HUD's voice events, made from the voice adapter's.

use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeFunctionCall;
use codex_protocol::protocol::RealtimeInputAudioSpeechStarted;
use codex_protocol::protocol::RealtimeInputAudioSpeechStopped;
use codex_protocol::protocol::RealtimeItemKind;
use codex_protocol::protocol::RealtimeNoopRequested;
use codex_protocol::protocol::RealtimePreviousItem;
use codex_protocol::protocol::RealtimeResponseCancelled;
use codex_protocol::protocol::RealtimeResponseCreated;
use codex_protocol::protocol::RealtimeResponseDone;
use codex_protocol::protocol::RealtimeResponseStatus;
use codex_protocol::protocol::RealtimeTranscriptDelta;
use codex_protocol::protocol::RealtimeTranscriptDone;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_voice::AudioPosition;
use codex_voice::ItemId;
use codex_voice::ItemKind;
use codex_voice::PreviousItem;
use codex_voice::ReplyId;
use codex_voice::ReplyStatus;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;

/// The HUD event for an adapter event; `None` for what the HUD has no event for.
pub(super) fn hud_event(event: VoiceEvent, session_id: &str) -> Option<RealtimeEvent> {
    Some(match event {
        VoiceEvent::SessionUpdated { instructions, .. } => RealtimeEvent::SessionUpdated {
            realtime_session_id: session_id.to_string(),
            instructions,
        },
        VoiceEvent::SpeechStarted {
            speech,
            audio_start_ms,
        } => RealtimeEvent::InputAudioSpeechStarted(RealtimeInputAudioSpeechStarted {
            item_id: speech.map(|speech| speech.0),
            audio_start_ms,
        }),
        VoiceEvent::SpeechStopped {
            speech,
            audio_end_ms,
        } => RealtimeEvent::InputAudioSpeechStopped(RealtimeInputAudioSpeechStopped {
            item_id: speech.map(|speech| speech.0),
            audio_end_ms,
        }),
        VoiceEvent::SpeechCommitted { speech, previous } => RealtimeEvent::InputAudioCommitted {
            item_id: speech.0,
            previous_item_id: previous_item(previous),
        },
        VoiceEvent::InputTranscriptDelta { speech, delta } => {
            RealtimeEvent::InputTranscriptDelta(RealtimeTranscriptDelta {
                delta,
                item_id: speech.map(|speech| speech.0),
            })
        }
        VoiceEvent::InputTranscriptDone { speech, text, .. } => {
            RealtimeEvent::InputTranscriptDone(RealtimeTranscriptDone {
                text,
                item_id: speech.map(|speech| speech.0),
            })
        }
        VoiceEvent::InputTranscriptFailed { speech } => {
            RealtimeEvent::InputTranscriptFailed { item_id: speech.0 }
        }
        VoiceEvent::InputCleared => RealtimeEvent::InputAudioCleared,
        VoiceEvent::ReplyStarted { reply, request } => {
            RealtimeEvent::ResponseCreated(RealtimeResponseCreated {
                response_id: Some(reply.0),
                request_id: request.map(|request| request.0),
            })
        }
        VoiceEvent::ReplyCancelled { reply } => {
            RealtimeEvent::ResponseCancelled(RealtimeResponseCancelled {
                response_id: reply.map(|reply| reply.0),
            })
        }
        VoiceEvent::ReplyDone {
            reply,
            status,
            awaits_tool_result,
            usage,
        } => RealtimeEvent::ResponseDone(RealtimeResponseDone {
            status: match status {
                ReplyStatus::Completed => RealtimeResponseStatus::Completed,
                ReplyStatus::Cancelled => RealtimeResponseStatus::Cancelled,
                ReplyStatus::Failed => RealtimeResponseStatus::Failed,
                ReplyStatus::Incomplete => RealtimeResponseStatus::Incomplete,
            },
            function_call: awaits_tool_result,
            response_id: reply.map(|reply| reply.0),
            total_tokens: usage.map(|usage| usage.total_tokens),
        }),
        VoiceEvent::ReadoutUsage(_) => return None,
        VoiceEvent::OutputTranscriptDelta { item, delta } => {
            RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
                delta,
                item_id: item.map(|item| item.0),
            })
        }
        VoiceEvent::OutputTranscriptDone { item, text } => {
            RealtimeEvent::OutputTranscriptDone(RealtimeTranscriptDone {
                text,
                item_id: item.map(|item| item.0),
            })
        }
        VoiceEvent::AudioOut(chunk) => RealtimeEvent::AudioOut(RealtimeAudioFrame {
            item_id: chunk.item.map(|item| item.0),
            position: chunk.position.map(hud_position),
            data: chunk.data,
            sample_rate: chunk.sample_rate,
            num_channels: chunk.channels,
            samples_per_channel: chunk.samples_per_channel,
        }),
        VoiceEvent::AudioStarted(position) => {
            RealtimeEvent::AudioOutputStarted(hud_position(position))
        }
        VoiceEvent::AudioDone(position) => RealtimeEvent::AudioOutputDone(hud_position(position)),
        VoiceEvent::ItemAdded {
            item,
            previous,
            kind,
        } => RealtimeEvent::ConversationItemAdded {
            item_id: item.0,
            previous_item_id: previous_item(previous),
            kind: match kind {
                ItemKind::UserSpeech => RealtimeItemKind::UserSpeech,
                ItemKind::UserMessage => RealtimeItemKind::UserMessage,
                ItemKind::AssistantMessage => RealtimeItemKind::AssistantMessage,
                ItemKind::Other => RealtimeItemKind::Other,
            },
        },
        VoiceEvent::ItemDone { item } => RealtimeEvent::ConversationItemDone { item_id: item.0 },
        VoiceEvent::ToolCall {
            call_id,
            item,
            name,
            arguments,
        } => RealtimeEvent::FunctionCallRequested(RealtimeFunctionCall {
            call_id,
            item_id: item.0,
            name,
            arguments,
        }),
        VoiceEvent::Silence { call_id, item } => {
            RealtimeEvent::NoopRequested(RealtimeNoopRequested {
                call_id,
                item_id: item.0,
            })
        }
        // The OpenAI adapter never cancels a call itself; the second voice adapter brings it.
        VoiceEvent::ToolCallsCancelled { .. } => return None,
        VoiceEvent::Error(error) => voice_failure(error),
    })
}

/// The HUD's failure event: one reconnecting cannot repair is permanent, and the provider's
/// idle close is an idle end, not a failure.
pub(super) fn voice_failure(error: VoiceError) -> RealtimeEvent {
    match error.class {
        VoiceErrorClass::Permanent | VoiceErrorClass::Configuration => {
            RealtimeEvent::PermanentError(error.message)
        }
        VoiceErrorClass::Idle => RealtimeEvent::IdleEnded(error.message),
        VoiceErrorClass::Transient
        | VoiceErrorClass::ReplyInProgress
        | VoiceErrorClass::NothingToInterrupt => RealtimeEvent::Error(error.message),
    }
}

fn previous_item(previous: PreviousItem) -> RealtimePreviousItem {
    match previous {
        PreviousItem::Unknown => RealtimePreviousItem::Unknown,
        PreviousItem::First => RealtimePreviousItem::First,
        PreviousItem::Item(item) => RealtimePreviousItem::Item(item.0),
    }
}

pub(super) fn hud_position(position: AudioPosition) -> RealtimeAudioPosition {
    RealtimeAudioPosition {
        response_id: position.reply.0,
        item_id: position.item.0,
        content_index: position.part,
    }
}

/// The adapter's position for one the HUD reported.
pub(crate) fn voice_position(position: &RealtimeAudioPosition) -> AudioPosition {
    AudioPosition {
        reply: ReplyId(position.response_id.clone()),
        item: ItemId(position.item_id.clone()),
        part: position.content_index,
    }
}
