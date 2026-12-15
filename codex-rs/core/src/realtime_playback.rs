use crate::realtime_conversation::voice_position;
use base64::Engine;
use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeResponseStatus;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_protocol::realtime_playback::RealtimePlaybackItem;
use codex_protocol::realtime_playback::RealtimePlaybackOutcome;
use codex_voice::VoiceSession;
use std::collections::HashSet;

struct AudioPart {
    position: RealtimeAudioPosition,
    received_frames: u64,
    sample_rate: u32,
}

/// Provider-side output ownership. Only the native sink measures played frames.
#[derive(Default)]
pub(super) struct RealtimePlayback {
    parts: Vec<AudioPart>,
    cancelled: HashSet<String>,
    active_response: Option<String>,
}

impl RealtimePlayback {
    pub(super) fn observe(&mut self, event: &RealtimeEvent) -> bool {
        match event {
            RealtimeEvent::ResponseCreated(response) => {
                self.active_response = response.response_id.clone();
            }
            RealtimeEvent::ResponseDone(response) => {
                if response.status == RealtimeResponseStatus::Cancelled
                    && let Some(id) = &response.response_id
                {
                    self.cancelled.insert(id.clone());
                }
                if self.active_response == response.response_id {
                    self.active_response = None;
                }
            }
            RealtimeEvent::ResponseCancelled(response) => {
                if self.active_response == response.response_id {
                    self.active_response = None;
                }
                if let Some(id) = &response.response_id {
                    self.cancelled.insert(id.clone());
                }
            }
            RealtimeEvent::AudioOutputStarted(position) => {
                if self.cancelled.contains(&position.response_id) {
                    return false;
                }
                self.part(position.clone());
            }
            RealtimeEvent::AudioOut(frame) => {
                let Some(position) = &frame.position else {
                    return true;
                };
                if self.cancelled.contains(&position.response_id) {
                    return false;
                }
                let part = self.part(position.clone());
                part.sample_rate = frame.sample_rate;
                part.received_frames += frame_samples(frame);
            }
            RealtimeEvent::InputAudioSpeechStarted(_) => {
                self.cancelled.extend(
                    self.parts
                        .iter()
                        .map(|part| part.position.response_id.clone()),
                );
            }
            _ => {}
        }
        true
    }

    fn part(&mut self, position: RealtimeAudioPosition) -> &mut AudioPart {
        let index = match self.parts.iter().position(|part| part.position == position) {
            Some(index) => index,
            None => {
                self.parts.push(AudioPart {
                    position,
                    received_frames: 0,
                    sample_rate: 24_000,
                });
                self.parts.len() - 1
            }
        };
        &mut self.parts[index]
    }

    /// Whether all audio that reached the client has been played or cut.
    pub(super) fn is_idle(&self) -> bool {
        self.parts.is_empty()
    }

    /// Whether any audio of the response reached the client and is not yet settled.
    pub(super) fn has_audio(&self, response_id: Option<&str>) -> bool {
        self.parts
            .iter()
            .any(|part| Some(part.position.response_id.as_str()) == response_id)
    }

    pub(super) fn interrupts_active(&self, items: &[RealtimePlaybackItem]) -> bool {
        items.iter().any(|item| {
            matches!(
                item.outcome,
                RealtimePlaybackOutcome::Interrupted | RealtimePlaybackOutcome::Failed
            ) && self.active_response.as_ref() == Some(&item.position.response_id)
                && self.parts.iter().any(|part| part.position == item.position)
        })
    }

    pub(super) async fn apply(
        &mut self,
        items: Vec<RealtimePlaybackItem>,
        voice: &dyn VoiceSession,
    ) -> anyhow::Result<bool> {
        let mut failed = false;
        for item in items {
            // The item plays on; its result settles it.
            if item.outcome == RealtimePlaybackOutcome::Playing {
                continue;
            }
            let Some(index) = self
                .parts
                .iter()
                .position(|part| part.position == item.position)
            else {
                continue;
            };
            let part = self.parts.remove(index);
            anyhow::ensure!(
                item.played_frames <= part.received_frames,
                "playback report exceeds received audio"
            );
            match item.outcome {
                RealtimePlaybackOutcome::Playing => {}
                RealtimePlaybackOutcome::Completed => {
                    voice
                        .playback_finished(voice_position(&part.position))
                        .await?;
                }
                RealtimePlaybackOutcome::Interrupted | RealtimePlaybackOutcome::Failed => {
                    self.cancelled.insert(part.position.response_id.clone());
                    let audio_end_ms =
                        item.played_frames * 1000 / u64::from(part.sample_rate.max(1));
                    voice
                        .truncate(voice_position(&part.position), audio_end_ms)
                        .await?;
                    failed |= item.outcome == RealtimePlaybackOutcome::Failed;
                }
            }
        }
        Ok(failed)
    }
}

/// A frame's samples per channel: 16-bit samples, counted from its data when not given.
pub(crate) fn frame_samples(frame: &RealtimeAudioFrame) -> u64 {
    frame
        .samples_per_channel
        .map(u64::from)
        .or_else(|| {
            let data = base64::engine::general_purpose::STANDARD
                .decode(&frame.data)
                .ok()?;
            (frame.num_channels > 0)
                .then(|| data.len() as u64 / (2 * u64::from(frame.num_channels)))
        })
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "realtime_playback_tests.rs"]
mod tests;
