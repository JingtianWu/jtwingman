//! Push-to-talk turns. The talk key opens and ends a turn; the server's voice detection
//! judges whether it held speech. A turn resolves when the server confirms the buffer clear
//! sent after the turn's audio, so every voice-detection event of the turn has arrived by
//! then. Until a turn resolves its speech is held back from history, memory and clients, so
//! taken-back speech never reaches them.
//!
//! The turns belong to the voice session's recovery ledger: a key action changes them when it
//! is accepted, and the connection's task sends what the action needs on the wire.

use super::RealtimeResponseCreateOrigin;
use super::RealtimeResponseCreateQueue;
use super::VOICE_TURN_SILENCE_MS;
use super::recovery::VoiceTurnResolution;
use super::recovery::VoiceTurnWire;
use super::speech_audio::INPUT_SAMPLE_RATE;
use super::speech_audio::SpeechAudio;
use super::turn_detection;
use async_channel::Sender;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeItemKind;
use codex_protocol::protocol::RealtimeVoiceTurn;
use codex_voice::AudioFrame;
use codex_voice::ContextEdit;
use codex_voice::ItemId;
use codex_voice::VoiceSession;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use tracing::warn;

pub(super) struct VoiceTurns {
    input_mode: RealtimeInputMode,
    /// A mode change asked for while turns were pending; it takes effect once they resolve.
    pending_input_mode: Option<RealtimeInputMode>,
    /// Turns in the order the server processes them; voice-detection events belong to
    /// the front turn.
    turns: VecDeque<VoiceTurnState>,
}

#[derive(Default)]
struct VoiceTurnState {
    heard: bool,
    items: Vec<String>,
    ending: Option<VoiceTurnEnding>,
    audio: SpeechAudio,
    /// Sent again after a lost connection, with no press of its own.
    resent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VoiceTurnEnding {
    /// The talk key went up: answered if speech was heard in it or in an earlier unanswered turn.
    Release,
    /// The turn was taken back: its speech is removed everywhere, and nothing is answered.
    Discard,
    /// JT was stopped before answering a released turn: no reply, while the speech stays in
    /// the chat and in the model's context.
    Stop,
    /// Speech sent again after a lost connection: the input it belongs to decides its reply.
    Resent,
}

/// A turn the server finished processing.
pub(super) struct ResolvedTurn {
    pub(super) ending: VoiceTurnEnding,
    pub(super) heard: bool,
    pub(super) items: Vec<String>,
    /// A newer press began before this turn resolved.
    pub(super) superseded: bool,
    pub(super) audio: SpeechAudio,
    /// Sent again after a lost connection: clients never saw its press.
    pub(super) resent: bool,
    /// A mode change that waited for the turns to resolve, due now.
    pub(super) input_mode: Option<RealtimeInputMode>,
}

/// Digital silence after a turn's audio: longer than the voice detection's silence window,
/// so speech still open at the key release ends inside the turn.
const VOICE_TURN_FLUSH_MS: u32 = VOICE_TURN_SILENCE_MS + 300;
pub(super) const VOICE_TURN_FLUSH_SAMPLES: u64 =
    INPUT_SAMPLE_RATE * VOICE_TURN_FLUSH_MS as u64 / 1000;

impl VoiceTurns {
    pub(super) fn is_idle(&self) -> bool {
        self.turns.is_empty()
    }

    pub(super) fn new(input_mode: RealtimeInputMode) -> Self {
        Self {
            input_mode,
            pending_input_mode: None,
            turns: VecDeque::new(),
        }
    }

    pub(super) fn push_to_talk(&self) -> bool {
        self.input_mode == RealtimeInputMode::PushToTalk
    }

    /// Waits for pending turns, so a turn is never left without its end. Returns the mode to
    /// apply now.
    pub(super) fn set_input_mode(
        &mut self,
        input_mode: RealtimeInputMode,
    ) -> Option<RealtimeInputMode> {
        if self.turns.is_empty() {
            return self.apply_input_mode(input_mode);
        }
        self.pending_input_mode = (input_mode != self.input_mode).then_some(input_mode);
        None
    }

    fn apply_input_mode(&mut self, input_mode: RealtimeInputMode) -> Option<RealtimeInputMode> {
        if input_mode == self.input_mode {
            return None;
        }
        self.input_mode = input_mode;
        Some(input_mode)
    }

    pub(super) fn begin(&mut self) {
        self.turns.push_back(VoiceTurnState::default());
    }

    /// Ends the open turn. False when no turn is open.
    pub(super) fn finish(&mut self, ending: VoiceTurnEnding) -> bool {
        let Some(turn) = self.turns.back_mut().filter(|turn| turn.ending.is_none()) else {
            warn!("push-to-talk turn end without an open turn");
            return false;
        };
        turn.ending = Some(ending);
        true
    }

    /// Released turns not yet answered are abandoned; their speech stays.
    pub(super) fn stop(&mut self) {
        for turn in &mut self.turns {
            if turn.ending == Some(VoiceTurnEnding::Release) {
                turn.ending = Some(VoiceTurnEnding::Stop);
            }
        }
    }

    /// The audio of the turn the talk key holds open.
    pub(super) fn open_turn_audio(&mut self) -> Option<&mut SpeechAudio> {
        if !self.push_to_talk() {
            return None;
        }
        self.turns
            .back_mut()
            .filter(|turn| turn.ending.is_none())
            .map(|turn| &mut turn.audio)
    }

    /// A new connection starts with no turn of its own; returns the turns the lost one left,
    /// with how each ended so far.
    pub(super) fn restart(
        &mut self,
        input_mode: RealtimeInputMode,
    ) -> Vec<(Option<VoiceTurnEnding>, SpeechAudio)> {
        let turns = std::mem::replace(self, Self::new(input_mode)).turns;
        turns
            .into_iter()
            .map(|turn| (turn.ending, turn.audio))
            .collect()
    }

    /// A turn sent again whole, with how it ends.
    pub(super) fn push_resent(&mut self, ending: VoiceTurnEnding, audio: SpeechAudio) {
        self.turns.push_back(VoiceTurnState {
            ending: Some(ending),
            audio,
            resent: true,
            ..VoiceTurnState::default()
        });
    }

    /// Whether the turn the server is processing was sent again after a loss.
    pub(super) fn front_resent(&self) -> bool {
        self.turns.front().is_some_and(|turn| turn.resent)
    }

    /// Released speech still awaiting the server, including a replay interrupted by another loss.
    pub(super) fn has_released_audio(&self) -> bool {
        self.turns.iter().any(|turn| {
            matches!(
                turn.ending,
                Some(VoiceTurnEnding::Release | VoiceTurnEnding::Resent)
            ) && !turn.audio.is_empty()
        })
    }

    /// Voice detection and commits of the front turn. Returns false when always-listening
    /// handles the event instead.
    pub(super) fn observe(&mut self, event: &RealtimeEvent) -> bool {
        if !self.push_to_talk() {
            return false;
        }
        if let Some(turn) = self.turns.front_mut() {
            if let RealtimeEvent::InputAudioSpeechStarted(_) = event {
                turn.heard = true;
            }
            if let RealtimeEvent::InputAudioCommitted { item_id, .. } = event {
                turn.items.push(item_id.clone());
            }
        }
        true
    }

    /// The server confirmed the clear that ends the front turn.
    pub(super) fn resolve(&mut self) -> Option<ResolvedTurn> {
        if self.turns.front().is_none_or(|turn| turn.ending.is_none()) {
            return None;
        }
        let VoiceTurnState {
            heard,
            items,
            ending: Some(ending),
            audio,
            resent,
        } = self.turns.pop_front()?
        else {
            return None;
        };
        let superseded = !self.turns.is_empty();
        let input_mode = match self.pending_input_mode.take() {
            Some(input_mode) if !superseded => self.apply_input_mode(input_mode),
            pending => {
                self.pending_input_mode = pending;
                None
            }
        };
        Some(ResolvedTurn {
            ending,
            heard,
            items,
            superseded,
            audio,
            resent,
            input_mode,
        })
    }
}

/// Sends what an accepted key action needs.
pub(super) async fn send_voice_turn_wire(
    wire: VoiceTurnWire,
    voice: &Arc<dyn VoiceSession>,
    events_tx: &Sender<RealtimeEvent>,
    response_create_queue: &mut RealtimeResponseCreateQueue,
) -> anyhow::Result<()> {
    match wire {
        VoiceTurnWire::Begin => {
            response_create_queue.cancel_active(voice.as_ref()).await?;
            response_create_queue.user_speaking = true;
            events_tx
                .send(RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Started))
                .await?;
            Ok(())
        }
        VoiceTurnWire::End => send_turn_end(voice.as_ref()).await,
        VoiceTurnWire::Stop => {
            // Calls of the stopped epoch hold no later continuation.
            let running = response_create_queue.recovery.lock().tools.running_calls();
            response_create_queue
                .pending_calls
                .retain(|call_id| running.contains(call_id));
            response_create_queue.cancel_active(voice.as_ref()).await
        }
        VoiceTurnWire::Reask(generation) => {
            response_create_queue
                .request_create(
                    voice.as_ref(),
                    RealtimeResponseCreateOrigin::Input(generation),
                    "reconnect",
                )
                .await
        }
        VoiceTurnWire::InputMode(input_mode) => {
            send_input_mode(input_mode, voice.as_ref(), response_create_queue).await
        }
    }
}

/// Sends what a turn the server finished needs: its reply, the removal of discarded speech,
/// and a mode change that waited for it.
pub(super) async fn send_voice_turn_resolution(
    resolution: VoiceTurnResolution,
    voice: &Arc<dyn VoiceSession>,
    events_tx: &Sender<RealtimeEvent>,
    response_create_queue: &mut RealtimeResponseCreateQueue,
) -> anyhow::Result<()> {
    response_create_queue.user_speaking = resolution.superseded;
    if !resolution.discarded_items.is_empty() {
        delete_discarded_items(voice, resolution.discarded_items);
    }
    if resolution.reply_requested {
        response_create_queue
            .request_create(
                voice.as_ref(),
                RealtimeResponseCreateOrigin::Input(resolution.generation),
                "voice turn",
            )
            .await?;
    } else {
        // Tool results held while the key was down can be answered now.
        response_create_queue
            .send_create_if_ready(voice.as_ref(), "voice turn")
            .await?;
    }
    let ended = if resolution.resent {
        RealtimeVoiceTurn::ResentEnded
    } else {
        RealtimeVoiceTurn::Ended {
            reply_requested: resolution.reply_requested,
            discarded: resolution.discarded,
        }
    };
    events_tx.send(RealtimeEvent::VoiceTurn(ended)).await?;
    if let Some(input_mode) = resolution.input_mode {
        send_input_mode(input_mode, voice.as_ref(), response_create_queue).await?;
    }
    for frame in resolution.released {
        voice.push_audio(super::audio_frame(frame)).await?;
    }
    Ok(())
}

/// Moves the connection's voice detection to another mode.
pub(super) async fn send_input_mode(
    input_mode: RealtimeInputMode,
    voice: &dyn VoiceSession,
    response_create_queue: &mut RealtimeResponseCreateQueue,
) -> anyhow::Result<()> {
    let jt_replies = response_create_queue.recovery.lock().steps.is_some();
    voice
        .update_turn_detection(turn_detection(input_mode, jt_replies))
        .await?;
    response_create_queue.user_speaking = false;
    Ok(())
}

/// Sends the silence that closes speech still open at the key release, then the clear whose
/// confirmation ends the turn.
async fn send_turn_end(voice: &dyn VoiceSession) -> anyhow::Result<()> {
    let silence = vec![0u8; VOICE_TURN_FLUSH_SAMPLES as usize * 2];
    voice
        .push_audio(AudioFrame {
            data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, silence),
            sample_rate: INPUT_SAMPLE_RATE as u32,
            channels: 1,
            samples_per_channel: Some(VOICE_TURN_FLUSH_SAMPLES as u32),
        })
        .await?;
    voice.clear_audio().await?;
    Ok(())
}

/// Removes a discarded turn's speech items from the model. The update runs on its own, so a
/// failed removal never ends the voice session.
fn delete_discarded_items(voice: &Arc<dyn VoiceSession>, items: Vec<String>) {
    let voice = Arc::clone(voice);
    tokio::spawn(async move {
        if let Err(err) = voice
            .edit_context(ContextEdit {
                remove: items.into_iter().map(ItemId).collect(),
                ..ContextEdit::default()
            })
            .await
        {
            warn!("failed to delete a voice turn item: {err}");
        }
    });
}

/// Holds a push-to-talk turn's speech until the turn resolves.
#[derive(Default)]
pub(super) struct VoiceTurnHold {
    /// Turns started and not yet ended; a new press can start before the previous turn ends.
    open: usize,
    held_items: HashSet<String>,
    held: Vec<RealtimeEvent>,
    dropped_items: HashSet<String>,
}

impl VoiceTurnHold {
    /// Returns the events to deliver now, in order.
    pub(super) fn admit(&mut self, event: RealtimeEvent) -> Vec<RealtimeEvent> {
        if let RealtimeEvent::VoiceTurn(turn) = &event {
            match turn {
                RealtimeVoiceTurn::Started => {
                    self.open += 1;
                    return Vec::new();
                }
                RealtimeVoiceTurn::Ended { .. } | RealtimeVoiceTurn::ResentEnded => {
                    self.open = self.open.saturating_sub(1);
                    let mut delivered = Vec::new();
                    if matches!(
                        turn,
                        RealtimeVoiceTurn::Ended {
                            discarded: true,
                            ..
                        }
                    ) {
                        self.held.clear();
                        self.dropped_items.extend(self.held_items.drain());
                    } else {
                        self.held_items.clear();
                        delivered.append(&mut self.held);
                    }
                    delivered.push(event);
                    return delivered;
                }
            }
        }
        let Some((item_id, new_item)) = user_item(&event) else {
            return vec![event];
        };
        if self.dropped_items.contains(&item_id) {
            return Vec::new();
        }
        // Items created while a turn is open belong to it; later events follow their item,
        // so a late transcript of an already released turn is never held by a newer one.
        if (new_item && self.open > 0) || self.held_items.contains(&item_id) {
            self.held_items.insert(item_id);
            self.held.push(event);
            return Vec::new();
        }
        vec![event]
    }
}

/// The user's speech item an event belongs to, and whether the event creates it.
fn user_item(event: &RealtimeEvent) -> Option<(String, bool)> {
    match event {
        RealtimeEvent::InputAudioCommitted { item_id, .. } => Some((item_id.clone(), true)),
        RealtimeEvent::ConversationItemAdded {
            item_id,
            kind: RealtimeItemKind::UserSpeech | RealtimeItemKind::UserMessage,
            ..
        } => Some((item_id.clone(), true)),
        RealtimeEvent::InputTranscriptFailed { item_id } => Some((item_id.clone(), false)),
        RealtimeEvent::InputTranscriptDelta(delta) => delta.item_id.clone().map(|id| (id, false)),
        RealtimeEvent::InputTranscriptDone(done) => done.item_id.clone().map(|id| (id, false)),
        _ => None,
    }
}

#[cfg(test)]
#[path = "voice_turn_tests.rs"]
mod tests;
