//! The steps of both thinking modes: each step is one answer or one tool call. A tool that succeeds is followed by at most three more steps, then a report that
//! calls no tools. Accepted background work, a hand-over to slow thinking, waiting for the
//! user and resolving what waited for them end the turn; invalid arguments get one correction.
//! A resolution whose request goes on routes the rest of it.
//!
//! A background agent's task (`computer_use`, `browser_use`) takes its steps by its own policy: up
//! to the steps its caller gives, a failed action returned to the model up to five times in a row,
//! a budget note from three quarters of the steps, and a last step that can only call the result
//! tool.

use codex_tools::ToolName;

/// How many steps may follow a tool before the report.
const MAX_FOLLOW_UP_STEPS: u8 = 3;

/// Tools whose success ends the turn: background work accepted, slow thinking taking the turn
/// over, waiting for the user, what waited for the user resolved, or an answer voice speaks as it
/// is drawn.
const ENDS_TURN: &[&str] = &[
    "delegate",
    "think_deeper",
    "wait_for_user",
    "remain_silent",
    "resolve_request",
    codex_sketch::TOOL_NAME,
];

/// Failed actions in a row a background agent's task gets back before its last step.
const MAX_CONSECUTIVE_FAILURES: u8 = 5;

/// How a turn's steps run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepPolicy {
    /// Fast and slow thinking.
    Thinking,
    /// A background agent's task: `max_steps` steps, the last of which can only call `finish`.
    Worker {
        max_steps: u16,
        finish: &'static str,
    },
}

/// How the tool behind `result` ended.
pub(crate) fn tool_end(result: &codex_protocol::tool_call::ToolResultEntry) -> ToolEnd {
    if result.success != Some(false) {
        return ToolEnd::Succeeded;
    }
    match &result.output {
        codex_protocol::tool_call::ToolOutput::Text(text)
            if text.starts_with(crate::tools::handlers::INVALID_ARGUMENTS) =>
        {
            ToolEnd::InvalidArguments
        }
        _ => ToolEnd::Failed,
    }
}

/// What a step may do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StepKind {
    /// Answer, or call one of the mode's tools.
    Act,
    /// Answer, or call this tool once more with corrected arguments.
    Correct(ToolName),
    /// Tell the user how things stand, calling no tools.
    Report { limit_reached: bool },
    /// A background agent's last step: only its result tool may be called.
    Finish(ToolName),
}

impl StepKind {
    /// Why a call this step does not allow was not run; `earlier_calls` counts the reply's
    /// earlier calls.
    pub(crate) fn refusal(&self, tool_name: &ToolName, earlier_calls: usize) -> Option<String> {
        match self {
            Self::Report { .. } => Some(
                "This step tells the user how things stand and calls no tools, so this call \
                 was not run."
                    .to_string(),
            ),
            _ if earlier_calls > 0 => {
                Some("Each step makes at most one tool call, so this call was not run.".to_string())
            }
            Self::Finish(allowed)
                if allowed.clone().with_default_namespace()
                    != tool_name.clone().with_default_namespace() =>
            {
                Some(format!(
                    "This is the task's last step: only {} can be called, so this call was not run.",
                    allowed.name
                ))
            }
            Self::Correct(allowed) if allowed != tool_name => Some(format!(
                "This step can only correct the call to {}, so this call was not run.",
                allowed.name
            )),
            Self::Act | Self::Correct(_) | Self::Finish(_) => None,
        }
    }

    /// The developer note the step's request carries, if any.
    pub(crate) fn note(&self) -> Option<&'static str> {
        match self {
            Self::Report {
                limit_reached: true,
            } => Some(
                "This turn has reached its limit of steps, so this reply calls no tools. Tell \
                 the user what is done and what is still not done, and never present \
                 unfinished work as finished.",
            ),
            Self::Report {
                limit_reached: false,
            } => Some("This reply tells the user how things stand and calls no tools."),
            Self::Act | Self::Correct(_) | Self::Finish(_) => None,
        }
    }
}

/// How the tool a step ran ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolEnd {
    Succeeded,
    /// It resolved what waited for the user, and the same request asks for more.
    SucceededWithFurtherRequest,
    InvalidArguments,
    Failed,
}

/// What a step did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StepOutcome {
    /// It made no call that ran: an answer, nothing, or only refused calls.
    NoToolRan { refused: bool },
    /// It ran one tool.
    Ran { tool: ToolName, end: ToolEnd },
}

/// A turn's steps.
#[derive(Debug)]
pub(crate) struct ThinkingSteps {
    policy: StepPolicy,
    kind: StepKind,
    follow_ups: u8,
    correction_attempted: bool,
    report_retried: bool,
    /// Steps taken so far, by a background agent's task.
    taken: u16,
    /// Failed actions in a row, by a background agent's task.
    failures: u8,
    /// The step routes the rest of a request whose confirmation was just resolved.
    post_confirmation: bool,
}

impl ThinkingSteps {
    pub(crate) fn new() -> Self {
        Self::with_policy(StepPolicy::Thinking)
    }

    pub(crate) fn with_policy(policy: StepPolicy) -> Self {
        Self::continuing(policy, /*taken*/ 0)
    }

    /// A background agent's task that has already taken `taken` steps in earlier turns.
    pub(crate) fn continuing(policy: StepPolicy, taken: u16) -> Self {
        let mut steps = Self {
            policy,
            kind: StepKind::Act,
            follow_ups: 0,
            correction_attempted: false,
            report_retried: false,
            taken,
            failures: 0,
            post_confirmation: false,
        };
        if let StepPolicy::Worker { max_steps, finish } = policy
            && taken.saturating_add(1) >= max_steps
        {
            steps.kind = StepKind::Finish(ToolName::plain(finish));
        }
        steps
    }

    /// A background agent's call that took `steps` of its steps, as a driver batch does: the
    /// steps beyond the one the call's step counts.
    pub(crate) fn count_batch(&mut self, steps: u16) {
        if matches!(self.policy, StepPolicy::Worker { .. }) {
            self.taken = self.taken.saturating_add(steps.saturating_sub(1));
        }
    }

    /// Steps taken so far, by a background agent's task.
    pub(crate) fn taken(&self) -> u16 {
        self.taken
    }

    pub(crate) fn policy(&self) -> StepPolicy {
        self.policy
    }

    /// The note a background agent's step carries: from three quarters of its steps, how many
    /// are left; on its last step, that only the result tool remains.
    pub(crate) fn budget_note(&self) -> Option<String> {
        let StepPolicy::Worker { max_steps, finish } = self.policy else {
            return None;
        };
        match &self.kind {
            StepKind::Finish(_) => Some(format!(
                "This is the task's last step. Call {finish} now with what is done and what is \
                 not; never present unfinished work as finished."
            )),
            StepKind::Act if (u32::from(self.taken) + 1) * 4 >= u32::from(max_steps) * 3 => {
                Some(format!(
                    "Budget: {} of the task's {max_steps} steps are used. Finish what can be \
                     finished, then call {finish} with what is done and what is not.",
                    self.taken.saturating_add(1)
                ))
            }
            _ => None,
        }
    }

    /// Steps that start with a report, as for background work's news.
    pub(crate) fn report() -> Self {
        Self {
            kind: StepKind::Report {
                limit_reached: false,
            },
            ..Self::new()
        }
    }

    pub(crate) fn kind(&self) -> &StepKind {
        &self.kind
    }

    /// Which per-step prompt the current step takes.
    pub(crate) fn prompt_step(&self) -> codex_prompts::steps::Step {
        use codex_prompts::steps::Step;
        match &self.kind {
            StepKind::Act if self.follow_ups == 0 && self.post_confirmation => {
                Step::PostConfirmation
            }
            StepKind::Act if self.follow_ups == 0 => Step::Routing,
            StepKind::Act => Step::Continuation,
            StepKind::Correct(_) => Step::Correction,
            StepKind::Report { limit_reached } => Step::Report {
                limit_reached: *limit_reached,
            },
            // A last step says what is done, as a report at the limit does.
            StepKind::Finish(_) => Step::Report {
                limit_reached: true,
            },
        }
    }

    /// Moves to the next step after `outcome`; false when the turn ends.
    pub(crate) fn advance(&mut self, outcome: StepOutcome) -> bool {
        if let StepPolicy::Worker { max_steps, finish } = self.policy {
            return self.advance_worker(outcome, max_steps, finish);
        }
        self.post_confirmation = false;
        let next = match (&self.kind, outcome) {
            (_, StepOutcome::NoToolRan { refused: false }) | (StepKind::Finish(_), _) => None,
            (StepKind::Report { limit_reached }, StepOutcome::NoToolRan { refused: true }) => {
                // A refused call in a report gets one more chance to report.
                let again = StepKind::Report {
                    limit_reached: *limit_reached,
                };
                (!std::mem::replace(&mut self.report_retried, true)).then_some(again)
            }
            (StepKind::Correct(_), StepOutcome::NoToolRan { refused: true }) => {
                Some(StepKind::Report {
                    limit_reached: false,
                })
            }
            (StepKind::Act, StepOutcome::NoToolRan { refused: true }) => Some(self.follow_up()),
            (StepKind::Report { .. }, StepOutcome::Ran { .. }) => None,
            (_, StepOutcome::Ran { tool, end }) => match end {
                ToolEnd::Succeeded
                    if tool.is_default_namespace() && ENDS_TURN.contains(&tool.name.as_str()) =>
                {
                    None
                }
                ToolEnd::Succeeded => Some(self.follow_up()),
                // The rest of the request is routed afresh, over the same words.
                ToolEnd::SucceededWithFurtherRequest => {
                    self.post_confirmation = true;
                    Some(StepKind::Act)
                }
                ToolEnd::InvalidArguments if !self.correction_attempted => {
                    self.correction_attempted = true;
                    Some(StepKind::Correct(tool))
                }
                ToolEnd::InvalidArguments | ToolEnd::Failed => Some(StepKind::Report {
                    limit_reached: false,
                }),
            },
        };
        match next {
            Some(kind) => {
                self.kind = kind;
                true
            }
            None => false,
        }
    }

    /// A background agent's task goes on until its result tool succeeds, an answer without a
    /// call, or its last step; failures return to the model until five come in a row.
    fn advance_worker(
        &mut self,
        outcome: StepOutcome,
        max_steps: u16,
        finish: &'static str,
    ) -> bool {
        let last = matches!(self.kind, StepKind::Finish(_));
        self.taken = self.taken.saturating_add(1);
        let ended = match outcome {
            StepOutcome::NoToolRan { refused } => !refused,
            StepOutcome::Ran { tool, end } => {
                if end == ToolEnd::Succeeded {
                    self.failures = 0;
                } else {
                    self.failures = self.failures.saturating_add(1);
                }
                end == ToolEnd::Succeeded && tool.is_default_namespace() && tool.name == finish
            }
        };
        if last {
            return false;
        }
        // Pending steering may keep the turn running after a result or answer. Its next step
        // still uses the budget consumed by this reply.
        self.kind = if self.failures >= MAX_CONSECUTIVE_FAILURES
            || self.taken.saturating_add(1) >= max_steps
        {
            StepKind::Finish(ToolName::plain(finish))
        } else {
            StepKind::Act
        };
        !ended
    }

    fn follow_up(&mut self) -> StepKind {
        if self.follow_ups < MAX_FOLLOW_UP_STEPS {
            self.follow_ups += 1;
            StepKind::Act
        } else {
            StepKind::Report {
                limit_reached: true,
            }
        }
    }
}

#[cfg(test)]
#[path = "thinking_steps_tests.rs"]
mod tests;
