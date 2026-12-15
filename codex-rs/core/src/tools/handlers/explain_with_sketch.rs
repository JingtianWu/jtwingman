//! `explain_with_sketch`: slow thinking answers by explaining aloud while JT draws. The call is
//! checked here and kept for its turn, whose end has voice speak it: the sentences are the answer.

use codex_sketch::Sketch;
use codex_sketch::TOOL_NAME;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub struct ExplainWithSketchHandler;

impl ToolExecutor<ToolInvocation> for ExplainWithSketchHandler {
    // The chat shows the explanation's words as JT's answer, not its drawing commands.
    fn shows_own_item(&self) -> bool {
        true
    }

    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(codex_sketch::tool())
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolInvocation {
                session,
                turn,
                payload,
                ..
            } = invocation;
            let ToolPayload::Function { arguments } = payload else {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{TOOL_NAME} handler received unsupported payload"
                )));
            };
            // The drawing follows the voice: with nothing spoken there is nothing to draw to.
            if !session.reasoning_delegation.owns_turn(&turn.sub_id)
                || session.conversation.running_state().await.is_none()
            {
                return Err(FunctionCallError::RespondToModel(
                    "Voice is not speaking this answer, so it cannot be drawn. Explain in words."
                        .to_string(),
                ));
            }
            let sketch = Sketch::parse(&arguments, &session.conversation.sketch_board())
                .map_err(invalid_arguments)?;
            let result = sketch.result();
            turn.extension_data.insert(sketch);
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                result,
                /*success*/ Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for ExplainWithSketchHandler {}
