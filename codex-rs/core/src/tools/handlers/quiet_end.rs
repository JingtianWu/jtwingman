//! Slow thinking's way to end its turn with nothing spoken: `remain_silent` and `wait_for_user`,
//! the same tools fast thinking has.

use codex_tools::FunctionTool;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::boxed_tool_output;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

/// Ends the turn quietly; the step rules end the turn after it.
pub struct QuietEndHandler {
    tool: FunctionTool,
}

impl QuietEndHandler {
    pub(crate) fn remain_silent() -> Self {
        Self {
            tool: codex_voice::remain_silent_tool(),
        }
    }

    pub(crate) fn wait_for_user() -> Self {
        Self {
            tool: codex_voice::wait_for_user_tool(),
        }
    }
}

impl ToolExecutor<ToolInvocation> for QuietEndHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.tool.name.as_str())
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(self.tool.clone())
    }

    fn handle<'a>(&'a self, _invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                "{}".to_string(),
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for QuietEndHandler {}
