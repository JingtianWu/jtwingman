//! Isolated readout results published through the Qwen voice session.

use super::*;
use crate::endpoint::realtime_websocket::qwen_readout::Spoken;
use crate::endpoint::realtime_websocket::qwen_readout::read_out;

/// Reads `text` out and reports it as `reply`, unless an interrupt dropped it first.
pub(super) async fn speak(
    readout: Readout,
    text: String,
    reply: String,
    state: SharedState,
    writer: RealtimeWebsocketWriter,
    sender: async_channel::Sender<Result<VoiceEvent, VoiceError>>,
) {
    // History is best effort; it must never manufacture playback confirmation.
    let refused = lock(&state).refused.clone();
    add_note(
        &writer,
        refused,
        format!(
            "{BACKEND_TEXT_PREFIX}[RESULT_AVAILABLE] {}",
            json!({"kind": "task_result", "status": "available_not_announced", "payload": text})
        ),
    )
    .await;
    // A readout that missed the words, timed out or was refused is tried once more before the
    // answer is given up on.
    let mut report_usage = |usage| {
        let _ = sender.try_send(Ok(VoiceEvent::ReadoutUsage(usage)));
    };
    let spoken = match read_out(&readout, &text, &mut report_usage).await {
        Ok(spoken) => Ok(spoken),
        Err(err) => {
            tracing::warn!("Qwen voice could not speak the words, trying once more: {err}");
            read_out(&readout, &text, &mut report_usage).await
        }
    };
    let mut state = lock(&state);
    if state.speaking.as_ref().map(|(current, _)| current) != Some(&reply) {
        return;
    }
    let item = ItemId(format!("{reply}_item"));
    let position = AudioPosition {
        reply: ReplyId(reply.clone()),
        item: item.clone(),
        part: 0,
    };
    let events = match spoken {
        Ok(Spoken { audio, transcript }) => {
            state.unheard.insert(reply.clone(), transcript.clone());
            let mut events = vec![
                VoiceEvent::ItemAdded {
                    item: item.clone(),
                    previous: codex_voice::PreviousItem::Unknown,
                    kind: codex_voice::ItemKind::AssistantMessage,
                },
                VoiceEvent::AudioStarted(position.clone()),
            ];
            events.extend(audio.into_iter().map(|data| {
                VoiceEvent::AudioOut(codex_voice::AudioChunk {
                    position: Some(position.clone()),
                    item: Some(item.clone()),
                    data,
                    sample_rate: QWEN_OUTPUT_SAMPLE_RATE,
                    channels: 1,
                    samples_per_channel: None,
                })
            }));
            events.extend([
                VoiceEvent::AudioDone(position),
                VoiceEvent::OutputTranscriptDone {
                    item: Some(item.clone()),
                    text: transcript,
                },
                VoiceEvent::ItemDone { item },
                VoiceEvent::ReplyDone {
                    reply: Some(ReplyId(reply)),
                    status: ReplyStatus::Completed,
                    awaits_tool_result: false,
                    usage: None,
                },
            ]);
            events
        }
        Err(err) => {
            tracing::warn!("Qwen voice could not speak the words: {err}");
            let done = VoiceEvent::ReplyDone {
                reply: Some(ReplyId(reply)),
                status: ReplyStatus::Failed,
                awaits_tool_result: false,
                usage: None,
            };
            vec![done]
        }
    };
    // The channel is unbounded. Publish under the same lock as interrupt/close so a
    // cancelled readout can never resume publishing its buffered audio.
    for event in events {
        if sender.try_send(Ok(event)).is_err() {
            break;
        }
    }
    state.speaking = None;
}
