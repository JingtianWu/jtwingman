//! `delegate`: slow thinking starts background work in an executor (Codex unless another is
//! asked for), which does it in its own session while the conversation goes on. The call returns as soon as the
//! executor has the work; what it does next reaches JT separately.

use std::collections::BTreeMap;
use std::path::PathBuf;

use codex_executor::BROWSER_USE_EXECUTOR_ID;
use codex_executor::CLAUDE_CODE_EXECUTOR_ID;
use codex_executor::CODEX_EXECUTOR_ID;
use codex_executor::COMPUTER_USE_EXECUTOR_ID;
use codex_executor::GEMINI_CLI_EXECUTOR_ID;
use codex_executor::GoalContract;
use codex_executor::PDF_FORM_EXECUTOR_ID;
use codex_executor::Speed;
use codex_executor::Strategy;
use codex_protocol::protocol::validate_thread_goal_objective;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use crate::executors::Work;
use crate::executors::WorkError;
use crate::executors::WorkHost;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const TOOL_NAME: &str = "delegate";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateArgs {
    instruction: String,
    #[serde(default)]
    executor: Option<String>,
    /// The one application a `computer_use` task operates.
    #[serde(default)]
    app: Option<String>,
    /// The Chrome a `browser_use` task works in: JT's own unless `user`.
    #[serde(default)]
    browser: Option<String>,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    strategy: Option<String>,
    /// For a goal: what done means.
    #[serde(default)]
    contract: Option<GoalContract>,
    /// For a goal: the tokens it may spend, only when the user asked for a budget.
    #[serde(default)]
    token_budget: Option<i64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    speed: Option<String>,
}

fn strategy(value: Option<&str>) -> Result<Strategy, FunctionCallError> {
    match value {
        None | Some("execute") => Ok(Strategy::Execute),
        Some("plan") => Ok(Strategy::Plan),
        Some("goal") => Ok(Strategy::Goal),
        Some(other) => Err(invalid_arguments(format!(
            "unknown strategy `{other}`: use execute, plan or goal"
        ))),
    }
}

/// The work's instruction. A goal's is its objective, trimmed, with its completion contract below
/// it as a labelled block, within the length a goal's objective may have.
fn instruction(
    instruction: String,
    strategy: Strategy,
    contract: Option<GoalContract>,
) -> Result<String, FunctionCallError> {
    if strategy != Strategy::Goal {
        if contract.is_some() {
            return Err(invalid_arguments("contract is only for strategy goal"));
        }
        return Ok(instruction);
    }
    goal_objective(&instruction, contract.as_ref())
}

/// A goal's objective as its executor reads it: trimmed and non-empty, with its completion
/// contract below it, within the length a goal's objective may have.
pub(super) fn goal_objective(
    objective: &str,
    contract: Option<&GoalContract>,
) -> Result<String, FunctionCallError> {
    let objective = objective.trim();
    validate_thread_goal_objective(objective).map_err(invalid_arguments)?;
    let objective = crate::executors::with_contract(objective, contract);
    validate_thread_goal_objective(&objective).map_err(invalid_arguments)?;
    Ok(objective)
}

/// A goal's completion contract as a tool takes it: five optional fields.
pub(super) fn contract_schema() -> JsonSchema {
    let optional_string = |description: &str| JsonSchema::string(Some(description.to_string()));
    JsonSchema {
        description: Some(
            "For goal only: what done means, filled from the user's words. Every field is \
             optional."
                .to_string(),
        ),
        ..JsonSchema::object(
            BTreeMap::from([
                (
                    "outcome".to_string(),
                    optional_string("The single end state that must be true when done."),
                ),
                (
                    "verification".to_string(),
                    optional_string(
                        "The specific test, command or artifact that proves the outcome.",
                    ),
                ),
                (
                    "constraints".to_string(),
                    optional_string("What must not change or regress."),
                ),
                (
                    "boundaries".to_string(),
                    optional_string("Which files, folders, tools or systems are in scope."),
                ),
                (
                    "stop_when".to_string(),
                    optional_string(
                        "The condition under which the executor should stop and ask the user \
                         instead of pushing on.",
                    ),
                ),
            ]),
            None,
            Some(false.into()),
        )
    }
}

/// A goal's token budget: none unless one is given, and then positive.
fn token_budget(value: Option<i64>, strategy: Strategy) -> Result<Option<i64>, FunctionCallError> {
    let Some(budget) = value else {
        return Ok(None);
    };
    if strategy != Strategy::Goal {
        return Err(invalid_arguments("token_budget is only for strategy goal"));
    }
    if budget <= 0 {
        return Err(invalid_arguments(
            "goal budgets must be positive when provided",
        ));
    }
    Ok(Some(budget))
}

fn speed(value: Option<&str>) -> Result<Option<Speed>, FunctionCallError> {
    match value {
        None => Ok(None),
        Some("standard") => Ok(Some(Speed::Standard)),
        Some("fast") => Ok(Some(Speed::Fast)),
        Some(other) => Err(invalid_arguments(format!(
            "unknown speed `{other}`: use standard or fast"
        ))),
    }
}

/// The executors `delegate` starts. JT's briefing agent is not among them: it runs only from a
/// schedule, which tells it when it runs.
const EXECUTORS: [&str; 6] = [
    CODEX_EXECUTOR_ID,
    CLAUDE_CODE_EXECUTOR_ID,
    GEMINI_CLI_EXECUTOR_ID,
    COMPUTER_USE_EXECUTOR_ID,
    BROWSER_USE_EXECUTOR_ID,
    PDF_FORM_EXECUTOR_ID,
];

/// The executor a call names, Codex by default; one `delegate` does not offer is refused, though
/// the tool's schema is not strict.
fn delegated_executor(executor: Option<String>) -> Result<String, FunctionCallError> {
    let executor = executor.unwrap_or_else(|| CODEX_EXECUTOR_ID.to_string());
    if !EXECUTORS.contains(&executor.as_str()) {
        return Err(invalid_arguments(format!(
            "unknown executor `{executor}`: use {}",
            EXECUTORS.join(", ")
        )));
    }
    Ok(executor)
}

pub(crate) fn spec() -> ToolSpec {
    let optional_string = |description: &str| JsonSchema::string(Some(description.to_string()));
    let properties = BTreeMap::from([
        (
            "instruction".to_string(),
            JsonSchema::string(Some(
                "What the executor should do, complete enough to act on without this conversation."
                    .to_string(),
            )),
        ),
        (
            "executor".to_string(),
            JsonSchema::string_enum(
                EXECUTORS.iter().map(|executor| json!(executor)).collect(),
                Some(
                    "Who does the work: computer_use operates one Mac app for one bounded \
                     objective; browser_use does one bounded objective on the web in JT's \
                     browser; pdf_form fills a PDF form into a new copy for the user to review, \
                     with the form's path in attachments and in the instruction only the values \
                     the user gave, never invented ones; codex (the default) does other work; \
                     claude for Claude Code or gemini for Gemini CLI only when the user asked \
                     for one."
                        .to_string(),
                ),
            ),
        ),
        (
            "app".to_string(),
            optional_string(
                "For computer_use: the one application the task operates, by name or bundle id.",
            ),
        ),
        (
            "browser".to_string(),
            JsonSchema::string_enum(
                vec![json!("jt"), json!("user")],
                Some(
                    "For browser_use: jt (the default) for JT's own Chrome; user for the user's \
                     own signed-in Chrome, only when the user asked for it."
                        .to_string(),
                ),
            ),
        ),
        (
            "attachments".to_string(),
            JsonSchema::array(
                JsonSchema::string(None),
                Some("Paths of files the work concerns.".to_string()),
            ),
        ),
        (
            "strategy".to_string(),
            JsonSchema::string_enum(
                vec![json!("execute"), json!("plan"), json!("goal")],
                Some(
                    "execute: do the work. plan: plan it first and wait for approval. goal: \
                     keep working toward it on its own until it is met; only when the user \
                     explicitly asks for a lasting objective, never inferred from an ordinary \
                     task."
                        .to_string(),
                ),
            ),
        ),
        ("contract".to_string(), contract_schema()),
        (
            "token_budget".to_string(),
            JsonSchema::integer(Some(
                "For goal only: positive token budget for the goal. Omit unless the user \
                 explicitly asked for one."
                    .to_string(),
            )),
        ),
        (
            "model".to_string(),
            optional_string("The executor's model, only when the user asked for one."),
        ),
        (
            "reasoning_effort".to_string(),
            optional_string("low, medium or high, only when the user asked for one."),
        ),
        (
            "speed".to_string(),
            JsonSchema::string_enum(
                vec![json!("standard"), json!("fast")],
                Some("fast only when the user asked for faster work.".to_string()),
            ),
        ),
    ]);
    ToolSpec::Function(FunctionTool {
        name: TOOL_NAME.to_string(),
        description: "Start new background work in an executor (Codex unless the user asks for \
                      another), which runs it in its own session with its own tools while the \
                      conversation goes on. Returns at once with the work's id; progress, \
                      questions and the result arrive later. Use manage_delegation to check on, \
                      steer, answer or stop it."
            .to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["instruction".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub struct DelegateHandler;

impl ToolExecutor<ToolInvocation> for DelegateHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        spec()
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{TOOL_NAME} handler received unsupported payload"
                )));
            };
            let args: DelegateArgs = parse_arguments(arguments)?;
            if args.instruction.trim().is_empty() {
                return Err(invalid_arguments("instruction must not be empty"));
            }
            let strategy = strategy(args.strategy.as_deref())?;
            let token_budget = token_budget(args.token_budget, strategy)?;
            let instruction = instruction(args.instruction, strategy, args.contract.clone())?;
            let contract = args.contract.filter(|contract| !contract.is_empty());
            let turn = &invocation.turn;
            #[allow(deprecated)]
            let cwd: PathBuf = turn
                .environments
                .local_environment_cwd()
                .unwrap_or_else(|| turn.cwd.clone())
                .into();
            let work = Work {
                executor: delegated_executor(args.executor)?,
                instruction,
                app: args.app,
                browser: args.browser,
                cwd,
                attachments: args.attachments.into_iter().map(PathBuf::from).collect(),
                strategy,
                token_budget,
                contract,
                model: args.model,
                reasoning_effort: args.reasoning_effort,
                speed: speed(args.speed.as_deref())?,
                authority: crate::executors::authority(turn),
                conversation: invocation.session.thread_id,
                call_id: Some(invocation.call_id.clone()),
                call_arguments: arguments.clone(),
            };
            // JT's own background agents work on the conversation's reasoning model.
            let settings = &invocation.step_context.settings;
            let mut config = (*turn.config).clone();
            config.model = Some(settings.model_info.slug.clone());
            config.model_reasoning_effort = settings.reasoning_effort().cloned();
            config.model_reasoning_summary = Some(settings.reasoning_summary);
            config.service_tier = settings.service_tier.clone();
            let host = WorkHost {
                config,
                agent_control: invocation.session.services.agent_control.clone(),
                shell: invocation.session.user_shell(),
                session: Some(invocation.session.clone()),
            };
            let record =
                crate::executors::start(host, work)
                    .await
                    .map_err(|error| match error {
                        WorkError::Invalid(message) => invalid_arguments(message),
                        WorkError::Refused(message) | WorkError::Failed(message) => {
                            FunctionCallError::RespondToModel(message)
                        }
                    })?;
            let text = json!({
                "delegation_id": record.id,
                "executor": record.executor,
                "status": record.status,
                "strategy": record.strategy,
            })
            .to_string();
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                text,
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for DelegateHandler {}

#[cfg(test)]
#[path = "delegate_tests.rs"]
mod tests;
