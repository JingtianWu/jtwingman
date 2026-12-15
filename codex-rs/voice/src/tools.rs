//! Tools JT gives every voice model. Adapters turn their calls into neutral events.

use codex_protocol::json_schema::JsonSchema;
use codex_protocol::tool_spec::FunctionTool;

/// The model calls it to say nothing; its calls arrive as [`crate::VoiceEvent::Silence`].
pub const REMAIN_SILENT_TOOL_NAME: &str = "remain_silent";

const REMAIN_SILENT_DESCRIPTION: &str = "Call this when the best response is to say nothing. Use it instead of speaking after hidden system/control messages or whenever acknowledging aloud would be distracting. This tool has no user-visible effect.";

/// The model calls it to switch JT from fast to slow thinking on the user's request. It takes no
/// arguments: slow thinking reads the conversation. Its calls arrive as
/// [`crate::VoiceEvent::ToolCall`].
pub const THINK_DEEPER_TOOL_NAME: &str = "think_deeper";

const THINK_DEEPER_DESCRIPTION: &str = "Think more deeply about the user's request. Use this as the default action: for any action or task, and whenever you cannot clearly do the request yourself. Never refuse a request or say you cannot do it; think deeper instead. Thinking reads the whole conversation, so pass nothing and do not restate the request. Its answer is spoken to the user word for word. If thinking is already under way, call this again for each new request, addition, or correction so they are considered together. If the user asks to do something next, later, after this, or once current work finishes, call this so the work is actually queued instead of merely promising to do it later.";

/// The model calls it to have something done: the same hand-over as [`THINK_DEEPER_TOOL_NAME`].
pub const DELEGATE_TOOL_NAME: &str = "delegate";

const DELEGATE_DESCRIPTION: &str = "Hand the user's request to JT's slow thinking, which reads the whole conversation and starts the background work. Use it when the user wants something done in an app, website, project or file beyond one quick action, as the first call, without opening the page first. It does what think_deeper does, so either one works. It starts no work itself: never say work is under way because you called it.";

/// The model calls it to have something explained: the same hand-over as
/// [`THINK_DEEPER_TOOL_NAME`].
pub const EXPLAIN_WITH_DRAWING_TOOL_NAME: &str = "explain_with_drawing";

const EXPLAIN_WITH_DRAWING_DESCRIPTION: &str = "Explains anything to the user aloud while drawing it on their screen, in 2D or 3D. Use it whenever they ask how or why something works, what an idea, theory or thing is, how fast, far, high or strong something in the physical world must be for something to happen, such as how fast to throw a ball so it never lands, to explain, teach, show, draw, guide or walk them through something, or ask more about a drawing. Use it as the first call, instead of explaining yourself. Say one short sentence first that promises nothing specific, and do not begin the explanation.";

/// Whether the tool `name` exists only to hand the user's request to slow thinking.
pub fn is_hand_over_tool(name: &str) -> bool {
    matches!(
        name,
        THINK_DEEPER_TOOL_NAME | DELEGATE_TOOL_NAME | EXPLAIN_WITH_DRAWING_TOOL_NAME
    )
}

/// Whether a call of the tool `name` by fast thinking's voice hands the user's request to slow
/// thinking, whatever its arguments: the hand-over tools, and tools that slow thinking runs
/// instead.
pub fn hands_over(name: &str) -> bool {
    is_hand_over_tool(name)
        || matches!(
            name,
            "browser_action" | "open_file" | "look_at_screen" | "schedule"
        )
}

/// Whether a call of the tool `name` by fast thinking's voice acts at once, when its arguments can
/// be used.
pub fn acts_at_once(name: &str) -> bool {
    matches!(name, "open_app" | "close_window" | "media_control")
}

/// `tool`, which acts at once, as voice gets it: for a request that asks for nothing more.
pub fn for_whole_request(tool: FunctionTool) -> FunctionTool {
    FunctionTool {
        description: format!(
            "{} Use it only when this single action is the user's entire request. If they ask for anything else too, call `delegate` for the whole request instead.",
            tool.description
        ),
        ..tool
    }
}

/// `tool` as voice gets it when a call of it only hands the request over: one optional text field,
/// which is never read.
pub fn with_hand_over_form(tool: FunctionTool) -> FunctionTool {
    FunctionTool {
        parameters: hand_over_form(
            "request",
            "Optional: the request in a few words. JT goes by the conversation.",
        ),
        ..tool
    }
}

/// The model calls it to end the turn without speaking when the latest audio needs no reply.
pub const WAIT_FOR_USER_TOOL_NAME: &str = "wait_for_user";

const WAIT_FOR_USER_DESCRIPTION: &str = "Call this when the latest audio does not need a spoken response, such as silence, background noise, hold music, TV audio, side conversation, or speech not addressed to you. This tool helps end the turn without a spoken reply.";

pub fn wait_for_user_tool() -> FunctionTool {
    argument_free_tool(WAIT_FOR_USER_TOOL_NAME, WAIT_FOR_USER_DESCRIPTION)
}

pub fn remain_silent_tool() -> FunctionTool {
    argument_free_tool(REMAIN_SILENT_TOOL_NAME, REMAIN_SILENT_DESCRIPTION)
}

pub fn think_deeper_tool() -> FunctionTool {
    argument_free_tool(THINK_DEEPER_TOOL_NAME, THINK_DEEPER_DESCRIPTION)
}

pub fn delegate_tool() -> FunctionTool {
    hand_over_tool(
        DELEGATE_TOOL_NAME,
        DELEGATE_DESCRIPTION,
        "task",
        "Optional: the request in a few words. Slow thinking goes by the conversation.",
    )
}

pub fn explain_with_drawing_tool() -> FunctionTool {
    hand_over_tool(
        EXPLAIN_WITH_DRAWING_TOOL_NAME,
        EXPLAIN_WITH_DRAWING_DESCRIPTION,
        "topic",
        "Optional: what to explain, in a few words. The explanation goes by the conversation.",
    )
}

/// A hand-over with one optional text field, which is never read.
fn hand_over_tool(
    name: &str,
    description: &str,
    field: &str,
    field_description: &str,
) -> FunctionTool {
    FunctionTool {
        parameters: hand_over_form(field, field_description),
        ..argument_free_tool(name, description)
    }
}

fn hand_over_form(field: &str, description: &str) -> JsonSchema {
    JsonSchema::object(
        std::collections::BTreeMap::from([(
            field.to_string(),
            JsonSchema::string(Some(description.to_string())),
        )]),
        /*required*/ None,
        /*additional_properties*/ None,
    )
}

fn argument_free_tool(name: &str, description: &str) -> FunctionTool {
    FunctionTool {
        name: name.to_string(),
        description: description.to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            Default::default(),
            /*required*/ None,
            Some(false.into()),
        ),
        output_schema: None,
    }
}
