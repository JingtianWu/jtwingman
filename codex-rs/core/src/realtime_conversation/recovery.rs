//! The recovery ledger of one voice session: what a lost connection must not lose. An input
//! changes it when it is accepted, events of the current connection confirm it, and the next
//! connection starts from what is left. A stop clears it; voice off, a switch or a permanent
//! failure ends it.

use super::speech_audio::KeptSpeech;
use super::speech_audio::SpeechAudio;
use super::tool_results::ToolResult;
use super::tool_results::ToolResults;
use super::voice_steps::Settles;
use super::voice_turn::VOICE_TURN_FLUSH_SAMPLES;
use super::voice_turn::VoiceTurnEnding;
use super::voice_turn::VoiceTurns;
use crate::realtime_playback::frame_samples;
use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeResponseCreated;
use codex_protocol::protocol::RealtimeResponseDone;
use codex_protocol::protocol::RealtimeResponseStatus;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_protocol::realtime_playback::RealtimePlaybackReport;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

/// How many times news the provider refused is given again, and refused, before it is left to
/// the inbox: its refusal may lie in the news itself, so giving it on every reply would not help.
pub(super) const NEWS_RESENDS: u32 = 2;

/// The ledger, shared by the session's manager and its current connection's task.
#[derive(Clone)]
pub(super) struct SharedRecovery(Arc<Mutex<Recovery>>);

impl SharedRecovery {
    pub(super) fn new() -> Self {
        Self(Arc::new(Mutex::new(Recovery {
            connection: 0,
            generation: 0,
            owed: None,
            voice: VoiceTurns::new(RealtimeInputMode::PushToTalk),
            speech: KeptSpeech::default(),
            input_mode: RealtimeInputMode::PushToTalk,
            restoring: false,
            unheard_items: Vec::new(),
            unheard_segments: HashSet::new(),
            tools: ToolResults::default(),
            active: false,
            holding: false,
            held_frames: Vec::new(),
            steps: None,
            call_admissions: HashMap::new(),
            held_report: false,
            news_for_idle: false,
            carried_news: false,
            refused_news: Vec::new(),
            news_refusals: Vec::new(),
            submitted_news: Vec::new(),
            refused: codex_voice::RefusedItems::default(),
            expires_at: None,
            unsent_notes: Vec::new(),
            screens: None,
            turn_screens: None,
            reasoning: None,
            sketch_board: codex_sketch::Board::default(),
        })))
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Recovery> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Recovery {
    /// Fast thinking's steps, when voice thinks in JT's modes; the full tool set has none.
    pub(super) steps: Option<super::voice_steps::VoiceSteps>,
    /// Decisions made when calls arrived, retained until the fanout dispatches them.
    pub(super) call_admissions: HashMap<String, super::voice_steps::Admission>,
    /// Background work's news that the user cut off before hearing it: the reply to their next
    /// input gives it.
    held_report: bool,
    /// News the user's input came over while slow thinking answered a request voice handed it:
    /// a report tells it once voice is idle, and the user's inputs meanwhile don't.
    news_for_idle: bool,
    /// News from before voice started, which the user has not heard: the next reply gives it,
    /// whether to their input or to newer news, and newer news is still told when it comes.
    carried_news: bool,
    /// News the voice provider refused, with the call that started its work: the reply to the
    /// user's next input gives it again.
    pub(super) refused_news: Vec<(crate::executor_notices::WorkCall, String)>,
    /// How many times each piece of refused news was given again and refused again.
    pub(super) news_refusals: Vec<((crate::executor_notices::WorkCall, String), u32)>,
    /// News queued for this connection but not yet heard; a reconnect sends it again.
    pub(super) submitted_news: Vec<(crate::executor_notices::WorkCall, String)>,
    /// The conversation's items a voice provider refused for good: no connection sends them.
    pub(super) refused: codex_voice::RefusedItems,
    /// When the provider ends the current transport, where it says.
    pub(super) expires_at: Option<std::time::SystemTime>,
    /// Outcomes of tool calls that reached no connection, for the next one as notes.
    pub(super) unsent_notes: Vec<codex_history::entry::ConversationEntry>,
    /// The screens the reply to the user's latest turn carried, until slow thinking takes the
    /// turn over.
    pub(super) screens: Option<codex_history::entry::ConversationEntry>,
    /// The screens of the turn voice handed to slow thinking, by that turn's id, until it ends.
    pub(super) turn_screens: Option<(String, codex_history::entry::ConversationEntry)>,
    /// The latest change to whether slow thinking works on a request voice handed it, whose
    /// answer voice is still to speak: background news waits for it. Kept whatever the
    /// connection.
    pub(super) reasoning: Option<super::ReasoningAnswer>,
    /// The shapes of the explanation last drawn, which a follow-up can add to.
    pub(super) sketch_board: codex_sketch::Board,
    /// The current connection; events of an older one no longer apply.
    connection: u64,
    /// Counts inputs asking for a reply; each names the replies requested for it.
    generation: u64,
    /// The input JT still owes a reply.
    owed: Option<Owed>,
    voice: VoiceTurns,
    /// Speech to send again after a loss.
    speech: KeptSpeech,
    /// The mode the user chose.
    input_mode: RealtimeInputMode,
    /// The connection judges resent always-listening speech as a push-to-talk turn, so the
    /// server does not answer it by itself; the chosen mode returns once it resolves.
    restoring: bool,
    /// Items of the owed input's replies nobody heard, on the connection that ended last.
    unheard_items: Vec<String>,
    /// The stored lines of those replies, which the replay leaves out.
    unheard_segments: HashSet<String>,
    pub(super) tools: ToolResults,
    /// Voice is on, connected or reconnecting.
    active: bool,
    /// New input waits until the speech sent again is judged and always listening is back.
    holding: bool,
    /// Frames that waited, sent once always listening is back.
    held_frames: Vec<RealtimeAudioFrame>,
}

/// Input that asked for a reply and has none yet. Newer input joins it, and only a reply
/// requested since then answers it.
struct Owed {
    generation: u64,
    /// Released speech whose reply a press cut off before any of it was heard: the next release
    /// answers it.
    waiting: bool,
    /// It holds speech, which a press keeps for the next release; a typed reply it cuts off
    /// is dropped.
    speech: bool,
    /// Responses created for it, with the news each received. This survives a reconnect moving
    /// submitted news back to the retry queue before a playback acknowledgement arrives.
    /// Some of one heard, or one completed without audio or tool call, answers the input.
    replies: HashMap<String, Vec<crate::executor_notices::WorkCall>>,
    /// Background work's news for the user, which a report answers.
    report: bool,
    /// Background work's news the user has not heard yet arrived during this input: its reply
    /// answers the user first, then gives the news.
    merges_report: bool,
    /// Fast thinking handed it to slow thinking.
    handed_over: Option<String>,
    /// Outcomes of the tools its replies ran, as notes: a connection that asks for its reply
    /// again gets them first, so voice reports them and runs nothing twice.
    outcomes: Vec<codex_history::entry::ConversationEntry>,
    /// Its report asked voice to reply with nothing if it had already told the user all of the
    /// news: an empty reply means the user heard it.
    asked_if_told: bool,
}

enum NewInput {
    Text,
    /// Background work finished, failed or waits for the user.
    Report,
    Speech,
    /// Speech released while a newer press is pending: the next release answers it.
    WaitingSpeech,
}

/// What the connection sends for an accepted key action.
#[derive(Clone, Copy, Debug)]
pub(super) enum VoiceTurnWire {
    Begin,
    /// The flush and clear that end a released or discarded turn.
    End,
    Stop,
    /// Asks again for the reply the input is owed.
    Reask(u64),
    /// Returns the connection to the chosen mode.
    InputMode(RealtimeInputMode),
}

/// What a new connection sends once the history is replayed: the speech still missing from
/// it, as turns, then a request for the reply still owed.
pub(super) struct Resend {
    pub(super) connection: u64,
    pub(super) turns: Vec<Vec<RealtimeAudioFrame>>,
    /// Tool results that arrived while no connection ran; their continuation answers.
    pub(super) results: Option<ToolResult>,
    /// Outcomes of tool calls earlier connections made, as notes sent before anything else:
    /// those that reached no connection, and those of the input whose reply is asked again.
    pub(super) notes: Vec<codex_history::entry::ConversationEntry>,
    /// The input whose reply is asked again.
    pub(super) reask: Option<u64>,
    /// The chosen mode, when the connection starts in another and has no turn to wait for.
    pub(super) input_mode: Option<RealtimeInputMode>,
}

/// The key action needs a connection, and none is running.
pub(super) struct NotRunning;

/// What the connection does once the server finished a turn.
pub(super) struct VoiceTurnResolution {
    pub(super) reply_requested: bool,
    /// The input the requested reply is for.
    pub(super) generation: u64,
    pub(super) discarded: bool,
    /// Speech of a discarded turn, removed from the model.
    pub(super) discarded_items: Vec<String>,
    /// A newer press is still pending.
    pub(super) superseded: bool,
    /// Frames that waited for the mode change due now, sent right after it.
    pub(super) released: Vec<RealtimeAudioFrame>,
    /// Sent again after a lost connection: its end stays inside Core.
    pub(super) resent: bool,
    /// A mode change due now.
    pub(super) input_mode: Option<RealtimeInputMode>,
}

impl Recovery {
    pub(super) fn voice_step_finished(
        &mut self,
        call_id: &str,
        end: crate::session::thinking_steps::ToolEnd,
    ) {
        match self
            .steps
            .as_mut()
            .and_then(|steps| steps.finished(call_id, end))
        {
            Some(Settles::Waited(generation)) if self.asks_for(generation) => {
                self.settle_quietly(generation);
            }
            Some(Settles::HandedOver(generation)) if self.asks_for(generation) => {
                if let Some(owed) = self.owed.as_mut() {
                    owed.handed_over = Some(call_id.to_string());
                }
            }
            _ => {}
        }
    }

    /// Slow thinking ended its turn without speaking: the input fast thinking handed it is
    /// answered, so no connection asks for it again.
    pub(super) fn thinking_ended_quietly(&mut self, answered: &[String]) {
        if let Some(generation) = self
            .owed
            .as_ref()
            .filter(|owed| {
                owed.handed_over
                    .as_ref()
                    .is_some_and(|call| answered.contains(call))
            })
            .map(|owed| owed.generation)
            && self.asks_for(generation)
        {
            self.settle_quietly(generation);
        }
    }

    /// Ending quietly settles the user's input, but delivers none of the news merged into it.
    fn settle_quietly(&mut self, generation: u64) {
        let news = self.merges_report(generation) || self.reports(generation);
        self.settle();
        self.held_report |= news && !self.news_for_idle;
    }

    /// Rotation must not discard speech waiting for its transcript, release or reply.
    pub(super) fn rotation_mode(&self) -> Option<RealtimeInputMode> {
        (self.active
            && !self.restoring
            && !self.holding
            && self.owed.is_none()
            && self.voice.is_idle()
            && self.speech.is_settled()
            && !self.tools.running())
        .then_some(self.input_mode)
    }

    pub(super) fn rotated(&mut self) {
        self.refused_news.append(&mut self.submitted_news);
        self.ask_afresh();
        // The replacement has its own audio timeline; only uncommitted silence remains.
        self.speech = KeptSpeech::default();
        self.expires_at = None;
        self.fresh_reply();
    }

    /// No call of an earlier connection's reply belongs to a new connection, so fast thinking
    /// starts its reply afresh there; the turn and its limits go on.
    fn fresh_reply(&mut self) {
        if let Some(steps) = self.steps.as_mut() {
            steps.begin_connection();
        }
    }

    /// A new connection asks for the owed reply afresh: what the old one's request told voice no
    /// longer holds, so an empty reply there means nothing was told.
    fn ask_afresh(&mut self) {
        if let Some(owed) = self.owed.as_mut() {
            owed.asked_if_told = false;
        }
    }

    /// The mode a new connection starts in: push to talk while always-listening speech is to be
    /// sent again.
    pub(super) fn connection_input_mode(&self, input_mode: RealtimeInputMode) -> RealtimeInputMode {
        let resends_listening = !self.speech.is_empty() || self.voice.has_released_audio();
        match input_mode {
            RealtimeInputMode::AlwaysListening if resends_listening => {
                RealtimeInputMode::PushToTalk
            }
            RealtimeInputMode::AlwaysListening | RealtimeInputMode::PushToTalk => input_mode,
        }
    }

    /// A new connection takes over, in `connected` mode for the chosen `input_mode`. Speech a
    /// turn released, an unanswered input kept or always listening heard since its last commit
    /// is sent again, each turn apart; a turn still held or taken back is not. A reply asked for
    /// is asked again once, after them, while words waiting for a release keep waiting.
    pub(super) fn begin_connection(
        &mut self,
        input_mode: RealtimeInputMode,
        connected: RealtimeInputMode,
    ) -> Resend {
        self.refused_news.append(&mut self.submitted_news);
        self.connection += 1;
        self.expires_at = None;
        self.fresh_reply();
        self.ask_afresh();
        if input_mode != self.input_mode {
            self.mode_chosen(input_mode);
        }
        let (kept, listening) = self.speech.restart();
        self.input_mode = input_mode;
        let mut released = Vec::new();
        for (ending, audio) in self.voice.restart(connected) {
            match ending {
                // A silent release still answers the words waiting for it.
                Some(VoiceTurnEnding::Release)
                    if audio.is_empty() && self.owed.as_ref().is_some_and(|owed| owed.waiting) =>
                {
                    self.owe(NewInput::Speech);
                }
                Some(ending @ (VoiceTurnEnding::Release | VoiceTurnEnding::Resent)) => {
                    released.push((ending, audio));
                }
                Some(VoiceTurnEnding::Discard | VoiceTurnEnding::Stop) | None => {}
            }
        }
        let results = self.tools.take_held();
        // A tool call still running or a result held continues the reply instead.
        // A request handed to slow thinking is its to answer: its spoken answer or quiet end
        // settles it, so a reconnect does not ask fast thinking for a second answer.
        let handed_over = self
            .owed
            .as_ref()
            .is_some_and(|owed| owed.handed_over.is_some());
        let reask =
            (self.wants_reply() && !handed_over && results.is_none() && !self.tools.running())
                .then_some(self.generation);
        // A held result sends its own note. Other undelivered outcomes remain in the ledger
        // until the new transport accepts them, even if this reconnect also fails.
        let mut notes = self
            .unsent_notes
            .iter()
            .filter(|note| {
                !results
                    .as_ref()
                    .is_some_and(|result| result.notes.iter().any(|(_, held)| held.id == note.id))
            })
            .cloned()
            .collect::<Vec<_>>();
        if let Some(owed) = self.owed.as_ref().filter(|owed| !owed.waiting) {
            notes.extend(owed.outcomes.iter().cloned());
        }
        // A released turn resent while a reply is asked resolves without its own request: the
        // request that follows answers it too. Speech in progress may be answered, as a release
        // would be.
        let release = if reask.is_some() {
            VoiceTurnEnding::Resent
        } else {
            VoiceTurnEnding::Release
        };
        let released = released.into_iter().map(|(ending, audio)| match ending {
            VoiceTurnEnding::Release => (release, audio),
            _ => (ending, audio),
        });
        let mut resent = Vec::new();
        if input_mode == RealtimeInputMode::AlwaysListening && !handed_over {
            // Always listening sends again the latest 30 s of what it kept, in order, as one turn.
            let mut audio = SpeechAudio::default();
            let released = released.map(|(_, audio)| audio);
            for kept in kept
                .into_iter()
                .chain(released)
                .chain(std::iter::once(listening))
            {
                audio.append(kept);
            }
            resent.push((release, audio));
        } else {
            // Speech already handed over only restores context. Keep it apart from newer
            // uncommitted speech, whose release still asks for a reply.
            resent.extend(
                kept.into_iter()
                    .map(|audio| (VoiceTurnEnding::Resent, audio)),
            );
            resent.extend(released);
            resent.push((release, listening));
        }
        if input_mode == RealtimeInputMode::AlwaysListening {
            // Separate turns still share always listening's latest-30-second budget.
            let mut remaining = super::speech_audio::MAX_SAMPLES;
            for (_, audio) in resent.iter_mut().rev() {
                audio.keep_latest(remaining);
                remaining -= audio.samples();
            }
        }
        let mut turns = Vec::new();
        for (ending, mut audio) in resent {
            if audio.is_empty() {
                continue;
            }
            let start = self
                .speech
                .advance(audio.samples() + VOICE_TURN_FLUSH_SAMPLES);
            turns.push(audio.resend(start));
            self.voice.push_resent(ending, audio);
        }
        self.restoring = connected != input_mode;
        let input_mode = if self.restoring {
            self.voice.set_input_mode(input_mode)
        } else {
            None
        };
        self.restoring &= input_mode.is_none();
        self.holding = self.restoring;
        self.held_frames.clear();
        self.active = true;
        Resend {
            connection: self.connection,
            turns,
            results,
            notes,
            reask,
            input_mode,
        }
    }

    /// Tool results reached voice: the input owed a reply keeps their outcomes.
    pub(super) fn results_delivered(
        &mut self,
        notes: impl IntoIterator<Item = codex_history::entry::ConversationEntry>,
    ) {
        for note in notes {
            self.unsent_notes.retain(|pending| pending.id != note.id);
            if let Some(owed) = self.owed.as_mut()
                && !owed.outcomes.iter().any(|outcome| outcome.id == note.id)
            {
                owed.outcomes.push(note);
            }
        }
    }

    /// The inbox items of the news voice holds but the user has not heard, kept for a reconnect
    /// to tell: a transport that closed or a conversation shutting down leaves them unheard.
    pub(super) fn unheard_news(&self) -> Vec<String> {
        self.refused_news
            .iter()
            .chain(&self.submitted_news)
            .filter_map(|(call, _)| call.item.clone())
            .collect()
    }

    /// Voice off, a switch or a permanent failure: input and undelivered outcome notes are
    /// dropped. Inbox-backed news returns
    /// to the inbox, so the next start loads only what is still unread and unresolved.
    pub(super) fn end_session(&mut self) -> Vec<String> {
        let mut unheard = Vec::new();
        for news in [&mut self.refused_news, &mut self.submitted_news] {
            news.retain(|(call, _)| match &call.item {
                Some(item) => {
                    unheard.push(item.clone());
                    false
                }
                None => true,
            });
        }
        self.carried_news = false;
        self.news_for_idle = false;
        // Outcomes no connection delivered belong to the session that ends with them.
        self.unsent_notes.clear();
        self.steps = None;
        self.expires_at = None;
        self.connection += 1;
        self.active = false;
        self.holding = false;
        self.held_frames.clear();
        self.tools.end_epoch();
        self.settle();
        self.speech.stop_listening(/*unsent_samples*/ 0);
        self.voice.restart(RealtimeInputMode::PushToTalk);
        unheard
    }

    /// News the user has not heard from before voice started: the reply to their next input
    /// gives it, as it gives news the provider refused. News already held is not held twice.
    pub(super) fn hold_news(&mut self, news: Vec<(crate::executor_notices::WorkCall, String)>) {
        for (call, text) in news {
            let held = self
                .refused_news
                .iter()
                .chain(&self.submitted_news)
                .any(|(held, _)| held.item.is_some() && held.item == call.item);
            if !held {
                self.refused_news.push((call, text));
                self.carried_news = true;
            }
        }
    }

    /// The owed input is answered or dropped, and its speech and unheard replies with it.
    fn settle(&mut self) {
        self.owed = None;
        // News waiting for idle is a report's to tell, not the user's next reply's.
        self.held_report = !self.news_for_idle
            && (!self.refused_news.is_empty() || !self.submitted_news.is_empty());
        self.speech.forget();
        self.unheard_items.clear();
        self.unheard_segments.clear();
    }

    /// A reply's audio item began. One of a reply to the owed input is unheard until its first
    /// frame plays.
    pub(super) fn reply_output(&mut self, connection: u64, position: &RealtimeAudioPosition) {
        if connection == self.connection
            && self
                .owed
                .as_ref()
                .is_some_and(|owed| owed.replies.contains_key(&position.response_id))
            && !self.unheard_items.contains(&position.item_id)
        {
            self.unheard_items.push(position.item_id.clone());
        }
    }

    /// Items of replies nobody heard, from the connection that ended last.
    pub(super) fn take_unheard_items(&mut self) -> Vec<String> {
        std::mem::take(&mut self.unheard_items)
    }

    /// Adds the stored lines of replies nobody heard; returns all the replay leaves out.
    pub(super) fn unheard_segments(&mut self, segments: Vec<String>) -> HashSet<String> {
        if self.owed.is_some() {
            self.unheard_segments.extend(segments);
        }
        self.unheard_segments.clone()
    }

    /// Whether new input waits in the ledger instead of going to the connection.
    pub(super) fn holding_input(&self) -> bool {
        self.holding
    }

    /// A frame with no connection to take it now: always listening keeps it as audio in
    /// progress, sent once the connection is back to its mode.
    pub(super) fn hold_frame(
        &mut self,
        frame: RealtimeAudioFrame,
        pcm: Vec<u8>,
    ) -> Result<(), NotRunning> {
        if !self.active {
            return Err(NotRunning);
        }
        if self.input_mode == RealtimeInputMode::AlwaysListening {
            let start = self.speech.advance((pcm.len() / 2) as u64);
            self.speech.listen(start, pcm);
            if self.holding {
                self.held_frames.push(frame);
            }
        }
        Ok(())
    }

    /// A microphone frame queued for the connection.
    pub(super) fn accept_frame(&mut self, pcm: Vec<u8>) {
        let start = self.speech.advance((pcm.len() / 2) as u64);
        if let Some(audio) = self.voice.open_turn_audio() {
            audio.push(start, pcm);
        } else if self.input_mode == RealtimeInputMode::AlwaysListening {
            self.speech.listen(start, pcm);
        }
    }

    /// The history recorded a speech item's transcript: that speech is no longer sent again.
    pub(super) fn speech_recorded(&mut self, connection: u64, item_id: &str) {
        if connection == self.connection {
            self.speech.recorded(item_id);
        }
    }

    /// New input asks for a reply: replies requested before it never answer it.
    fn owe(&mut self, input: NewInput) {
        let report = matches!(input, NewInput::Report);
        // News carried from before voice started goes with this reply, whatever it answers.
        let carried = std::mem::take(&mut self.carried_news);
        // News the user has not heard joins the reply to their newer input, and is never
        // dropped for it. While slow thinking answers a request voice handed it, the news waits
        // for voice to be idle instead, and a report tells it then.
        let merges_report = if report {
            // A report tells all the news that waited.
            self.news_for_idle = false;
            false
        } else {
            let held = std::mem::take(&mut self.held_report);
            let waited = std::mem::take(&mut self.news_for_idle);
            let news = held
                || carried
                || waited
                || self
                    .owed
                    .as_ref()
                    .is_some_and(|owed| owed.report || owed.merges_report);
            if news && super::ReasoningAnswer::pending(self.reasoning) {
                self.news_for_idle = true;
                false
            } else {
                news
            }
        };
        let (speech, waiting) = match input {
            NewInput::Text | NewInput::Report => (false, false),
            NewInput::Speech => (true, false),
            NewInput::WaitingSpeech => (true, true),
        };
        self.generation += 1;
        self.owed = Some(Owed {
            generation: self.generation,
            waiting,
            speech: speech || self.owed.as_ref().is_some_and(|owed| owed.speech),
            replies: HashMap::new(),
            report,
            merges_report,
            handed_over: None,
            outcomes: Vec::new(),
            asked_if_told: false,
        });
    }

    /// The input a reply is owed to now, if any.
    pub(super) fn owed_generation(&self) -> Option<u64> {
        self.owed
            .as_ref()
            .filter(|owed| !owed.waiting)
            .map(|owed| owed.generation)
    }

    /// Typed text asking for a reply; returns the input its request is for.
    pub(super) fn accept_text(&mut self) -> u64 {
        self.owe(NewInput::Text);
        self.generation
    }

    /// Background work's news asking for a report; returns the input its request is for, or 0,
    /// which no input has, when it asks for none.
    pub(super) fn accept_report(&mut self) -> u64 {
        // More news does not undo an interruption: it joins the next real user input too, and
        // asks for no reply to the input owed now, which may be slow thinking's to answer.
        if self.held_report {
            return 0;
        }
        self.owe(NewInput::Report);
        self.generation
    }

    /// Voice is idle: news that waited for it is reported, unless a stop or a refusal left it for
    /// the user's next turn or a reply told it meanwhile. Returns the report's input.
    pub(super) fn report_news_for_idle(&mut self) -> Option<u64> {
        if !std::mem::take(&mut self.news_for_idle)
            || self.held_report
            || (self.submitted_news.is_empty() && self.refused_news.is_empty())
        {
            return None;
        }
        self.owe(NewInput::Report);
        Some(self.generation)
    }

    /// News given again was refused again. After `NEWS_RESENDS` such refusals it is no longer
    /// given: true when it is dropped, for the inbox to keep unheard.
    pub(super) fn news_refused_again(
        &mut self,
        call: &crate::executor_notices::WorkCall,
        text: &str,
    ) -> bool {
        let news = (call.clone(), text.to_string());
        let refusals = match self
            .news_refusals
            .iter_mut()
            .find(|(kept, _)| *kept == news)
        {
            Some((_, refusals)) => {
                *refusals += 1;
                *refusals
            }
            None => {
                self.news_refusals.push((news.clone(), 1));
                1
            }
        };
        if refusals < NEWS_RESENDS {
            return false;
        }
        self.news_refusals.retain(|(kept, _)| *kept != news);
        self.refused_news
            .retain(|(kept_call, kept_text)| !(kept_call == call && kept_text == text));
        true
    }

    /// The news kept as inbox items `items` is never told: what it asked no longer waits. A report
    /// with nothing else to tell is owed no more.
    pub(super) fn drop_news(&mut self, items: &[String]) {
        let dropped = |call: &crate::executor_notices::WorkCall| {
            call.item.as_ref().is_some_and(|item| items.contains(item))
        };
        self.submitted_news.retain(|(call, _)| !dropped(call));
        self.refused_news.retain(|(call, _)| !dropped(call));
        self.news_refusals.retain(|((call, _), _)| !dropped(call));
        if !(self.submitted_news.is_empty() && self.refused_news.is_empty()) {
            return;
        }
        self.held_report = false;
        self.news_for_idle = false;
        self.carried_news = false;
        match &mut self.owed {
            Some(owed) if owed.report => self.settle(),
            Some(owed) => owed.merges_report = false,
            None => {}
        }
    }

    /// The user clicked an answer or a control, which stops what voice says and asks for no
    /// reply. The input whose reply was cut off counts as answered, unless voice had not begun to
    /// answer it (`unanswered`) or slow thinking has it. News the user has not heard is told once
    /// voice is idle, and so is what comes next: a click, unlike a stop, holds no news back.
    pub(super) fn user_clicked(&mut self, unanswered: bool) {
        let held = self.held_report;
        let kept = self.owed.as_ref().is_some_and(|owed| {
            !owed.report && (unanswered || owed.waiting || owed.handed_over.is_some())
        });
        if !kept {
            self.settle();
        } else if self.owed.as_ref().is_some_and(|owed| owed.merges_report) {
            return;
        }
        self.held_report = false;
        if self.submitted_news.is_empty() && self.refused_news.is_empty() {
            return;
        }
        if held {
            // News an earlier stop held goes with the next reply, and does not start one.
            self.carried_news = true;
        } else if !self.carried_news {
            self.news_for_idle = true;
        }
    }

    /// The provider refused news asking for report `generation`: it is kept and joins the reply
    /// to the user's next input.
    pub(super) fn keep_refused_news(
        &mut self,
        call: crate::executor_notices::WorkCall,
        text: String,
        generation: Option<u64>,
    ) {
        if let Some(index) = self
            .submitted_news
            .iter()
            .position(|news| news.0 == call && news.1 == text)
        {
            self.submitted_news.remove(index);
        }
        self.refused_news.push((call, text));
        if generation.is_some_and(|generation| self.reports(generation)) {
            self.settle();
        }
        self.held_report = true;
    }

    /// Whether the reply to input `generation` also gives news the user has not heard.
    pub(super) fn merges_report(&self, generation: u64) -> bool {
        self.owed
            .as_ref()
            .is_some_and(|owed| owed.generation == generation && owed.merges_report)
    }

    /// Whether input `generation` is background work's news, which a report answers.
    pub(super) fn reports(&self, generation: u64) -> bool {
        self.owed
            .as_ref()
            .is_some_and(|owed| owed.generation == generation && owed.report)
    }

    fn wants_reply(&self) -> bool {
        self.owed.as_ref().is_some_and(|owed| !owed.waiting)
    }

    /// Whether the reply requested for input `generation` is still owed. One whose input was
    /// answered, taken back by a press, stopped or joined by newer input is not sent.
    pub(super) fn asks_for(&self, generation: u64) -> bool {
        self.owed
            .as_ref()
            .is_some_and(|owed| owed.generation == generation && !owed.waiting)
    }

    /// Whether a tool call's continuation may still be asked for: its epoch goes on, and no press
    /// cut the reply it continues.
    pub(super) fn continues(&self, epoch: u64) -> bool {
        epoch == self.tools.epoch() && !self.owed.as_ref().is_some_and(|owed| owed.waiting)
    }

    /// The id a reply request carries: the input it is for, or the one asking now.
    pub(super) fn request_id(&self, input: Option<u64>) -> String {
        let generation = input
            .or_else(|| {
                self.owed
                    .as_ref()
                    .filter(|owed| !owed.waiting)
                    .map(|owed| owed.generation)
            })
            .unwrap_or(0);
        reply_request_id(generation)
    }

    pub(super) fn response_created(&mut self, connection: u64, created: &RealtimeResponseCreated) {
        let Some(owed) = self.owed.as_mut().filter(|_| connection == self.connection) else {
            return;
        };
        // One the server made itself answers the speech it just committed.
        let for_owed = match &created.request_id {
            Some(request_id) => {
                request_id
                    .split_once(ANSWER_REQUEST_MARKER)
                    .map_or(request_id.as_str(), |(request_id, _)| request_id)
                    == reply_request_id(owed.generation)
            }
            None => !owed.waiting,
        };
        if for_owed && let Some(response_id) = &created.response_id {
            // News waiting for idle goes only with a reply that gives news.
            let gives_news = !self.news_for_idle || owed.report || owed.merges_report;
            owed.replies.insert(
                response_id.clone(),
                self.submitted_news
                    .iter()
                    .filter(|_| gives_news)
                    .map(|(call, _)| call.clone())
                    .collect(),
            );
        }
    }

    /// A report of first played frames, even one arriving after its connection ended. Returns
    /// the inbox items of the news the played reply gave: the user heard them.
    pub(super) fn heard(&mut self, report: &RealtimePlaybackReport) -> Vec<String> {
        if let Some(owed) = &self.owed
            && let Some(news) = report.items.iter().find_map(|item| {
                (item.played_frames > 0)
                    .then(|| owed.replies.get(&item.position.response_id))
                    .flatten()
            })
        {
            return self.settle_news(news.clone());
        }
        Vec::new()
    }

    /// A reply that completed without audio or a tool call answers its input; a tool call's
    /// continuation answers it instead. Returns the inbox items of the news such a reply gave:
    /// with no audio played, the user did not hear them. A report that asked voice to stay silent
    /// about news it had already told is settled by [`Self::told_news_done`] instead.
    pub(super) fn response_done(
        &mut self,
        connection: u64,
        done: &RealtimeResponseDone,
        has_audio: bool,
    ) -> Vec<String> {
        match self.silent_reply_news(connection, done, has_audio) {
            Some(news) if !self.owed.as_ref().is_some_and(|owed| owed.asked_if_told) => {
                self.settle_news(news)
            }
            _ => Vec::new(),
        }
    }

    /// A report that asked voice to stay silent about news it had already told completed without
    /// audio or a tool call: voice judged the news told. Returns its inbox items, which the user
    /// heard.
    pub(super) fn told_news_done(
        &mut self,
        connection: u64,
        done: &RealtimeResponseDone,
        has_audio: bool,
    ) -> Vec<String> {
        match self.silent_reply_news(connection, done, has_audio) {
            Some(news) if self.owed.as_ref().is_some_and(|owed| owed.asked_if_told) => {
                self.settle_news(news)
            }
            _ => Vec::new(),
        }
    }

    /// The news a reply to the owed input gave, when it completed without audio or a tool call.
    fn silent_reply_news(
        &self,
        connection: u64,
        done: &RealtimeResponseDone,
        has_audio: bool,
    ) -> Option<Vec<crate::executor_notices::WorkCall>> {
        if connection == self.connection
            && done.status == RealtimeResponseStatus::Completed
            && !done.function_call
            && !has_audio
            && let (Some(owed), Some(response_id)) = (&self.owed, &done.response_id)
        {
            return owed.replies.get(response_id).cloned();
        }
        None
    }

    /// The report for input `generation` asks voice to reply with nothing if it already told the
    /// user all of its news.
    pub(super) fn asked_if_told(&mut self, generation: u64) {
        if let Some(owed) = self
            .owed
            .as_mut()
            .filter(|owed| owed.generation == generation && owed.report)
        {
            owed.asked_if_told = true;
        }
    }

    /// Retires only the news this reply received, wherever reconnect or refusal left it.
    fn settle_news(&mut self, news: Vec<crate::executor_notices::WorkCall>) -> Vec<String> {
        self.submitted_news.retain(|(call, _)| !news.contains(call));
        self.refused_news.retain(|(call, _)| !news.contains(call));
        self.settle();
        news.into_iter().filter_map(|call| call.item).collect()
    }

    /// Applies a key action. A stop and a discard are accepted with no connection running.
    pub(super) fn accept_voice_turn(
        &mut self,
        action: RealtimeVoiceTurnAction,
        connected: bool,
    ) -> Result<Option<VoiceTurnWire>, NotRunning> {
        match action {
            RealtimeVoiceTurnAction::Stop => {
                // Nothing said so far is answered, even after reconnecting, and no tool call
                // made so far restarts a reply. Speech in progress goes on, as on a live
                // connection, where the server still commits and answers it.
                self.tools.end_epoch();
                // News the user has not heard stays for the reply to their next input, news
                // that waited for idle too.
                let waited = std::mem::take(&mut self.news_for_idle);
                let news = waited
                    || self.held_report
                    || self
                        .owed
                        .as_ref()
                        .is_some_and(|owed| owed.report || owed.merges_report);
                self.settle();
                self.held_report |= news;
                if self.voice.push_to_talk() {
                    self.voice.stop();
                }
                Ok(connected.then_some(VoiceTurnWire::Stop))
            }
            RealtimeVoiceTurnAction::Begin
            | RealtimeVoiceTurnAction::End
            | RealtimeVoiceTurnAction::Discard
                if !self.voice.push_to_talk() =>
            {
                Ok(None)
            }
            RealtimeVoiceTurnAction::Begin | RealtimeVoiceTurnAction::End if !connected => {
                Err(NotRunning)
            }
            RealtimeVoiceTurnAction::Begin => {
                // A reply cut off before any of it was heard leaves its speech for the next
                // release; a typed reply it cuts off is dropped, but news the user has not heard
                // is given with the reply to their next input.
                if let Some(owed) = &mut self.owed
                    && !owed.waiting
                {
                    if owed.speech {
                        owed.waiting = true;
                    } else {
                        let news = owed.report || owed.merges_report;
                        self.settle();
                        self.held_report |= news;
                    }
                }
                self.voice.begin();
                Ok(Some(VoiceTurnWire::Begin))
            }
            RealtimeVoiceTurnAction::End => {
                let ended = self.voice.finish(VoiceTurnEnding::Release);
                Ok(self.turn_end(ended))
            }
            RealtimeVoiceTurnAction::Discard => {
                let ended = self.voice.finish(VoiceTurnEnding::Discard);
                Ok(self.turn_end(ended && connected))
            }
        }
    }

    /// The flush silence that ends a turn, when it is sent.
    fn turn_end(&mut self, sent: bool) -> Option<VoiceTurnWire> {
        sent.then(|| {
            self.speech.advance(VOICE_TURN_FLUSH_SAMPLES);
            VoiceTurnWire::End
        })
    }

    /// Voice detection of the connection's push-to-talk turn. False when always-listening
    /// handles the event instead.
    pub(super) fn observe(&mut self, connection: u64, event: &RealtimeEvent) -> bool {
        if connection != self.connection {
            return false;
        }
        match event {
            RealtimeEvent::InputAudioSpeechStarted(started) => {
                if let Some(item_id) = &started.item_id {
                    self.speech.speech_started(item_id, started.audio_start_ms);
                }
            }
            RealtimeEvent::InputAudioSpeechStopped(stopped) => {
                if let Some(item_id) = &stopped.item_id {
                    self.speech.speech_stopped(item_id, stopped.audio_end_ms);
                }
            }
            _ => {}
        }
        if self.voice.observe(event) {
            return true;
        }
        // Always listening: the server commits the speech and answers it.
        if let RealtimeEvent::InputAudioCommitted { item_id, .. } = event {
            self.owe(NewInput::Speech);
            self.speech.commit(item_id);
        }
        false
    }

    /// Whether the connection's voice detection now concerns speech sent again.
    pub(super) fn resent_speech(&self, connection: u64) -> bool {
        connection == self.connection && self.voice.front_resent()
    }

    pub(super) fn set_input_mode(
        &mut self,
        connection: u64,
        input_mode: RealtimeInputMode,
    ) -> Option<RealtimeInputMode> {
        if connection != self.connection {
            return None;
        }
        self.input_mode = input_mode;
        self.restoring = false;
        let applied = self.voice.set_input_mode(input_mode);
        if applied.is_some() || (self.holding && input_mode == RealtimeInputMode::PushToTalk) {
            self.mode_chosen(input_mode);
        }
        applied
    }

    /// A mode the user chose keeps what is still unanswered, for the next reply to answer;
    /// leaving always listening drops only its audio in progress.
    fn mode_chosen(&mut self, input_mode: RealtimeInputMode) {
        if input_mode == RealtimeInputMode::PushToTalk {
            // The connection is already in push-to-talk mode during replay. Choosing it
            // cancels the return to always listening, including audio waiting for that return.
            let unsent_samples = self.held_frames.iter().map(frame_samples).sum();
            self.speech.stop_listening(unsent_samples);
            self.held_frames.clear();
            self.holding = false;
        }
    }

    /// The server confirmed the clear that ends the connection's front turn.
    pub(super) fn resolve(&mut self, connection: u64) -> Option<VoiceTurnResolution> {
        if connection != self.connection {
            return None;
        }
        let turn = self.voice.resolve()?;
        // A newer press answers everything heard so far once it is released. A discard takes
        // back only its own speech: earlier words wait for the next release.
        let reply_requested = match turn.ending {
            VoiceTurnEnding::Release if turn.superseded => {
                if turn.heard {
                    self.owe(NewInput::WaitingSpeech);
                }
                false
            }
            VoiceTurnEnding::Release => {
                let waiting = self.owed.as_ref().is_some_and(|owed| owed.waiting);
                if waiting || turn.heard {
                    self.owe(NewInput::Speech);
                }
                waiting || turn.heard
            }
            VoiceTurnEnding::Resent => {
                if turn.heard
                    && let Some(owed) = &mut self.owed
                {
                    owed.speech = true;
                }
                false
            }
            VoiceTurnEnding::Discard | VoiceTurnEnding::Stop => false,
        };
        let discarded = turn.ending == VoiceTurnEnding::Discard;
        let mut discarded_items = Vec::new();
        if discarded {
            discarded_items = turn.items;
        } else if turn.heard
            && self.owed.is_some()
            && matches!(
                turn.ending,
                VoiceTurnEnding::Release | VoiceTurnEnding::Resent
            )
        {
            // Speech released is kept, apart from other turns, until the history records it or
            // its input is answered.
            self.speech.keep(turn.audio, turn.items);
        }
        if let Some(input_mode) = turn.input_mode
            && !std::mem::take(&mut self.restoring)
        {
            self.mode_chosen(input_mode);
        }
        let released = if turn.input_mode.is_some() && std::mem::take(&mut self.holding) {
            std::mem::take(&mut self.held_frames)
        } else {
            Vec::new()
        };
        Some(VoiceTurnResolution {
            reply_requested,
            generation: self.generation,
            discarded,
            discarded_items,
            superseded: turn.superseded,
            released,
            resent: turn.resent,
            input_mode: turn.input_mode,
        })
    }
}

/// The id a reply request for input `generation` carries, named again by the reply it starts.
fn reply_request_id(generation: u64) -> String {
    format!("jt-{generation}")
}

/// The id of a reply that answers no input: no input has generation 0.
pub(super) fn unowed_request_id() -> String {
    reply_request_id(0)
}

const ANSWER_REQUEST_MARKER: &str = "-answer:";

/// The id of a reply request that speaks reasoning's answer, for the input `request_id` names.
pub(super) fn answer_request_id(request_id: String, answer_id: &str) -> String {
    format!("{request_id}{ANSWER_REQUEST_MARKER}{answer_id}")
}

/// The canonical entry spoken by a reply, used to cover its voice copy during compaction.
pub(crate) fn spoken_answer(request_id: &str) -> Option<&str> {
    request_id
        .split_once(ANSWER_REQUEST_MARKER)
        .map(|(_, id)| id)
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
