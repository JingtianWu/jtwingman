use std::borrow::Cow;

use codex_protocol::tool_call::SearchToolCallParams;
use codex_protocol::tool_call::ToolKind;

/// Canonical payload shapes accepted by model-visible tool runtimes.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolPayload {
    Function { arguments: String },
    ToolSearch { arguments: SearchToolCallParams },
    Freeform { input: String },
}

impl ToolPayload {
    /// How the tool took this input.
    pub fn kind(&self) -> ToolKind {
        match self {
            ToolPayload::Function { .. } => ToolKind::Function,
            ToolPayload::ToolSearch { .. } => ToolKind::Search,
            ToolPayload::Freeform { .. } => ToolKind::Freeform,
        }
    }

    pub fn log_payload(&self) -> Cow<'_, str> {
        match self {
            ToolPayload::Function { arguments } => Cow::Borrowed(arguments),
            ToolPayload::ToolSearch { arguments } => Cow::Owned(arguments.query.clone()),
            ToolPayload::Freeform { input } => Cow::Borrowed(input),
        }
    }
}
