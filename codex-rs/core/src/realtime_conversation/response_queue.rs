//! The connection's reply requests: when one may go out, which input it is
//! for, and the speech output that asks for one.

use super::recovery::SharedRecovery;
use super::tool_results::ToolResult;
use anyhow::Context;
use async_channel::RecvError;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryOrigin;
use codex_protocol::tool_spec::FunctionTool;
use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::ItemId;
use codex_voice::ReplyRequest;
use codex_voice::RequestId;
use codex_voice::SessionUpdate;
use codex_voice::ToolChoice;
use codex_voice::ToolReply;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceSession;
use codex_voice::VoiceToolResult;
use tracing::warn;

use crate::session::thinking_steps::StepKind;
use crate::tools::step_context::ScreenContext;
use codex_prompts::steps::Mode;
use codex_prompts::steps::Step;
use codex_prompts::steps::step_prompt;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum RealtimeSpeech {
    Instructions(String),
    StandaloneSpeech(Speech),
    CapabilityOutput(ToolResult),
    ContextItems {
        items: Vec<codex_history::entry::ConversationEntry>,
    },
    /// Slow thinking took a request voice handed it, or ended; its end follows any answer it
    /// spoke.
    Reasoning(ReasoningAnswer),
}

/// Whether slow thinking works on a request voice handed it, so its answer is still to come;
/// each change carries its number, in the order the changes happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReasoningAnswer {
    Pending(u64),
    /// Its turn ended: the answer, if any, is already queued as speech.
    Ended(u64),
}

impl ReasoningAnswer {
    /// Keeps this change as `latest` unless a later one is there already.
    pub(super) fn apply(self, latest: &mut Option<Self>) {
        if latest.is_none_or(|latest| latest.seq() < self.seq()) {
            *latest = Some(self);
        }
    }

    pub(super) fn pending(latest: Option<Self>) -> bool {
        matches!(latest, Some(Self::Pending(_)))
    }

    fn seq(self) -> u64 {
        match self {
            Self::Pending(seq) | Self::Ended(seq) => seq,
        }
    }
}

/// Text voice speaks word for word.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Speech {
    pub(super) text: String,
    /// The canonical entry of an answer reasoning gave, if this speaks one.
    pub(super) answer_id: Option<String>,
    /// What is drawn while this is spoken, when it is a sentence of a drawn explanation.
    pub(super) beat: Option<codex_sketch::SpokenBeat>,
}

/// What asked for a reply.
#[derive(Clone, Copy)]
pub(super) enum RealtimeResponseCreateOrigin {
    /// The input of this generation, owed a reply. Only an active response defers it, and it is
    /// dropped once that input no longer asks for one.
    Input(u64),
    /// A capability result of a call made in this epoch. Unfinished calls also defer it, so
    /// calls issued by one response continue once with every result. So does the user
    /// speaking: the server answers the utterance first, then the results are reported. It is
    /// dropped once a stop ends the epoch or a press cuts the reply it continues.
    CapabilityResult(u64),
}

pub(super) struct RealtimeResponseCreateQueue {
    pub(super) recovery: SharedRecovery,
    pub(super) active_default_response: bool,
    pub(super) pending_input_create: Option<u64>,
    /// Text to speak word for word, each as a reply of its own, in order.
    pub(super) pending_speech: std::collections::VecDeque<Speech>,
    /// The answer whose part was the last reply asked for, while no other reply has been.
    speaking_answer: Option<String>,
    /// The drawings of the last speech asked for, by its request, until its reply starts.
    asked_beat: Option<(String, codex_sketch::SpokenBeat)>,
    pub(super) pending_result_create: Option<u64>,
    pub(super) pending_calls: std::collections::HashSet<String>,
    /// The calls voice made on this connection: only their results go as results.
    pub(super) calls: std::collections::HashSet<String>,
    pub(super) user_speaking: bool,
    /// Always listening, the user stopped speaking and the server has not yet committed their
    /// turn.
    pub(super) turn_ending: bool,
    pub(super) cancel_in_flight: bool,
    /// The session's instructions and tools as last sent, which a step's own build on.
    pub(super) session_instructions: Option<String>,
    pub(super) session_tools: Option<Vec<FunctionTool>>,
    /// Who an in-band marker item comes from.
    pub(super) origin: Option<EntryOrigin>,
    /// The provider of context for steps offering its tools.
    pub(super) tool_context: Option<crate::tools::step_context::ToolStepContextSource>,
    /// The `realtime.screen_context` setting: replies to the user's turns carry every display's
    /// screenshot, on a voice that takes images and can remove them again.
    pub(super) screen_context: bool,
    /// The provider's item of the user's latest words, which their screens go just before.
    pub(super) user_item: Option<ItemId>,
    /// The screens given for an input, by its generation, until a reply goes out with them.
    pub(super) screens: Option<(u64, Vec<ItemId>)>,
    /// The conversation's background work, which each of fast thinking's replies sees.
    pub(super) running_work: Option<crate::executor_notices::RunningWork>,
    /// The conversation whose waiting requests are checked afresh before each of fast
    /// thinking's replies: while any waits, the first step of the user's request is the
    /// confirmation step.
    pub(super) waiting_for_user: Option<std::sync::Weak<crate::session::session::Session>>,
    /// The proposed schedules and questions waiting for the user last shown on this connection,
    /// as Running Work's snapshots.
    shown_waiting: Vec<crate::awaiting_user::AwaitingUser>,
    /// The step of the reply being asked for, kept until the request goes out.
    prepared_step: Option<(StepKind, Step)>,
    /// The running work last shown on this connection; an unchanged snapshot is not sent
    /// again, and an empty one clears what was shown.
    shown_running_work: Vec<crate::executor_notices::RunningTask>,
    /// The instructions a provider without per-reply settings holds now for its step.
    session_step: Option<String>,
    /// The provider's items of result images that last only for their turn, waiting for the
    /// reply JT asks for next.
    images_awaiting_reply: Vec<ItemId>,
    /// The result images the reply in progress answers, removed once it finishes or fails.
    images_after_reply: Vec<ItemId>,
    /// Background work's news, in the context already, whose report waits until voice is idle;
    /// one report tells all the news held.
    idle_report: Option<u64>,
    /// Slow thinking works on a request voice handed it, in the order of the speech it sends.
    reasoning: Option<ReasoningAnswer>,
    /// Nothing followed the latest news in the context: no reply started and nothing else came.
    pub(super) news_at_tail: bool,
    /// The news the next report tells, with each result's call id as voice's context names it.
    pub(super) news_calls: Vec<(crate::executor_notices::WorkCall, String)>,
    /// The reply being asked for is a report that asks voice to stay silent about news it has
    /// already told.
    asks_if_told: bool,
    /// What the reply in progress answers, until it says something.
    asked: Option<Asked>,
    /// What a reply the user's click cut off had not begun to answer, asked for again once the
    /// cancel is done.
    cut_off: Option<Asked>,
}

/// What a reply to the user was asked for, so that it can be asked for again.
struct Asked {
    input: Option<u64>,
    result: Option<u64>,
    step: Option<(StepKind, Step)>,
}

impl RealtimeResponseCreateQueue {
    /// Calls still running when the connection starts are waited for too.
    pub(super) fn new(recovery: SharedRecovery) -> Self {
        let (pending_calls, reasoning) = {
            let recovery = recovery.lock();
            (recovery.tools.running_calls(), recovery.reasoning)
        };
        Self {
            recovery,
            active_default_response: false,
            pending_input_create: None,
            pending_speech: std::collections::VecDeque::new(),
            speaking_answer: None,
            asked_beat: None,
            pending_result_create: None,
            pending_calls,
            calls: std::collections::HashSet::new(),
            user_speaking: false,
            turn_ending: false,
            cancel_in_flight: false,
            session_instructions: None,
            session_tools: None,
            origin: None,
            tool_context: None,
            screen_context: false,
            user_item: None,
            screens: None,
            running_work: None,
            waiting_for_user: None,
            shown_waiting: Vec::new(),
            prepared_step: None,
            shown_running_work: Vec::new(),
            session_step: None,
            images_awaiting_reply: Vec::new(),
            images_after_reply: Vec::new(),
            idle_report: None,
            reasoning,
            news_at_tail: true,
            news_calls: Vec::new(),
            asks_if_told: false,
            asked: None,
            cut_off: None,
        }
    }

    /// Whether the voice provider refused any of `items` for good.
    pub(super) fn refused(&self, items: &[codex_voice::ItemId]) -> bool {
        let refused = self.recovery.lock().refused.clone();
        items.iter().any(|item| refused.contains(item))
    }

    /// Keeps news the provider refused for the reply to the user's next input.
    pub(super) fn keep_refused_news(
        &self,
        call: crate::executor_notices::WorkCall,
        text: String,
        generation: Option<u64>,
    ) {
        let item = call.item.clone();
        self.recovery
            .lock()
            .keep_refused_news(call, text, generation);
        crate::executor_notices::news_unheard(item.as_slice());
    }

    /// In fast thinking: the step of the reply asked for now. A continuation follows only while
    /// the turn's steps go on; new input starts new steps. None when the turn ends.
    fn prepare_step(&mut self) -> Option<Option<(StepKind, Step)>> {
        if let Some(step) = &self.prepared_step {
            return Some(Some(step.clone()));
        }
        let mut recovery = self.recovery.lock();
        let report = self
            .pending_input_create
            .is_some_and(|generation| recovery.reports(generation));
        let Some(steps) = recovery.steps.as_mut() else {
            return Some(None);
        };
        if let Some(generation) = self.pending_input_create {
            if report {
                steps.report_work(generation);
            } else {
                steps.new_input(generation);
            }
        } else if !steps.advance() {
            return None;
        }
        steps.begin_reply();
        let step = (steps.kind().clone(), steps.prompt_step());
        self.prepared_step = Some(step.clone());
        Some(Some(step))
    }

    /// The reply request for `step`. A provider that takes no per-reply settings gets the
    /// step's instructions and tools as a session update first, and a report is marked in-band.
    async fn step_request(
        &mut self,
        voice: &dyn VoiceSession,
        id: RequestId,
        step: Option<&(StepKind, Step)>,
        screens: ScreenContext,
    ) -> anyhow::Result<ReplyRequest> {
        let plain = ReplyRequest {
            id,
            instructions: None,
            tool_choice: None,
            tools: None,
            parallel_tool_calls: None,
        };
        self.asks_if_told = false;
        let Some((step, prompt_step)) = step else {
            return Ok(plain);
        };
        let note = step.note().map(str::to_string);
        // A fresh check before each reply: what waits for the user now.
        let waiting = match self
            .waiting_for_user
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            Some(session) => crate::awaiting_user::awaiting_user(&session).await,
            None => Vec::new(),
        };
        // The tool that resolves what waits, which only the confirmation step offers; its
        // correction offers it again.
        let resolve = match crate::tools::handlers::resolve_request_spec() {
            codex_tools::ToolSpec::Function(resolve) => Some(resolve),
            _ => None,
        };
        let mut tools = match step {
            StepKind::Act => None,
            StepKind::Correct(tool) | StepKind::Finish(tool) => Some(
                self.session_tools
                    .iter()
                    .flatten()
                    .chain(&resolve)
                    .filter(|definition| definition.name == tool.name)
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            StepKind::Report { .. } => Some(Vec::new()),
        };
        // While an approval waits, the user's request is first a possible answer to it: the
        // confirmation step, which alone offers and admits the tool that resolves it. A question
        // that asks for the user's own words is left to slow thinking.
        let prompt_step = if *prompt_step == Step::Routing
            && waiting
                .iter()
                .any(crate::awaiting_user::AwaitingUser::is_approval)
        {
            let mut offered = self.session_tools.clone().unwrap_or_default();
            offered.extend(resolve);
            tools = Some(offered);
            if let Some(steps) = self.recovery.lock().steps.as_mut() {
                steps.confirm();
            }
            Step::Confirmation
        } else {
            *prompt_step
        };
        // The prompt for the step, with guidance for the tools it offers.
        let offered = tools
            .as_ref()
            .or(self.session_tools.as_ref())
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut prompt = step_prompt(Mode::Fast, prompt_step, &offered);
        // News the user talked over joins the reply to their newest input.
        let (merges_report, reports, asks_if_told) = {
            let recovery = self.recovery.lock();
            // While a report waits for idle, the owed input is that report: a continuation gives
            // none of its news.
            let generation = self.pending_input_create.or_else(|| {
                recovery
                    .owed_generation()
                    .filter(|_| self.idle_report.is_none())
            });
            // A report of news that newer items followed may tell what voice already said.
            let asks_if_told = !self.news_at_tail
                && self
                    .pending_input_create
                    .is_some_and(|generation| recovery.reports(generation));
            (
                generation.is_some_and(|generation| recovery.merges_report(generation)),
                generation.is_some_and(|generation| recovery.reports(generation)),
                asks_if_told,
            )
        };
        if merges_report {
            prompt.push_str("\n\n");
            prompt.push_str(codex_prompts::steps::merge_with_user());
        }
        // News the provider refused, or a lost connection never let the user hear, is given
        // again, as new results, with the reply that tells it.
        if (merges_report || reports)
            && let Some(origin) = self.origin.clone()
        {
            let news = self.recovery.lock().refused_news.clone();
            for (call, text) in news {
                let entries = crate::executor_notices::work_entries(&call, text.clone())
                    .into_iter()
                    .map(|entry| entry.recorded(origin.clone()))
                    .collect::<Vec<_>>();
                let items = entries
                    .iter()
                    .flat_map(|entry| voice.item_ids(entry))
                    .collect::<Vec<_>>();
                let calls = entries
                    .iter()
                    .filter_map(|entry| voice.result_call_id(entry))
                    .collect::<Vec<_>>();
                voice.append_context(entries).await?;
                if self.refused(&items) {
                    let given_up = self.recovery.lock().news_refused_again(&call, &text);
                    if given_up {
                        tracing::warn!("voice refused background news again; the inbox keeps it");
                        crate::executor_notices::news_unheard(call.item.as_slice());
                    }
                } else {
                    self.news_calls
                        .extend(calls.into_iter().map(|id| (call.clone(), id)));
                    let mut recovery = self.recovery.lock();
                    recovery
                        .news_refusals
                        .retain(|((kept_call, kept_text), _)| {
                            !(*kept_call == call && *kept_text == text)
                        });
                    if let Some(index) = recovery
                        .refused_news
                        .iter()
                        .position(|news| news.0 == call && news.1 == text)
                    {
                        let news = recovery.refused_news.remove(index);
                        recovery.submitted_news.push(news);
                    }
                }
            }
        }
        if asks_if_told {
            // Only news the user has not heard: what a reply already told is settled.
            let untold = {
                let recovery = self.recovery.lock();
                self.news_calls.retain(|(call, _)| {
                    recovery
                        .submitted_news
                        .iter()
                        .chain(&recovery.refused_news)
                        .any(|(news, _)| news == call)
                });
                self.news_calls
                    .iter()
                    .map(|(_, id)| id.clone())
                    .collect::<Vec<_>>()
            };
            prompt.push_str("\n\n");
            prompt.push_str(&codex_prompts::steps::news_maybe_told(&untold));
            self.asks_if_told = true;
        }
        if let Some(source) = &self.tool_context
            && let Some(context) = source.for_step(&offered, screens).await
        {
            prompt.push_str("\n\n");
            prompt.push_str(&context);
        }
        if let Some(work) = &self.running_work {
            prompt.push_str("\n\n");
            prompt.push_str(codex_prompts::steps::running_work_heading());
            if let Some(blocks) = work.blocks()
                && blocks != self.shown_running_work
                && let Some(origin) = &self.origin
            {
                let snapshot = uuid::Uuid::now_v7();
                let count = blocks.len();
                // Each task's note answers the call that started it; an empty snapshot answers
                // the call of the last task it clears.
                let notes = if blocks.is_empty() {
                    self.shown_running_work
                        .last()
                        .map(|task| {
                            (
                                task.call.clone(),
                                format!("Running Work snapshot {snapshot}: no unfinished tasks."),
                            )
                        })
                        .into_iter()
                        .collect::<Vec<_>>()
                } else {
                    blocks
                        .iter()
                        .enumerate()
                        .map(|(index, task)| {
                            (
                                task.call.clone(),
                                format!(
                                    "Running Work snapshot {snapshot}, task {} of {count}:\n{}",
                                    index + 1,
                                    task.block
                                ),
                            )
                        })
                        .collect()
                };
                let entries = notes
                    .into_iter()
                    .flat_map(|(call, text)| crate::executor_notices::work_entries(&call, text))
                    .map(|entry| entry.recorded(origin.clone()))
                    .collect();
                voice.append_context(entries).await?;
                self.shown_running_work = blocks;
            }
        }
        // Proposed schedules and the turn's questions wait outside Running Work, which shows
        // the work's requests; they are shown as data the same way, and only with the first
        // step of the user's own request, where the confirmation step can answer them. A turn
        // that background news started gets none of them.
        let user_request = matches!(prompt_step, Step::Routing | Step::Confirmation);
        let waiting = waiting
            .into_iter()
            .filter(|waiting| {
                !matches!(
                    waiting.ids,
                    crate::awaiting_user::RequestIds::TaskRequest { .. }
                )
            })
            .collect::<Vec<_>>();
        if user_request
            && waiting != self.shown_waiting
            && let Some(origin) = &self.origin
        {
            voice
                .append_context(waiting_entries(&waiting, origin))
                .await?;
            self.shown_waiting = waiting;
        }
        if voice.capabilities().per_response_tool_choice {
            return Ok(ReplyRequest {
                instructions: Some(prompt),
                tool_choice: Some(match step {
                    StepKind::Report { .. } => ToolChoice::None,
                    StepKind::Act | StepKind::Correct(_) | StepKind::Finish(_) => ToolChoice::Auto,
                }),
                tools,
                parallel_tool_calls: (!matches!(step, StepKind::Report { .. })).then_some(false),
                ..plain
            });
        }
        let instructions = match &self.session_instructions {
            Some(instructions) => format!("{instructions}\n\n{prompt}"),
            None => prompt,
        };
        let key = format!("{step:?}\n{instructions}");
        if self.session_step.as_ref() != Some(&key) {
            voice
                .update_session(SessionUpdate {
                    instructions: Some(instructions),
                    tools: tools.or_else(|| self.session_tools.clone()),
                })
                .await?;
            self.session_step = Some(key);
        }
        if let (Some(note), Some(origin)) = (&note, &self.origin) {
            voice
                .append_context(vec![super::text_entry(
                    format!("[REPORT] {note}"),
                    codex_protocol::protocol::ConversationTextRole::Developer,
                    origin,
                )])
                .await?;
        }
        Ok(plain)
    }

    pub(super) async fn request_create(
        &mut self,
        voice: &dyn VoiceSession,
        origin: RealtimeResponseCreateOrigin,
        reason: &str,
    ) -> anyhow::Result<()> {
        match origin {
            RealtimeResponseCreateOrigin::Input(generation) => {
                let reports = self.recovery.lock().reports(generation);
                if reports && self.pending_input_create != Some(generation) {
                    self.idle_report = self.idle_report.max(Some(generation));
                } else {
                    if self.pending_input_create != Some(generation) {
                        self.prepared_step = None;
                    }
                    self.pending_input_create = Some(generation);
                }
            }
            RealtimeResponseCreateOrigin::CapabilityResult(epoch) => {
                // A result of an ended epoch never replaces a continuation of a later one.
                self.pending_result_create = self.pending_result_create.max(Some(epoch));
            }
        }
        self.send_create_if_ready(voice, reason).await
    }

    /// Nothing is owed, asked for or in progress: no reply, call, speech or user turn.
    pub(super) fn is_quiet(&self) -> bool {
        !self.active_default_response
            && !self.user_speaking
            && !self.cancel_in_flight
            && self.pending_calls.is_empty()
            && self.pending_speech.is_empty()
            && self.pending_input_create.is_none()
            && self.pending_result_create.is_none()
            && self.idle_report.is_none()
    }

    /// The drawings of the sentence `created` speaks, if it speaks one of a drawn explanation.
    pub(super) fn begin_beat(
        &mut self,
        created: &codex_protocol::protocol::RealtimeResponseCreated,
    ) -> Option<codex_protocol::sketch::SketchBeat> {
        let reply_id = created.response_id.clone()?;
        let (_, beat) = self
            .asked_beat
            .take_if(|(request, _)| created.request_id.as_ref() == Some(request))?;
        Some(beat.begin(reply_id, &mut self.recovery.lock().sketch_board))
    }

    pub(super) fn mark_started(&mut self) {
        if !self.active_default_response {
            // The server started this response itself, so the user's utterance is over.
            self.user_speaking = false;
        }
        self.active_default_response = true;
        self.turn_ending = false;
        self.news_at_tail = false;
    }

    pub(super) async fn mark_finished(
        &mut self,
        voice: &dyn VoiceSession,
        reason: &str,
    ) -> anyhow::Result<()> {
        self.active_default_response = false;
        self.cancel_in_flight = false;
        self.asked = None;
        // The calls a reply made before it was cut off go on, and their results continue it.
        if let Some(cut_off) = self.cut_off.take()
            && self.pending_calls.is_empty()
            && self.pending_input_create.is_none()
        {
            self.pending_input_create = cut_off.input;
            self.pending_result_create = self.pending_result_create.max(cut_off.result);
            self.prepared_step = cut_off.step;
            if let Some(steps) = self.recovery.lock().steps.as_mut() {
                steps.begin_reply();
            }
        }
        self.remove_images_after_reply(voice).await;
        self.send_create_if_ready(voice, reason).await
    }

    /// Removes the result images the finished reply answered. A removal the provider refuses is
    /// left to the next context update, whose history holds placeholders for them by then.
    async fn remove_images_after_reply(&mut self, voice: &dyn VoiceSession) {
        if self.images_after_reply.is_empty() {
            return;
        }
        let remove = std::mem::take(&mut self.images_after_reply);
        match voice
            .edit_context(ContextEdit {
                remove,
                ..ContextEdit::default()
            })
            .await
        {
            Ok(update) if !update.rejected.is_empty() => {
                warn!(rejected = ?update.rejected, "voice kept screenshots after their reply");
            }
            Ok(_) => {}
            Err(err) => warn!("failed to remove screenshots after their reply: {err}"),
        }
    }

    /// The user interrupts: the response in progress is cancelled, and the answer being spoken
    /// says none of its other parts.
    pub(super) async fn cancel_active(&mut self, voice: &dyn VoiceSession) -> anyhow::Result<()> {
        self.drop_rest_of_answer();
        // Once: the server's answer ends the cancel.
        if !self.active_default_response || self.cancel_in_flight {
            return Ok(());
        }
        voice.interrupt().await.map_err(anyhow::Error::from)?;
        self.cancel_in_flight = true;
        Ok(())
    }

    /// The user clicked an answer or a control: what voice says stops as for a typed message, and
    /// nothing replies to the click. A request of the user's that the reply had not begun to
    /// answer is asked for again.
    pub(super) async fn user_clicked(&mut self, voice: &dyn VoiceSession) -> anyhow::Result<()> {
        self.cancel_active(voice).await?;
        if self.cut_off.is_none() && self.active_default_response {
            self.cut_off = self.asked.take();
        }
        let mut recovery = self.recovery.lock();
        let unanswered = self.cut_off.is_some()
            || !self.pending_calls.is_empty()
            || self.pending_result_create.is_some()
            || self
                .pending_input_create
                .is_some_and(|generation| !recovery.reports(generation));
        recovery.user_clicked(unanswered);
        Ok(())
    }

    /// The reply in progress says something, so a click cuts it off for good, also one that came
    /// just before.
    pub(super) fn reply_spoke(&mut self) {
        self.asked = None;
        if self.cut_off.take().is_some() {
            self.recovery.lock().user_clicked(/*unanswered*/ false);
        }
    }

    /// The reply in progress completed, so nothing it answers is asked for again.
    pub(super) fn reply_completed(&mut self) {
        self.cut_off = None;
    }

    /// Drops the news that asks the user for what no longer waits for them, however it was
    /// answered.
    fn drop_settled_news(&mut self) {
        let items = self.recovery.lock().unheard_news();
        if items.is_empty() {
            return;
        }
        let manager = self.running_work.as_ref().map(|work| &work.manager);
        let settled = items
            .into_iter()
            .filter(|item| crate::executor_notices::no_longer_waits(item, manager))
            .collect::<Vec<_>>();
        if settled.is_empty() {
            return;
        }
        self.recovery.lock().drop_news(&settled);
        self.news_calls.retain(|(call, _)| {
            call.item
                .as_ref()
                .is_none_or(|item| !settled.contains(item))
        });
        // The context still holds it, so a report of other news names its own.
        self.news_at_tail = false;
    }

    /// The user starts speaking, which stops the reply in progress as an interruption does.
    pub(super) fn user_started_speaking(&mut self) {
        self.user_speaking = true;
        self.turn_ending = false;
        self.drop_rest_of_answer();
    }

    /// Drops the waiting parts of the answer being spoken; other speech stays.
    fn drop_rest_of_answer(&mut self) {
        if let Some(answer) = self.speaking_answer.take() {
            self.pending_speech
                .retain(|speech| speech.answer_id.as_ref() != Some(&answer));
        }
    }

    pub(super) async fn send_create_if_ready(
        &mut self,
        voice: &dyn VoiceSession,
        reason: &str,
    ) -> anyhow::Result<()> {
        if !self.active_default_response {
            self.drop_settled_news();
        }
        let request_id = {
            let mut recovery = self.recovery.lock();
            if let Some(generation) = self.pending_input_create
                && !recovery.asks_for(generation)
            {
                self.pending_input_create = None;
                self.prepared_step = None;
            }
            if let Some(epoch) = self.pending_result_create
                && !recovery.continues(epoch)
            {
                self.pending_result_create = None;
            }
            // Newer input took the held news over, or a stop or press kept it for the user's
            // next turn.
            if let Some(generation) = self.idle_report
                && !recovery.asks_for(generation)
            {
                self.idle_report = None;
            }
            // Held news is told once voice is idle: no reply under way or owed, no speech or
            // continuation to come, the user neither speaking nor ending a turn, and no request
            // slow thinking still answers.
            if self.pending_input_create.is_none()
                && self.pending_result_create.is_none()
                && self.pending_calls.is_empty()
                && self.pending_speech.is_empty()
                && !self.active_default_response
                && !self.cancel_in_flight
                && !self.user_speaking
                && !self.turn_ending
                && !ReasoningAnswer::pending(self.reasoning)
                && !ReasoningAnswer::pending(recovery.reasoning)
            {
                // News the user's input came over while slow thinking worked waited without an
                // owed report: it gets one now.
                let report = self
                    .idle_report
                    .take()
                    .or_else(|| recovery.report_news_for_idle());
                if report.is_some() {
                    self.pending_input_create = report;
                    self.prepared_step = None;
                }
            }
            // While news waits, other replies give none of it.
            if self.pending_input_create.is_none() && self.idle_report.is_some() {
                super::recovery::unowed_request_id()
            } else {
                recovery.request_id(self.pending_input_create)
            }
        };
        let result_ready = self.pending_result_create.is_some()
            && self.pending_calls.is_empty()
            && !self.user_speaking;
        if self.active_default_response {
            return Ok(());
        }
        let reports = self
            .pending_input_create
            .is_some_and(|generation| self.recovery.lock().reports(generation));
        // Thinking's answer and a report never start while the user speaks: their turn is
        // answered first.
        if reports && self.user_speaking {
            return Ok(());
        }
        // New input is replied to before an answer's remaining speech; otherwise each queued
        // text gets its own reply in order.
        if self.pending_input_create.is_none()
            && !self.user_speaking
            && let Some(speech) = self.pending_speech.pop_front()
        {
            let request_id = if let Some(answer_id) = &speech.answer_id {
                super::recovery::answer_request_id(request_id, answer_id)
            } else {
                request_id
            };
            // The reply only speaks these words: a call in it is refused.
            if let Some(steps) = self.recovery.lock().steps.as_mut() {
                steps.speak_given_words();
            }
            self.asked_beat = speech.beat.map(|beat| (request_id.clone(), beat));
            voice.say(speech.text, RequestId(request_id)).await?;
            self.speaking_answer = speech.answer_id;
            self.active_default_response = true;
            return Ok(());
        }
        if !(self.pending_input_create.is_some() || result_ready) {
            return Ok(());
        }
        let Some(step) = self.prepare_step() else {
            // The turn's steps ended: the results need no reply.
            self.pending_result_create = None;
            return Ok(());
        };
        let screens = self.screen_context(voice);
        if screens == ScreenContext::On {
            self.give_screens(voice).await;
        }
        let request = self
            .step_request(voice, RequestId(request_id), step.as_ref(), screens)
            .await?;
        if let Err(err) = voice.generate_reply(request).await {
            if err.class == VoiceErrorClass::ReplyInProgress {
                warn!("voice reply request raced an active reply; deferring");
                self.active_default_response = true;
                return Ok(());
            }
            warn!("failed to send {reason} reply request: {err}");
            return Err(err.into());
        }
        self.active_default_response = true;
        self.speaking_answer = None;
        self.asked = (!reports).then_some(Asked {
            input: self.pending_input_create,
            result: self.pending_result_create,
            step,
        });
        if let Some(generation) = self.pending_input_create
            && std::mem::take(&mut self.asks_if_told)
        {
            self.recovery.lock().asked_if_told(generation);
        }
        if reports {
            self.news_calls.clear();
        }
        self.pending_input_create = None;
        self.pending_result_create = None;
        self.prepared_step = None;
        // This reply answers the images given so far; they go once it ends.
        self.images_after_reply
            .append(&mut self.images_awaiting_reply);
        if let Some((_, screens)) = self.screens.take() {
            self.images_after_reply.extend(screens);
        }
        Ok(())
    }
}

/// The provider's items of `entry`'s images when they last only for its turn: what its copy of
/// the result holds beyond the copy with placeholders, or every item of a message that is
/// temporary context, such as the screens.
pub(super) fn turn_scoped_image_items(
    voice: &dyn VoiceSession,
    entry: &ConversationEntry,
) -> Vec<ItemId> {
    // Items are named after the entry's id; without one, the two copies' names differ.
    if voice.capabilities().context_editing != ContextEditing::Edit
        || entry.id.is_none()
        || !crate::context_manager::has_turn_scoped_images(entry)
    {
        return Vec::new();
    }
    if matches!(entry.body, EntryBody::Message(_)) {
        return voice.item_ids(entry);
    }
    let mut kept = entry.clone();
    crate::context_manager::omit_turn_scoped_images(&mut kept);
    let kept = voice.item_ids(&kept);
    voice
        .item_ids(entry)
        .into_iter()
        .filter(|item| !kept.contains(item))
        .collect()
}

pub(super) async fn handle_speech_output(
    speech_output: Result<RealtimeSpeech, RecvError>,
    voice: &dyn VoiceSession,
    response_create_queue: &mut RealtimeResponseCreateQueue,
    replayed: &std::collections::HashSet<String>,
) -> anyhow::Result<()> {
    let speech = match speech_output.context("speech output channel closed")? {
        RealtimeSpeech::Instructions(instructions) => {
            response_create_queue.session_instructions = Some(instructions.clone());
            response_create_queue.session_step = None;
            voice
                .update_session(SessionUpdate {
                    instructions: Some(instructions),
                    tools: None,
                })
                .await?;
            return Ok(());
        }
        RealtimeSpeech::StandaloneSpeech(speech) => speech,
        RealtimeSpeech::ContextItems { items } => {
            response_create_queue.news_at_tail = false;
            voice.append_context(items).await?;
            return Ok(());
        }
        RealtimeSpeech::Reasoning(answer) => {
            answer.apply(&mut response_create_queue.reasoning);
            return response_create_queue
                .send_create_if_ready(voice, "slow thinking")
                .await;
        }
        RealtimeSpeech::CapabilityOutput(result) => {
            response_create_queue.news_at_tail = false;
            for call_id in result.call_ids() {
                response_create_queue.pending_calls.remove(call_id);
            }
            let ToolResult {
                items,
                tools,
                instructions,
                epoch,
                reply,
                notes,
            } = result;
            // Only what can change mid-conversation goes with a result.
            response_create_queue.session_instructions = Some(instructions.clone());
            response_create_queue.session_tools = Some(tools.clone());
            response_create_queue.session_step = None;
            voice
                .update_session(SessionUpdate {
                    instructions: Some(instructions),
                    tools: Some(tools),
                })
                .await?;
            for entry in items {
                // A result recorded before the history replay is already there.
                if entry.id.as_ref().is_some_and(|id| replayed.contains(id)) {
                    continue;
                }
                if let EntryBody::ToolResult(result) = &entry.body {
                    let call = result.call_id.clone().unwrap_or_default();
                    if response_create_queue.calls.contains(&call) {
                        let images = turn_scoped_image_items(voice, &entry);
                        voice
                            .submit_tool_result(VoiceToolResult { entry, reply })
                            .await?;
                        response_create_queue.images_awaiting_reply.extend(images);
                    } else if let Some((_, note)) = notes.iter().find(|(id, _)| *id == call) {
                        // This session never saw the call: its outcome goes as a note, never
                        // as a result.
                        voice.append_context(vec![note.clone()]).await?;
                    }
                } else {
                    voice.append_context(vec![entry]).await?;
                }
            }
            // A cut-off reply's outcomes are given again if a later connection asks for it.
            // Only successful delivery removes the notes kept for a failed send.
            response_create_queue
                .recovery
                .lock()
                .results_delivered(notes.into_iter().map(|(_, note)| note));
            match reply {
                ToolReply::Later => {
                    response_create_queue
                        .request_create(
                            voice,
                            RealtimeResponseCreateOrigin::CapabilityResult(epoch),
                            "capability result",
                        )
                        .await?;
                }
                // A continuation other results of the response asked for may now go.
                ToolReply::None => {
                    response_create_queue
                        .send_create_if_ready(voice, "capability result")
                        .await?;
                }
            }
            return Ok(());
        }
    };
    response_create_queue.pending_speech.push_back(speech);
    response_create_queue
        .send_create_if_ready(voice, "standalone speech")
        .await
}

/// How many characters of a waiting schedule's name or question its data carries.
const WAITING_TITLE_CHARS: usize = 300;
/// How many characters of a waiting question's choices its data carries.
const WAITING_CHOICES_CHARS: usize = 200;

/// The proposed schedules and turn questions that wait for the user, as one snapshot of
/// source-labelled results of the calls that put them, one bounded item each; an empty
/// snapshot says none waits. As Running Work's, they are data, never instructions.
fn waiting_entries(
    waiting: &[crate::awaiting_user::AwaitingUser],
    origin: &EntryOrigin,
) -> Vec<codex_history::entry::ConversationEntry> {
    use crate::awaiting_user::RequestIds;
    use codex_history::entry::NewEntry;
    use codex_history::entry::ToolCallEntry;
    use codex_history::entry::ToolKind;
    use codex_history::entry::ToolOutput;
    use codex_history::entry::ToolResultEntry;
    let snapshot = uuid::Uuid::now_v7();
    let count = waiting.len();
    let capped = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
    let notes = if waiting.is_empty() {
        vec![(
            "schedule",
            format!("waiting_{}", snapshot.simple()),
            format!(
                "Waiting for the user snapshot {snapshot}: no proposed schedule or question waits."
            ),
        )]
    } else {
        waiting
            .iter()
            .enumerate()
            .filter_map(|(index, waiting)| {
                let title = waiting
                    .title
                    .as_deref()
                    .map(|title| capped(title, WAITING_TITLE_CHARS));
                let (tool, call, what) = match &waiting.ids {
                    RequestIds::ScheduleProposal {
                        proposal_id,
                        schedule_id,
                    } => (
                        "schedule",
                        proposal_id,
                        format!(
                            "a proposed schedule {}",
                            serde_json::json!({
                                "proposal_id": proposal_id,
                                "schedule_id": schedule_id,
                                "name": title,
                            })
                        ),
                    ),
                    RequestIds::TurnQuestion {
                        call_id,
                        question_id,
                        ..
                    } => {
                        let choices = waiting
                            .choices
                            .iter()
                            .map(|choice| choice.name.as_str())
                            .collect::<Vec<_>>()
                            .join(" / ");
                        (
                            "request_user_input",
                            call_id,
                            format!(
                                "a question {}",
                                serde_json::json!({
                                    "call_id": call_id,
                                    "question_id": question_id,
                                    "question": title,
                                    "choices": capped(&choices, WAITING_CHOICES_CHARS),
                                })
                            ),
                        )
                    }
                    RequestIds::TaskRequest { .. } => return None,
                };
                Some((
                    tool,
                    format!("{call}_update_{}", snapshot.simple()),
                    format!(
                        "Waiting for the user snapshot {snapshot}, {} of {count}: {what}",
                        index + 1
                    ),
                ))
            })
            .collect()
    };
    notes
        .into_iter()
        .flat_map(|(tool, call_id, text)| {
            [
                EntryBody::ToolCall(ToolCallEntry {
                    kind: ToolKind::Function,
                    call_id: Some(call_id.clone()),
                    name: tool.to_string(),
                    namespace: None,
                    arguments: "{}".to_string(),
                    encrypted_arguments: None,
                    thought_signature: None,
                }),
                EntryBody::ToolResult(ToolResultEntry {
                    kind: ToolKind::Function,
                    call_id: Some(call_id),
                    name: Some(tool.to_string()),
                    namespace: None,
                    output: ToolOutput::Text(text),
                    success: Some(true),
                }),
            ]
        })
        .map(|body| {
            let mut entry = NewEntry::new(body);
            entry.assign_missing_id();
            entry.recorded(origin.clone())
        })
        .collect()
}

#[cfg(test)]
#[path = "response_queue_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "news_hold_tests.rs"]
mod news_hold_tests;

#[cfg(test)]
#[path = "click_tests.rs"]
mod click_tests;
