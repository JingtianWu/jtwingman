//! How a background agent's task ends: completed only when verified, needing the user's input,
//! or failed safely, with a message for the user.

use std::collections::BTreeMap;

use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use crate::tools::thinking_modes::WorkerProfile;

/// What a `computer_use` task reads when it reports a failure with its last action unseen.
pub(crate) const LOOK_BEFORE_FAILING: &str = "Your last action may have taken effect, and you \
     have not looked since, so this failure was not reported. Look at the app's window once with \
     get_window_state. If the action worked, go on with the task; if it did not, report the \
     failure then.";

/// How a task ended, as its agent states it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkerState {
    Completed,
    NeedsInput,
    Failed,
}

/// A task's result as its agent states it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkerResult {
    pub(crate) state: WorkerState,
    pub(crate) message: String,
}

impl WorkerResult {
    /// The result a call's arguments state; the message must say something.
    pub(crate) fn parse(arguments: &str) -> Result<Self, FunctionCallError> {
        let mut result: Self = parse_arguments(arguments)?;
        result.message = result.message.trim().to_string();
        if result.message.is_empty() {
            return Err(invalid_arguments("message must not be empty"));
        }
        Ok(result)
    }

    /// The result a call of `profile`'s result tool states: a briefing, which runs unattended,
    /// only completes or fails.
    pub(crate) fn parse_for(
        arguments: &str,
        profile: WorkerProfile,
    ) -> Result<Self, FunctionCallError> {
        let result = Self::parse(arguments)?;
        if profile == WorkerProfile::Briefing && result.state == WorkerState::NeedsInput {
            return Err(invalid_arguments(
                "a briefing runs unattended: state is completed or failed",
            ));
        }
        Ok(result)
    }
}

pub(crate) struct WorkerResultHandler {
    profile: WorkerProfile,
}

impl WorkerResultHandler {
    pub(crate) fn new(profile: WorkerProfile) -> Self {
        Self { profile }
    }
}

impl ToolExecutor<ToolInvocation> for WorkerResultHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.profile.result_tool())
    }

    fn spec(&self) -> ToolSpec {
        let (states, description) = match self.profile {
            WorkerProfile::ComputerUse | WorkerProfile::BrowserUse => (
                vec![json!("completed"), json!("needs_input"), json!("failed")],
                "Finish the task with a verified completion, a user handoff, or a safe failure.",
            ),
            WorkerProfile::Briefing => (
                vec![json!("completed"), json!("failed")],
                "Finish with the briefing as the message, or a failure that says what failed.",
            ),
            WorkerProfile::PdfForm => (
                vec![json!("completed"), json!("needs_input"), json!("failed")],
                "Finish with the filled copy read back for the user to review, a question for \
                 the values the user has not given, or a failure that says what failed.",
            ),
        };
        let properties = BTreeMap::from([
            ("state".to_string(), JsonSchema::string_enum(states, None)),
            ("message".to_string(), JsonSchema::string(None)),
        ]);
        ToolSpec::Function(FunctionTool {
            name: self.profile.result_tool().to_string(),
            description: description.to_string(),
            strict: false,
            deferred: false,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["state".to_string(), "message".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(invalid_arguments("expected function arguments"));
            };
            let result = WorkerResult::parse_for(arguments, self.profile)?;
            if self.profile == WorkerProfile::ComputerUse
                && result.state == WorkerState::Failed
                && invocation.session.ask_worker_to_look_before_failing().await
            {
                return Err(FunctionCallError::RespondToModel(
                    LOOK_BEFORE_FAILING.to_string(),
                ));
            }
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                "{}".to_string(),
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for WorkerResultHandler {}

#[cfg(test)]
#[path = "worker_result_tests.rs"]
mod tests;
