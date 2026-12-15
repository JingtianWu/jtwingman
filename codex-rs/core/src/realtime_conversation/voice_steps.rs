//! Fast thinking's steps on a voice connection: what each reply JT asks for may do, which of the
//! reply's calls may run, and whether another reply follows its calls.

use codex_tools::ToolName;
use std::collections::HashMap;

use crate::session::thinking_steps::StepKind;
use crate::session::thinking_steps::StepOutcome;
use crate::session::thinking_steps::ThinkingSteps;
use crate::session::thinking_steps::ToolEnd;

/// Why a call to the tool that resolves what waits for the user was not run outside the
/// confirmation step, the only step that offers it.
pub(crate) const RESOLVE_OUTSIDE_CONFIRMATION: &str =
    "Only the confirmation step can resolve a request, so this call was not run.";

/// Whether a call of the current reply may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admission {
    Run,
    /// It does not run; its result says why.
    Refuse(String),
}

/// What a call that ran and succeeded did to the input its reply was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settles {
    /// A wait answered it silently.
    Waited(u64),
    /// It went to slow thinking, whose turn now answers it.
    HandedOver(u64),
}

#[derive(Debug)]
enum Call {
    Ran {
        tool: ToolName,
        call_id: String,
        end: Option<ToolEnd>,
    },
    Refused,
}

#[derive(Debug)]
pub(crate) struct VoiceSteps {
    steps: ThinkingSteps,
    input_generation: Option<u64>,
    /// The current reply's calls, in the order they arrived.
    calls: Vec<Call>,
    /// A lost connection's reply can still need a continuation when its tools finish.
    interrupted_reply: Vec<Call>,
    /// Admitted waits and hand-overs may finish after their reply or connection ended.
    pending_settlements: HashMap<String, Settles>,
    /// The current reply spoke before calling.
    spoke: bool,
    /// The current reply only speaks given words, such as slow thinking's answer: it offers no
    /// tools, whatever the step's calls so far.
    speaks_given_words: bool,
    /// The current reply is a confirmation step, which offers the tool that resolves what waits
    /// for the user.
    confirming: bool,
}

impl VoiceSteps {
    pub(crate) fn new() -> Self {
        Self {
            steps: ThinkingSteps::new(),
            input_generation: None,
            calls: Vec::new(),
            interrupted_reply: Vec::new(),
            pending_settlements: HashMap::new(),
            spoke: false,
            speaks_given_words: false,
            confirming: false,
        }
    }

    pub(crate) fn kind(&self) -> &StepKind {
        self.steps.kind()
    }

    pub(crate) fn prompt_step(&self) -> codex_prompts::steps::Step {
        self.steps.prompt_step()
    }

    /// New input from the user: a new request, with steps of its own.
    pub(crate) fn new_input(&mut self, generation: u64) {
        // Asking again after reconnecting continues the same turn and its limits.
        if self.input_generation != Some(generation) {
            self.steps = ThinkingSteps::new();
            self.input_generation = Some(generation);
            self.begin_reply();
        }
    }

    /// Background work's news: a report that calls no tools tells the user.
    pub(crate) fn report_work(&mut self, generation: u64) {
        if self.input_generation != Some(generation) {
            self.steps = ThinkingSteps::report();
            self.input_generation = Some(generation);
            self.begin_reply();
        }
    }

    /// JT asks for a reply: its calls start over.
    pub(crate) fn begin_reply(&mut self) {
        self.calls.clear();
        self.interrupted_reply.clear();
        self.spoke = false;
        self.speaks_given_words = false;
        self.confirming = false;
    }

    /// JT asks for the current reply as a confirmation step: it may resolve what waits for the
    /// user.
    pub(crate) fn confirm(&mut self) {
        self.confirming = true;
    }

    /// JT asks for a reply that speaks given words and calls nothing; the step's own replies
    /// begin anew with `begin_reply`.
    pub(crate) fn speak_given_words(&mut self) {
        self.speaks_given_words = true;
    }

    /// The new connection admits calls afresh, keeping the old reply's pending outcome for
    /// a tool continuation. Asking for a new reply instead discards that outcome.
    pub(crate) fn begin_connection(&mut self) {
        if !self.calls.is_empty() {
            self.interrupted_reply = std::mem::take(&mut self.calls);
        }
        self.spoke = false;
    }

    /// The current reply said something aloud.
    pub(crate) fn spoke(&mut self) {
        self.spoke = true;
    }

    /// A call of the current reply arrived.
    pub(crate) fn admit(&mut self, name: &str, call_id: &str) -> Admission {
        let tool = ToolName::plain(name);
        // Waiting for the user and speaking in one reply contradict each other.
        let refusal = if self.speaks_given_words {
            Some(
                "This reply speaks given words and calls no tools, so this call was not run."
                    .to_string(),
            )
        } else if self.spoke && name == codex_voice::WAIT_FOR_USER_TOOL_NAME {
            Some(
                "wait_for_user ends a turn without speaking, so after speech it was not run."
                    .to_string(),
            )
        } else if name == crate::tools::handlers::RESOLVE_REQUEST_TOOL_NAME
            && !self.confirming
            && self.steps.kind() != &StepKind::Correct(tool.clone())
        {
            Some(RESOLVE_OUTSIDE_CONFIRMATION.to_string())
        } else {
            self.steps.kind().refusal(&tool, self.calls.len())
        };
        match refusal {
            Some(refusal) => {
                self.calls.push(Call::Refused);
                Admission::Refuse(refusal)
            }
            None => {
                if let Some(generation) = self.input_generation {
                    let settles = match name {
                        codex_voice::WAIT_FOR_USER_TOOL_NAME => Some(Settles::Waited(generation)),
                        codex_voice::THINK_DEEPER_TOOL_NAME => {
                            Some(Settles::HandedOver(generation))
                        }
                        _ => None,
                    };
                    if let Some(settles) = settles {
                        self.pending_settlements
                            .insert(call_id.to_string(), settles);
                    }
                }
                self.calls.push(Call::Ran {
                    tool,
                    call_id: call_id.to_string(),
                    end: None,
                });
                Admission::Run
            }
        }
    }

    /// How a call that ran ended; returns what a successful wait or hand-over did to its input.
    pub(crate) fn finished(&mut self, call_id: &str, ended: ToolEnd) -> Option<Settles> {
        for call in self.calls.iter_mut().chain(&mut self.interrupted_reply) {
            if let Call::Ran {
                call_id: id, end, ..
            } = call
                && id == call_id
            {
                *end = Some(ended);
            }
        }
        self.pending_settlements
            .remove(call_id)
            .filter(|_| ended == ToolEnd::Succeeded)
    }

    /// Every call of the reply has answered: moves to the next step; false when the turn ends.
    pub(crate) fn advance(&mut self) -> bool {
        let calls = if self.calls.is_empty() {
            &self.interrupted_reply
        } else {
            &self.calls
        };
        let ran = calls.iter().find_map(|call| match call {
            Call::Ran { tool, end, .. } => Some((tool.clone(), end.unwrap_or(ToolEnd::Succeeded))),
            Call::Refused => None,
        });
        let outcome = match ran {
            Some((tool, end)) => StepOutcome::Ran { tool, end },
            None => StepOutcome::NoToolRan {
                refused: !calls.is_empty(),
            },
        };
        self.begin_reply();
        self.steps.advance(outcome)
    }
}

#[cfg(test)]
#[path = "voice_steps_tests.rs"]
mod tests;
