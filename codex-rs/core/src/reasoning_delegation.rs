//! Voice's hand-over to reasoning.
//!
//! Voice delegates without arguments; reasoning reads the shared conversation. One reasoning
//! inference runs at a time, as a regular turn, and each of its sampling requests sees the requests
//! handed over before it started. A hand-over that arrives while the request in flight has accepted
//! nothing cancels that turn and starts a new one with the current conversation. Once a response or
//! tool call is accepted the turn goes on: its next request sees the new input, and when it ends
//! without one a new inference starts. Cancellation and acceptance take the same lock, so exactly
//! one of them wins.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::TurnAbortReason;
use futures::future::BoxFuture;
use tracing::warn;
use uuid::Uuid;

use crate::session::session::Session;
use crate::session::session::SessionSettingsUpdate;
use crate::session::turn_context::NewTurnContextOptions;
use crate::tasks::RegularTask;
use crate::tools::authority;

/// What started a reasoning turn, as its turn metadata names it.
const REALTIME_TURN_TRIGGER: &str = "realtime";

/// What voice tells the user when reasoning working for it waits for them; voice speaks it word for
/// word. The authority gate's question is put to the user as asked, with its choices when it offers
/// this session, so the user can answer it by voice; its arguments stay in the app. Other requests
/// stay in the app.
pub(crate) fn notice_for(event: &EventMsg) -> Option<String> {
    match event {
        EventMsg::RequestUserInput(request) => Some(
            request
                .questions
                .iter()
                .find(|question| {
                    question
                        .id
                        .starts_with(authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX)
                })
                .map_or_else(
                    || "I need your input. Please respond in the app.".to_string(),
                    |question| {
                        // The sentence that asks; the call's arguments follow it after a blank line.
                        let asked = question
                            .question
                            .split("\n\n")
                            .next()
                            .unwrap_or_default()
                            .trim();
                        let offers_session = question.options.iter().flatten().any(|option| {
                            option.label == authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION
                        });
                        if offers_session {
                            format!(
                                "{asked} You can approve this once, approve for this session, or cancel."
                            )
                        } else {
                            asked.to_string()
                        }
                    },
                ),
        ),
        EventMsg::ElicitationRequest(_) => {
            Some("I need your input. Please respond in the app.".to_string())
        }
        EventMsg::ExecApprovalRequest(_)
        | EventMsg::RequestPermissions(_)
        | EventMsg::ApplyPatchApprovalRequest(_) => Some(
            "I need your approval to continue. Please review the request in the app.".to_string(),
        ),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct ReasoningDelegation {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    inference: Option<Inference>,
    /// Turns a hand-over replaced, until they stop; their output is no longer accepted.
    cancelled: HashSet<String>,
    /// Requests handed over and not yet settled, oldest first.
    requests: Vec<Request>,
    next_seq: u64,
    /// The user message last handed over, and the call that did it.
    handed: Option<(String, String)>,
    /// Counts the times reasoning started or stopped working for voice.
    answer_seq: u64,
}

struct Request {
    seq: u64,
    call_id: String,
}

struct Inference {
    turn_id: String,
    /// The first request this inference was started for; earlier ones outlived another.
    first_seq: u64,
    /// The sampling request in flight or last made, and whether it accepted output.
    sampling: Option<Sampling>,
    /// Hand-overs this inference accepted, retained until its final step answers voice.
    answered: Vec<String>,
}

struct Sampling {
    /// The last request handed over before this sampling request started.
    seen: u64,
    accepted: bool,
}

/// How a hand-over reached reasoning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handover {
    /// Reasoning was idle; this hand-over starts it.
    Started,
    /// Reasoning was already working on earlier requests; it takes this one too.
    Joined,
    /// Reasoning already dealt with this request.
    Answered,
}

/// What a hand-over does to the reasoning turns.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Start(String),
    /// The turn in flight accepted nothing: it stops and a new one starts.
    Restart {
        cancelled: String,
        next: String,
    },
    /// The turn goes on; its next sampling request, or the inference after it, sees the request.
    Continue,
}

impl State {
    /// Takes the user message `message_id` for the hand-over `call_id`, or says how reasoning
    /// already has it. One whose reasoning was interrupted can be handed over again.
    fn claim(&mut self, message_id: &str, call_id: &str) -> Option<Handover> {
        let held = self.handed.as_ref().is_some_and(|(message, call)| {
            message == message_id
                && !(self.interrupted()
                    && self.requests.iter().any(|request| request.call_id == *call))
        });
        if !held {
            self.handed = Some((message_id.to_string(), call_id.to_string()));
            return None;
        }
        Some(match self.inference.as_mut() {
            // Its quiet end answers this call too.
            Some(inference) => {
                inference.answered.push(call_id.to_string());
                Handover::Joined
            }
            None => Handover::Answered,
        })
    }

    fn hand_over(&mut self, call_id: String) -> (Next, Handover) {
        self.next_seq += 1;
        self.requests.push(Request {
            seq: self.next_seq,
            call_id,
        });
        match self.inference.as_ref() {
            None => (
                Next::Start(self.new_inference(self.next_seq)),
                Handover::Started,
            ),
            Some(inference)
                if inference
                    .sampling
                    .as_ref()
                    .is_some_and(|sampling| !sampling.accepted) =>
            {
                let cancelled = inference.turn_id.clone();
                self.cancelled.insert(cancelled.clone());
                let next = self.new_inference(self.next_seq);
                (Next::Restart { cancelled, next }, Handover::Joined)
            }
            Some(_) => (Next::Continue, Handover::Joined),
        }
    }

    fn begin_sampling(&mut self, turn_id: &str) {
        let seen = self.next_seq;
        if let Some(inference) = self
            .inference
            .as_mut()
            .filter(|inference| inference.turn_id == turn_id)
        {
            inference.sampling = Some(Sampling {
                seen,
                accepted: false,
            });
        }
    }

    fn accept(&mut self, turn_id: &str) -> Option<Vec<String>> {
        if self.cancelled.contains(turn_id) {
            return None;
        }
        let mut settled = Vec::new();
        if let Some(inference) = self
            .inference
            .as_mut()
            .filter(|inference| inference.turn_id == turn_id)
            && let Some(sampling) = inference.sampling.as_mut()
        {
            sampling.accepted = true;
            let seen = sampling.seen;
            self.requests.retain(|request| {
                if request.seq <= seen {
                    settled.push(request.call_id.clone());
                    false
                } else {
                    true
                }
            });
            inference.answered.extend(settled.iter().cloned());
        }
        Some(settled)
    }

    /// The turn after `turn_id`, when requests arrived that none of its requests saw.
    fn finished(&mut self, turn_id: &str) -> Option<String> {
        self.cancelled.remove(turn_id);
        let inference = self
            .inference
            .take_if(|inference| inference.turn_id == turn_id)?;
        // A turn that failed during preparation did not complete an inference. Leave its
        // requests pending until another hand-over, rather than retrying the same failure.
        let seen = inference.sampling.as_ref()?.seen;
        let unseen = self
            .requests
            .iter()
            .map(|request| request.seq)
            .find(|seq| *seq > seen)?;
        Some(self.new_inference(unseen))
    }

    fn aborted(&mut self, turn_id: &str) {
        self.cancelled.remove(turn_id);
        self.inference
            .take_if(|inference| inference.turn_id == turn_id);
    }

    /// Whether unsettled requests outlived the reasoning that took them: it was replaced,
    /// aborted, failed, or JT stopped. Only then do models get them as interrupted requests.
    fn interrupted(&self) -> bool {
        match &self.inference {
            None => true,
            Some(inference) => self
                .requests
                .iter()
                .any(|request| request.seq < inference.first_seq),
        }
    }

    /// The inference `turn_id` runs in the turn `adopted` instead.
    fn adopt(&mut self, turn_id: &str, adopted: &str) {
        if let Some(inference) = self
            .inference
            .as_mut()
            .filter(|inference| inference.turn_id == turn_id)
        {
            inference.turn_id = adopted.to_string();
        }
    }

    /// What voice learns when reasoning started or stopped working for it since `was_working`,
    /// numbered in the order of the changes, so a message that arrives late undoes no newer one.
    fn answer_changed(
        &mut self,
        was_working: bool,
    ) -> Option<crate::realtime_conversation::ReasoningAnswer> {
        use crate::realtime_conversation::ReasoningAnswer;
        let working = self.inference.is_some();
        if working == was_working {
            return None;
        }
        self.answer_seq += 1;
        Some(if working {
            ReasoningAnswer::Pending(self.answer_seq)
        } else {
            ReasoningAnswer::Ended(self.answer_seq)
        })
    }

    fn new_inference(&mut self, first_seq: u64) -> String {
        let turn_id = Uuid::now_v7().to_string();
        self.inference = Some(Inference {
            turn_id: turn_id.clone(),
            first_seq,
            sampling: None,
            answered: Vec::new(),
        });
        turn_id
    }
}

impl ReasoningDelegation {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Claims the user message `message_id` for the hand-over `call_id`: none when it is new to
    /// reasoning, otherwise how reasoning already has it, and nothing is to be handed over.
    pub(crate) fn claim(&self, message_id: &str, call_id: &str) -> Option<Handover> {
        self.lock().claim(message_id, call_id)
    }

    /// Hands the user's latest request to reasoning.
    pub(crate) async fn delegate(&self, session: &Arc<Session>, call_id: String) -> Handover {
        let history = session.clone_history().await;
        let (next, handover, answer) = {
            let mut state = self.lock();
            let was_working = state.inference.is_some();
            // Restore requests left by an earlier process before admitting the new one.
            if state.inference.is_none() {
                for request in history.retained_context().pending_reasoning_requests() {
                    if request.call_id != call_id
                        && !state
                            .requests
                            .iter()
                            .any(|pending| pending.call_id == request.call_id)
                    {
                        state.next_seq += 1;
                        let seq = state.next_seq;
                        state.requests.push(Request {
                            seq,
                            call_id: request.call_id.clone(),
                        });
                    }
                }
            }
            let (next, handover) = state.hand_over(call_id);
            (next, handover, state.answer_changed(was_working))
        };
        // Voice holds background news until the answer to this request is spoken.
        if let Some(answer) = answer {
            session.conversation.reasoning(answer).await;
        }
        match next {
            Next::Start(turn_id) => self.start(session, turn_id).await,
            Next::Restart { cancelled, next } => {
                session
                    .abort_turn_if_active(&cancelled, TurnAbortReason::Replaced)
                    .await;
                self.start(session, next).await;
            }
            Next::Continue => {}
        }
        handover
    }

    /// A sampling request of `turn_id` starts; it sees every request handed over so far.
    pub(crate) fn begin_sampling(&self, turn_id: &str) {
        self.lock().begin_sampling(turn_id);
    }

    /// Refuses output from a replaced inference; otherwise returns the requests to settle
    /// durably after recording this response or tool call.
    pub(crate) fn accept(&self, turn_id: &str) -> Option<Vec<String>> {
        self.lock().accept(turn_id)
    }

    /// The unsettled requests to give the models as interrupted ones, if earlier reasoning was
    /// interrupted before settling them.
    pub(crate) fn interrupted_requests<'a>(
        &self,
        pending: &'a [codex_history::PendingReasoningRequest],
    ) -> &'a [codex_history::PendingReasoningRequest] {
        if !pending.is_empty() && self.lock().interrupted() {
            pending
        } else {
            &[]
        }
    }

    pub(crate) fn owns_turn(&self, turn_id: &str) -> bool {
        self.lock()
            .inference
            .as_ref()
            .is_some_and(|inference| inference.turn_id == turn_id)
    }

    /// Only hand-overs this turn actually accepted can be answered by its quiet end.
    pub(crate) fn answered_requests(&self, turn_id: &str) -> Vec<String> {
        self.lock()
            .inference
            .as_ref()
            .filter(|inference| inference.turn_id == turn_id)
            .map(|inference| inference.answered.clone())
            .unwrap_or_default()
    }

    /// `turn_id` finished. When requests arrived that none of its sampling requests saw, a new
    /// inference takes them. Boxed: the turn it starts comes back here when it finishes.
    pub(crate) fn turn_finished<'a>(
        &'a self,
        session: &'a Arc<Session>,
        turn_id: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let (next, newly_interrupted, answer) = {
                let mut state = self.lock();
                let was_interrupted = state.interrupted();
                let was_working = state.inference.is_some();
                let next = state.finished(turn_id);
                (
                    next,
                    !was_interrupted && state.interrupted() && !state.requests.is_empty(),
                    state.answer_changed(was_working),
                )
            };
            if let Some(answer) = answer {
                session.conversation.reasoning(answer).await;
            }
            if newly_interrupted {
                session.conversation.refresh_instructions().await;
            }
            if let Some(next) = next {
                self.start(session, next).await;
            }
        })
    }

    /// `turn_id` was aborted. Its requests stay unresolved until voice delegates again.
    pub(crate) async fn turn_aborted(&self, session: &Session, turn_id: &str) {
        let (newly_interrupted, answer) = {
            let mut state = self.lock();
            let was_interrupted = state.interrupted();
            let was_working = state.inference.is_some();
            state.aborted(turn_id);
            (
                !was_interrupted && state.interrupted() && !state.requests.is_empty(),
                state.answer_changed(was_working),
            )
        };
        if let Some(answer) = answer {
            session.conversation.reasoning(answer).await;
        }
        if newly_interrupted {
            session.conversation.refresh_instructions().await;
        }
    }

    async fn start(&self, session: &Arc<Session>, turn_id: String) {
        // One turn runs at a time: reasoning that starts while voice's tool calls run in a turn
        // they started runs in that turn and ends it.
        let adopted = session.adopt_voice_turn().await;
        let (turn_id, task) = match adopted {
            Some(adopted) => {
                self.lock().adopt(&turn_id, &adopted);
                (adopted, RegularTask::in_started_turn())
            }
            None => (turn_id, RegularTask::new()),
        };
        let turn_context = match session
            .new_turn_with_sub_id(
                turn_id.clone(),
                SessionSettingsUpdate::default(),
                NewTurnContextOptions::default(),
            )
            .await
        {
            Ok((turn_context, _)) => turn_context,
            Err(err) => {
                warn!(%err, "failed to start reasoning for voice's hand-over");
                session.release_voice_turn(&turn_id).await;
                self.turn_aborted(session, &turn_id).await;
                return;
            }
        };
        turn_context
            .turn_metadata_state
            .set_turn_trigger(REALTIME_TURN_TRIGGER.to_string());
        session.conversation.hand_screens_to(&turn_id);
        // The request is already in the conversation: the turn starts without a new message.
        session.spawn_task(turn_context, Vec::new(), task).await;
    }
}

#[cfg(test)]
#[path = "reasoning_delegation_tests.rs"]
mod tests;
