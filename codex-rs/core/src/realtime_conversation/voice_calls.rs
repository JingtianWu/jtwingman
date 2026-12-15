//! What each call of the voice model does. The tools in [`ACTS_DIRECTLY`] run at once; whatever
//! else it calls to get something done goes to slow thinking, which reads the conversation and does
//! the work, and so does a direct call whose arguments cannot be used. Such a call becomes the one
//! hand-over call before JT admits, records or runs it, so nothing voice chose runs and nothing it
//! wrote is read; slow thinking is told only which tool voice reached for.

use codex_protocol::protocol::RealtimeFunctionCall;
use serde_json::Value;
use serde_json::json;

use crate::executor_notices::RunningWork;
use crate::executor_notices::unfinished;
use crate::tools::handlers::MANAGE_DELEGATION_TOOL_NAME;
use crate::tools::handlers::RESOLVE_REQUEST_TOOL_NAME;

/// The only tools fast thinking's voice runs itself; every other call of its is a hand-over.
/// `action_is_usable` checks the arguments of opening an app, closing a window and controlling
/// media first. Of managing background work, `manage_arguments` lets only checking, stopping,
/// pausing and resuming through. The answer to a waiting request is guarded by its own checks,
/// which need the user's words of this very turn.
const ACTS_DIRECTLY: &[&str] = &[
    codex_voice::REMAIN_SILENT_TOOL_NAME,
    codex_voice::WAIT_FOR_USER_TOOL_NAME,
    "clock__curr_time",
    "open_app",
    "close_window",
    "media_control",
    MANAGE_DELEGATION_TOOL_NAME,
    RESOLVE_REQUEST_TOOL_NAME,
];

/// Which of voice's tools a mode hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VoiceMode {
    /// Fast thinking: everything but [`ACTS_DIRECTLY`].
    FastThinking,
    /// The full tool set, without steps: only the hand-over tools themselves.
    FullToolSet,
}

/// Makes `call` the call JT runs for it, with `work` the conversation's background work.
pub(super) fn resolve(
    call: &mut RealtimeFunctionCall,
    mode: VoiceMode,
    work: Option<&RunningWork>,
) {
    let direct = match mode {
        VoiceMode::FastThinking => ACTS_DIRECTLY.contains(&call.name.as_str()),
        VoiceMode::FullToolSet => !codex_voice::is_hand_over_tool(&call.name),
    };
    let arguments = if !direct {
        None
    } else if call.name == MANAGE_DELEGATION_TOOL_NAME {
        manage_arguments(&call.arguments, work)
    } else if call.name == RESOLVE_REQUEST_TOOL_NAME && keeps_a_schedule(&call.arguments) {
        None
    } else if mode == VoiceMode::FastThinking
        && codex_voice::acts_at_once(&call.name)
        && !action_is_usable(&call.name, &call.arguments)
    {
        None
    } else {
        return;
    };
    match arguments {
        Some(arguments) => call.arguments = arguments.to_string(),
        None => {
            tracing::info!("voice's call to {} goes to slow thinking", call.name);
            call.arguments = match known_tool(&call.name) {
                Some(tool) => json!({ REACHED_FOR: tool }).to_string(),
                None => "{}".to_string(),
            };
            call.name = codex_voice::THINK_DEEPER_TOOL_NAME.to_string();
        }
    }
}

/// The argument JT gives the hand-over call: the tool voice called instead of `think_deeper`.
const REACHED_FOR: &str = "voice_tool";

/// What slow thinking is told of a hand-over call JT recorded with `arguments`.
pub(crate) fn hand_over_note(arguments: &str) -> Option<String> {
    let arguments = serde_json::from_str::<Value>(arguments).ok()?;
    let tool = known_tool(arguments[REACHED_FOR].as_str()?)?;
    Some(if tool == codex_voice::EXPLAIN_WITH_DRAWING_TOOL_NAME {
        "Voice handed this over as something to explain with a drawing.".to_string()
    } else {
        format!("Voice reached for {tool}. Nothing has been done yet.")
    })
}

/// `name` when it is a tool of voice's worth telling slow thinking about; a name the model made
/// up is not repeated.
fn known_tool(name: &str) -> Option<&str> {
    (name != codex_voice::THINK_DEEPER_TOOL_NAME
        && (codex_voice::hands_over(name)
            || codex_voice::acts_at_once(name)
            || [MANAGE_DELEGATION_TOOL_NAME, RESOLVE_REQUEST_TOOL_NAME].contains(&name)))
    .then_some(name)
}

/// Whether a call that acts at once names what it acts on. The tool checks the rest itself.
fn action_is_usable(name: &str, written: &str) -> bool {
    let required = if name == "media_control" {
        "action"
    } else {
        "bundle_id"
    };
    serde_json::from_str::<Value>(written).is_ok_and(|written| {
        written[required]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
    })
}

/// Whether a `resolve_request` call agrees to a proposed schedule, which slow thinking keeps with
/// `schedule`, under its own check that the user agreed.
fn keeps_a_schedule(written: &str) -> bool {
    serde_json::from_str::<Value>(written).is_ok_and(|written| {
        written["proposal_id"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty())
            && written["decision"] != "reject"
    })
}

/// The arguments of a `manage_delegation` call that acts at once, without any field it does not
/// take; none when the call is slow thinking's.
fn manage_arguments(written: &str, work: Option<&RunningWork>) -> Option<Value> {
    let written = serde_json::from_str::<Value>(written).ok()?;
    let id = written["delegation_id"].as_str();
    match written["action"].as_str()? {
        "status" => match id {
            None => Some(json!({ "action": "status" })),
            Some(id) => work?
                .manager
                .get(id)
                .is_ok()
                .then(|| json!({ "action": "status", "delegation_id": id })),
        },
        "stop" => stop_target(id, work?).map(|id| json!({ "action": "stop", "delegation_id": id })),
        action @ ("pause_everything" | "resume_everything") => Some(json!({ "action": action })),
        _ => None,
    }
}

/// The task a `stop` naming `id` means: that one while it is unfinished, or, when no task has
/// that id, the only one running. Anything else is not guessed.
fn stop_target(id: Option<&str>, work: &RunningWork) -> Option<String> {
    let records = work.manager.list().ok()?;
    if let Some(named) = records.iter().find(|record| Some(record.id.as_str()) == id) {
        return unfinished(named).then(|| named.id.clone());
    }
    let mut tasks = records.iter().filter(|record| {
        record.conversation_id.as_deref() == Some(work.conversation.as_str())
            && unfinished(record)
            // A coding agent's own task stops with it.
            && !records.iter().any(|caller| {
                Some(caller.id.as_str()) == record.parent_id.as_deref() && unfinished(caller)
            })
    });
    let only = tasks.next()?;
    (tasks.next().is_none() && only.status.is_working()).then(|| only.id.clone())
}
