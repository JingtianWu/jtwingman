//! The prompt of each step of JT's thinking modes: an objective, the tools the step offers
//! with their guidance, and the step's rules. Fast thinking's session prompt holds what every
//! step shares.

macro_rules! section {
    ($name:literal) => {
        include_str!(concat!("../templates/steps/", $name, ".md")).trim_end()
    };
}

/// Which mode thinks the step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Slow,
}

/// What the step is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The first step of a request.
    Routing,
    /// The first step of a request while something waits for the user's approval or answer:
    /// the user may be answering it.
    Confirmation,
    /// The step after the user's answer to what waited was resolved, for the rest of the same
    /// request.
    PostConfirmation,
    /// A step after a tool's result.
    Continuation,
    /// Calling a tool again after its arguments could not be used.
    Correction,
    /// Telling the user how things stand, calling no tools.
    Report { limit_reached: bool },
}

/// Tools whose guidance a step carries when it offers them. Where fast thinking's
/// call only hands the request over, the tool's guidance is slow thinking's alone.
fn tool_guidance(mode: Mode, tool: &str) -> Option<&'static str> {
    match (mode, tool) {
        (Mode::Fast, "think_deeper") => Some(section!("tool_think_deeper")),
        (Mode::Fast, "manage_delegation") => Some(section!("tool_manage_delegation_fast")),
        (Mode::Slow, "manage_delegation") => Some(section!("tool_manage_delegation")),
        (Mode::Fast, "delegate") => Some(section!("tool_delegate_fast")),
        (Mode::Fast, "explain_with_drawing") => Some(section!("tool_explain_with_drawing")),
        (Mode::Slow, "delegate") => Some(section!("tool_delegate")),
        (Mode::Slow, "schedule") => Some(section!("tool_schedule")),
        (_, "open_app") => Some(section!("tool_open_app")),
        (_, "close_window") => Some(section!("tool_close_window")),
        (Mode::Slow, "browser_action") => Some(section!("tool_browser_action")),
        (Mode::Slow, "open_file") => Some(section!("tool_open_file")),
        (_, "media_control") => Some(section!("tool_media_control")),
        (Mode::Slow, "run_shortcut") => Some(section!("tool_run_shortcut")),
        (Mode::Slow, "explain_with_sketch") => Some(section!("tool_explain_with_sketch")),
        (Mode::Slow, "reminders") => Some(section!("tool_reminders")),
        (Mode::Slow, "notes") => Some(section!("tool_notes")),
        _ => None,
    }
}

/// The step's prompt for a step offering `tools`, named as the model sees them.
pub fn step_prompt(mode: Mode, step: Step, tools: &[&str]) -> String {
    let fast = mode == Mode::Fast;
    let guidance = tools
        .iter()
        .filter_map(|tool| tool_guidance(mode, tool))
        .collect::<Vec<_>>();
    let waits = tools.contains(&"wait_for_user");
    let mut sections: Vec<&str> = Vec::new();
    match step {
        Step::Routing | Step::Confirmation | Step::PostConfirmation | Step::Continuation => {
            sections.push(if step == Step::Continuation {
                section!("objective_continuation")
            } else {
                section!("objective_routing")
            });
            sections.push(if fast {
                section!("reasoning_fast")
            } else {
                section!("reasoning_slow")
            });
            if !fast {
                sections.push(section!("verbosity"));
            }
            sections.push(section!("tools_heading"));
            // Fast thinking gets its own Running Work heading with each reply's snapshot.
            if !fast {
                sections.push(section!("running_work_slow"));
            }
            sections.push(if fast {
                section!("routing_fast")
            } else {
                section!("routing_slow")
            });
            sections.extend(guidance);
            if fast && waits {
                sections.push(section!("wait_for_user"));
            }
            if fast {
                sections.push(section!("unclear_audio"));
            }
            // The confirmation step answers without a preamble.
            sections.push(if fast && step != Step::Confirmation {
                section!("preambles_enabled")
            } else {
                section!("preambles_disabled")
            });
            sections.push(section!("general_rules"));
            match step {
                Step::Continuation => sections.push(section!("continuation_rules")),
                Step::Confirmation => sections.push(section!("pending_confirmation")),
                Step::PostConfirmation => sections.push(section!("post_confirmation_rules")),
                Step::Routing | Step::Correction | Step::Report { .. } => {}
            }
        }
        Step::Correction => {
            sections.push(section!("objective_correction"));
            sections.push(section!("tools_heading"));
            // The tool is already chosen. Keep its purpose, without routing advice that
            // could select another tool or ask for a second preamble.
            sections.extend(guidance.into_iter().map(|section| {
                section
                    .split_once("\n\n### When to use\n")
                    .map_or(section, |(purpose, _)| purpose)
            }));
            sections.push(section!("tool_failures"));
            sections.push(section!("preambles_disabled"));
        }
        Step::Report { limit_reached } => {
            sections.push(section!("objective_report"));
            if !fast {
                sections.push(section!("verbosity"));
            }
            sections.push(section!("preambles_disabled"));
            sections.push(section!("result_rules"));
            if limit_reached {
                sections.push(section!("cap_note"));
            }
        }
    }
    if !fast {
        sections.push(section!("safety"));
    }
    sections.join("\n\n")
}

/// The rule for a reply to the user that also gives news they have not heard.
pub fn merge_with_user() -> &'static str {
    section!("merge_with_user")
}

/// The rule for a report of background news that newer items followed in the context, so voice
/// may already have told it; `call_ids` name the news's results.
pub fn news_maybe_told(call_ids: &[String]) -> String {
    section!("news_maybe_told").replace("{call_ids}", &call_ids.join(", "))
}

/// The heading of the running-work block each fast reply carries.
pub fn running_work_heading() -> &'static str {
    section!("running_work")
}

/// What every step of fast thinking shares, after JT's identity in its session prompt.
pub fn fast_session_sections() -> String {
    [section!("verbosity"), section!("safety")].join("\n\n")
}

#[cfg(test)]
#[path = "steps_tests.rs"]
mod tests;
