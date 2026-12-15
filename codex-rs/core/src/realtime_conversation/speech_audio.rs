//! Speech kept for sending again after a lost connection: 16-bit mono PCM at the input rate,
//! placed on the connection's audio timeline, which the server's speech timestamps count.

use codex_protocol::protocol::RealtimeAudioFrame;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ops::Range;

pub(super) const INPUT_SAMPLE_RATE: u64 = 24_000;
/// A turn keeps at most its latest 30 s.
pub(super) const MAX_SAMPLES: u64 = 30 * INPUT_SAMPLE_RATE;
/// Speech is sent again in 100 ms frames.
const RESEND_FRAME_SAMPLES: usize = INPUT_SAMPLE_RATE as usize / 10;

#[derive(Default)]
pub(super) struct SpeechAudio {
    runs: VecDeque<Run>,
    samples: u64,
}

/// Contiguous samples starting at a position of the connection's timeline.
struct Run {
    start: u64,
    pcm: Vec<u8>,
}

impl Run {
    fn end(&self) -> u64 {
        self.start + (self.pcm.len() / 2) as u64
    }
}

impl SpeechAudio {
    pub(super) fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub(super) fn samples(&self) -> u64 {
        self.samples
    }

    /// Appends samples starting at `start`, keeping only the latest 30 s.
    pub(super) fn push(&mut self, start: u64, mut pcm: Vec<u8>) {
        pcm.truncate(pcm.len() / 2 * 2);
        if pcm.is_empty() {
            return;
        }
        self.samples += (pcm.len() / 2) as u64;
        self.runs.push_back(Run { start, pcm });
        self.keep_latest(MAX_SAMPLES);
    }

    /// Keeps the latest samples within a budget shared with other replayed turns.
    pub(super) fn keep_latest(&mut self, max_samples: u64) {
        while self.samples > max_samples
            && let Some(front) = self.runs.front_mut()
        {
            let excess = self.samples - max_samples;
            let front_samples = (front.pcm.len() / 2) as u64;
            if front_samples <= excess {
                self.runs.pop_front();
                self.samples -= front_samples;
            } else {
                front.pcm.drain(..(excess * 2) as usize);
                front.start += excess;
                self.samples -= excess;
            }
        }
    }

    /// Appends another's audio, keeping only the latest 30 s of both.
    pub(super) fn append(&mut self, other: SpeechAudio) {
        for run in other.runs {
            self.push(run.start, run.pcm);
        }
    }

    /// Removes the samples within `range` of the timeline.
    pub(super) fn remove(&mut self, range: Range<u64>) {
        let mut kept = VecDeque::new();
        for run in self.runs.drain(..) {
            let end = run.end();
            if range.end <= run.start || end <= range.start {
                kept.push_back(run);
                continue;
            }
            if run.start < range.start {
                let len = (range.start - run.start) as usize * 2;
                kept.push_back(Run {
                    start: run.start,
                    pcm: run.pcm[..len].to_vec(),
                });
            }
            if range.end < end {
                let from = (range.end - run.start) as usize * 2;
                kept.push_back(Run {
                    start: range.end,
                    pcm: run.pcm[from..].to_vec(),
                });
            }
        }
        self.runs = kept;
        self.recount();
    }

    /// Splits off the samples from `at` of the timeline on.
    pub(super) fn split_off(&mut self, at: u64) -> SpeechAudio {
        let mut after = SpeechAudio::default();
        for mut run in std::mem::take(&mut self.runs) {
            if run.end() <= at {
                self.runs.push_back(run);
            } else if run.start >= at {
                after.runs.push_back(run);
            } else {
                let tail = run.pcm.split_off((at - run.start) as usize * 2);
                after.runs.push_back(Run {
                    start: at,
                    pcm: tail,
                });
                self.runs.push_back(run);
            }
        }
        self.recount();
        after.recount();
        after
    }

    fn recount(&mut self) {
        self.samples = self.runs.iter().map(|run| (run.pcm.len() / 2) as u64).sum();
    }

    /// Places the audio at `start` of a new connection's timeline and returns the frames that
    /// send it there.
    pub(super) fn resend(&mut self, start: u64) -> Vec<RealtimeAudioFrame> {
        let pcm = self
            .runs
            .drain(..)
            .flat_map(|run| run.pcm)
            .collect::<Vec<_>>();
        let frames = pcm
            .chunks(RESEND_FRAME_SAMPLES * 2)
            .map(|chunk| RealtimeAudioFrame {
                position: None,
                data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, chunk),
                sample_rate: INPUT_SAMPLE_RATE as u32,
                num_channels: 1,
                samples_per_channel: Some((chunk.len() / 2) as u32),
                item_id: None,
            })
            .collect();
        if !pcm.is_empty() {
            self.runs.push_back(Run { start, pcm });
        }
        frames
    }
}

/// The speech a lost connection leaves to send again: the owed input's speech missing from the
/// history, each released turn or always-listening commit apart, and always listening's audio
/// since its last commit, placed on the connection's audio timeline.
#[derive(Default)]
pub(super) struct KeptSpeech {
    turns: Vec<KeptTurn>,
    listening: SpeechAudio,
    /// Samples sent on the connection so far, which the server's speech timestamps count.
    timeline: u64,
    /// Where each of the connection's speech items lies on its timeline.
    spans: HashMap<String, Span>,
}

/// A released turn's or an always-listening commit's speech, until the history records it or
/// its input is answered.
struct KeptTurn {
    audio: SpeechAudio,
    /// Its speech items not yet recorded.
    items: Vec<String>,
}

#[derive(Default)]
struct Span {
    start: Option<u64>,
    end: Option<u64>,
}

impl KeptSpeech {
    pub(super) fn is_settled(&self) -> bool {
        self.turns.is_empty() && self.spans.is_empty()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.listening.is_empty()
    }

    /// A new connection's timeline starts. Returns the kept turns' speech and the audio in
    /// progress, to send again on it.
    pub(super) fn restart(&mut self) -> (Vec<SpeechAudio>, SpeechAudio) {
        self.timeline = 0;
        self.spans.clear();
        let turns = std::mem::take(&mut self.turns)
            .into_iter()
            .map(|turn| turn.audio)
            .collect();
        (turns, std::mem::take(&mut self.listening))
    }

    /// Samples queued for the connection; returns where they start on its timeline.
    pub(super) fn advance(&mut self, samples: u64) -> u64 {
        let start = self.timeline;
        self.timeline += samples;
        start
    }

    pub(super) fn listen(&mut self, start: u64, pcm: Vec<u8>) {
        self.listening.push(start, pcm);
    }

    pub(super) fn speech_started(&mut self, item_id: &str, audio_start_ms: Option<u64>) {
        self.spans.entry(item_id.to_string()).or_default().start = audio_start_ms.map(sample);
    }

    pub(super) fn speech_stopped(&mut self, item_id: &str, audio_end_ms: Option<u64>) {
        self.spans.entry(item_id.to_string()).or_default().end = audio_end_ms.map(sample);
    }

    pub(super) fn keep(&mut self, audio: SpeechAudio, items: Vec<String>) {
        self.turns.push(KeptTurn { audio, items });
    }

    /// Always listening's commit: its speech is kept apart from the audio after it.
    pub(super) fn commit(&mut self, item_id: &str) {
        let after = match self.spans.get(item_id).and_then(|span| span.end) {
            Some(end) => self.listening.split_off(end),
            None => SpeechAudio::default(),
        };
        let audio = std::mem::replace(&mut self.listening, after);
        self.keep(audio, vec![item_id.to_string()]);
    }

    /// The history recorded a speech item's transcript: that speech is no longer sent again.
    pub(super) fn recorded(&mut self, item_id: &str) {
        let range = self.spans.remove(item_id).and_then(|span| match span {
            Span {
                start: Some(start),
                end: Some(end),
            } => Some(start..end),
            Span { .. } => None,
        });
        let Some(index) = self
            .turns
            .iter()
            .position(|turn| turn.items.iter().any(|item| item == item_id))
        else {
            return;
        };
        let turn = &mut self.turns[index];
        turn.items.retain(|item| item != item_id);
        if turn.items.is_empty() {
            self.turns.remove(index);
        } else if let Some(range) = range {
            turn.audio.remove(range);
        }
    }

    /// The owed input is answered or dropped: its speech is not sent again.
    pub(super) fn forget(&mut self) {
        self.turns.clear();
    }

    pub(super) fn stop_listening(&mut self, unsent_samples: u64) {
        self.listening = SpeechAudio::default();
        // Frames held during replay have not reached the provider's audio timeline.
        self.timeline -= unsent_samples;
    }
}

fn sample(ms: u64) -> u64 {
    ms * INPUT_SAMPLE_RATE / 1000
}

#[cfg(test)]
#[path = "speech_audio_tests.rs"]
mod tests;
