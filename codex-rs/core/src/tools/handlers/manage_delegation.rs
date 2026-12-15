//! `manage_delegation`: slow thinking checks on, steers, answers and stops the background work
//! it started, and pauses and resumes everything; fast thinking's copy checks on and
//! stops it, and pauses and resumes everything. What fast thinking cannot call right, steering
//! included, goes to slow thinking before it reaches this tool.

use std::collections::BTreeMap;

use codex_executor::ControlAction;
use codex_executor::ControlBy;
use codex_executor::DelegationRecord;
use codex_executor::PendingInteraction;
use codex_executor::SteerOutcome;
use codex_executor::Strategy;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::Value;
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

pub(crate) const TOOL_NAME: &str = "manage_delegation";
/// How many delegations a status without an id lists.
const LISTED: usize = 10;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManageArgs {
    action: String,
    #[serde(default)]
    delegation_id: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    interaction_id: Option<String>,
    #[serde(default)]
    option_id: Option<String>,
    #[serde(default)]
    draft_hash: Option<String>,
}

fn required<'a>(
    value: &'a Option<String>,
    name: &str,
    action: &str,
) -> Result<&'a str, FunctionCallError> {
    value
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| FunctionCallError::RespondToModel(format!("{action} needs {name}")))
}

fn strategy(value: Option<&str>) -> Result<Option<Strategy>, FunctionCallError> {
    match value {
        None => Ok(None),
        Some("execute") => Ok(Some(Strategy::Execute)),
        Some("plan") => Ok(Some(Strategy::Plan)),
        Some("goal") => Ok(Some(Strategy::Goal)),
        Some(other) => Err(invalid_arguments(format!(
            "unknown strategy `{other}`: use execute, plan or goal"
        ))),
    }
}

/// A delegation as reasoning reads it.
fn summary(record: &DelegationRecord) -> Value {
    json!({
        "delegation_id": record.id,
        "executor": record.executor,
        "status": record.status,
        "strategy": record.strategy,
        "instruction": record.instruction,
        "goal": goal(record),
        "last_message": record.last_message,
        "last_stop_reason": record.last_stop_reason,
        "last_error": record.last_error,
        "waiting_for": record.pending.iter().map(waiting_request).collect::<Vec<_>>(),
    })
}

/// A waiting request as reasoning reads it: with its draft whole, the hash an answer must give,
/// and when the draft's review expires.
fn waiting_request(interaction: &PendingInteraction) -> Value {
    let mut request = json!({
        "interaction_id": interaction.id,
        "title": interaction.title,
        "options": interaction.options.iter().enumerate().map(|(position, option)| json!({
            "option_id": codex_executor::ExecutorManager::option_handle(position),
            "name": option.name,
            "kind": option.kind,
        })).collect::<Vec<_>>(),
    });
    if let Some(draft) = &interaction.draft {
        request["draft"] = json!({
            "kind": draft.kind,
            "target": draft.target,
            "fields": draft.fields.iter().map(|field| json!({
                "name": field.name,
                "value": field.value,
            })).collect::<Vec<_>>(),
        });
        request["draft_hash"] = json!(draft.hash);
        request["expires_at"] = json!(crate::executor_notices::expiry_label(draft.expires_at));
    }
    request
}

/// The work's goal as its executor last reported it: what it works toward, where it stands, and
/// what it has spent of its tokens, budget and time. A goal JT drives has its turns and, while
/// paused or blocked, why, and no token count, since its executor reports none spent.
fn goal(record: &DelegationRecord) -> Option<Value> {
    let goal = record.goal?;
    let mut value = json!({
        "objective": record.goal_objective.as_deref().unwrap_or(&record.instruction),
        "status": goal.status,
        "tokens_used": goal.tokens_used,
        "token_budget": goal.token_budget,
        "remaining_tokens": goal
            .token_budget
            .map(|budget| (budget - goal.tokens_used).max(0)),
        "time_used_seconds": goal.time_used_seconds,
    });
    if let Some(state) = record.goal_loop {
        value["tokens_used"] = Value::Null;
        value["remaining_tokens"] = Value::Null;
        value["turns_used"] = json!(state.turns_used);
        value["max_turns"] = json!(codex_executor::ExecutorManager::GOAL_MAX_TURNS);
        value["reason"] = json!(
            matches!(
                goal.status,
                codex_executor::GoalStatus::Paused | codex_executor::GoalStatus::Blocked
            )
            .then_some(record.last_error.as_deref())
            .flatten()
        );
    }
    Some(value)
}

/// How reasoning reads the switch that pauses everything: since when, and why.
fn everything_paused(state: &codex_scheduler::PauseState) -> Value {
    json!({
        "since": state
            .paused_at
            .and_then(|at| codex_scheduler::local_label(at, &codex_scheduler::user_zone())),
        "reason": state.reason,
    })
}

/// The request resuming everything answers: put to the user when everything is paused by voice,
/// or first shown to slow thinking, so only the user's words after it resume.
fn resume_request(state: &codex_scheduler::PauseState) -> String {
    format!("pause:everything:{}", state.paused_at.unwrap_or_default())
}

fn steer_outcome(outcome: SteerOutcome) -> &'static str {
    match outcome {
        SteerOutcome::Injected => "joined the running turn",
        SteerOutcome::Queued => "will run when the current turn ends",
        SteerOutcome::Started => "started a new turn",
        SteerOutcome::GoalSet => "set as the goal",
    }
}

/// The tool's spec; fast thinking's copy takes no instruction and answers no waiting request.
pub(crate) fn spec(fast: bool) -> ToolSpec {
    let text = |description: &str| JsonSchema::string(Some(description.to_string()));
    let action = if fast {
        JsonSchema::string_enum(
            vec![
                json!("status"),
                json!("steer"),
                json!("stop"),
                json!("pause_everything"),
                json!("resume_everything"),
            ],
            Some(
                "status: what the work is doing (all recent work without an id). steer: change \
                 or continue it, through slow thinking. stop: stop it. pause_everything: hold \
                 all new background work and pause the work in flight. resume_everything: go on \
                 with what pause_everything paused."
                    .to_string(),
            ),
        )
    } else {
        JsonSchema::string_enum(
            vec![
                json!("status"),
                json!("steer"),
                json!("respond"),
                json!("stop"),
                json!("pause_everything"),
                json!("resume_everything"),
            ],
            Some(
                "status: what the work is doing (all recent work without an id). steer: \
                 change or continue it. respond: answer its waiting request. stop: stop it. \
                 pause_everything: hold all new background work and pause the work in flight. \
                 resume_everything: go on with what pause_everything paused."
                    .to_string(),
            ),
        )
    };
    let mut properties = BTreeMap::from([
        ("action".to_string(), action),
        (
            "delegation_id".to_string(),
            text("The work's id from delegate; status may leave it out."),
        ),
    ]);
    if !fast {
        properties.extend([
            (
                "instruction".to_string(),
                text("For steer: what the executor should do now."),
            ),
            (
                "strategy".to_string(),
                JsonSchema::string_enum(
                    vec![json!("execute"), json!("plan"), json!("goal")],
                    Some("For steer: a new strategy, only when it should change.".to_string()),
                ),
            ),
            (
                "interaction_id".to_string(),
                text(
                    "For respond: copy the waiting request's id supplied in the Running Work data.",
                ),
            ),
            (
                "option_id".to_string(),
                text("For respond: copy the chosen option's id supplied in the Running Work data."),
            ),
            (
                "draft_hash".to_string(),
                text(
                    "For respond to a request with a draft: the draft_hash status shows with \
                     it, so the answer is to that exact draft.",
                ),
            ),
        ]);
    }
    let description = if fast {
        "Check on, change or stop background work. Check only when the user asks how it is \
         going. To change or correct work, steer it: slow thinking picks the task and writes the \
         instruction, and a correction is not an approval. Leave delegation_id out when unsure. \
         Pause everything only when the user asks to, and resume everything only when the user's \
         own words since the pause ask for it."
    } else {
        "Check on, steer, answer or stop background work started with delegate. Check only when \
         the user asks how it is going. When the user corrects or changes work that waits for a \
         decision, steer it: that dismisses the waiting request and goes on with the \
         correction; a correction is not an approval. Answer a waiting request only with what \
         the user decided. Pause everything only when the user asks to, and resume everything \
         only when the user's own words since the pause ask for it."
    };
    ToolSpec::Function(FunctionTool {
        name: TOOL_NAME.to_string(),
        description: description.to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["action".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub struct ManageDelegationHandler {
    fast: bool,
}

impl ManageDelegationHandler {
    /// Slow thinking's copy: every action.
    pub(crate) fn new() -> Self {
        Self { fast: false }
    }

    /// Fast thinking's copy: what is simple or must be fast, since steering and answering work
    /// need judgment.
    pub(crate) fn for_fast_thinking() -> Self {
        Self { fast: true }
    }
}

impl ToolExecutor<ToolInvocation> for ManageDelegationHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        spec(self.fast)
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
            let args: ManageArgs = parse_arguments(arguments)?;
            if self.fast && matches!(args.action.as_str(), "steer" | "respond") {
                return Err(FunctionCallError::RespondToModel(format!(
                    "`{}` is slow thinking's: think deeper to steer or answer work.",
                    args.action
                )));
            }
            let turn = &invocation.turn;
            let manager = crate::executors::manager(
                turn.config.codex_home.as_path(),
                turn.config.executor_adapters_dir.as_deref(),
            );
            let refused = |error: codex_executor::DelegationError| {
                FunctionCallError::RespondToModel(error.to_string())
            };
            crate::executor_notices::watch(&invocation.session, &manager);
            // A delegation taken up again in a later run reviews with this conversation.
            manager.set_reviewer(
                &invocation.session.thread_id.to_string(),
                crate::executors::reviewer(&invocation.session),
            );
            let action = args.action.as_str();
            let paused = codex_scheduler::pause_state(turn.config.codex_home.as_path());
            let result = match action {
                "status" => {
                    let status = match args.delegation_id.as_deref() {
                        Some(id) => summary(&manager.get(id).map_err(refused)?),
                        None => {
                            let records = manager.list().map_err(refused)?;
                            Value::Array(records.iter().take(LISTED).map(summary).collect())
                        }
                    };
                    // While everything is paused, status says so first.
                    match &paused {
                        Some(state) => {
                            crate::executor_notices::UserAnswers::of(&invocation.session)
                                .put(&resume_request(state));
                            json!({ "everything_paused": everything_paused(state), "work": status })
                        }
                        None => status,
                    }
                }
                "pause_everything" => {
                    let (state, not_paused) =
                        crate::executors::pause_everything(&turn.config, /*reason*/ None)
                            .await
                            .map_err(|error| {
                                FunctionCallError::RespondToModel(error.to_string())
                            })?;
                    crate::executor_notices::UserAnswers::of(&invocation.session)
                        .put(&resume_request(&state));
                    json!({
                        "everything_paused": everything_paused(&state),
                        "paused_work": state.paused_work,
                        "not_paused": not_paused,
                    })
                }
                "resume_everything" => {
                    let Some(state) = paused else {
                        return Err(FunctionCallError::RespondToModel(
                            "Nothing is paused.".to_string(),
                        ));
                    };
                    // Only the user's words since the pause resume it: no report or task result.
                    let answers = crate::executor_notices::UserAnswers::of(&invocation.session);
                    answers.put(&resume_request(&state));
                    if !answers.answered_request(&resume_request(&state)) {
                        return Err(FunctionCallError::RespondToModel(
                            "The user has not asked to resume since everything was paused: ask \
                             the user, and resume everything only when they say so."
                                .to_string(),
                        ));
                    }
                    crate::executors::resume_everything(&turn.config)
                        .await
                        .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
                    json!({ "everything_paused": null, "resumed_work": state.paused_work })
                }
                "steer" => {
                    let id = required(&args.delegation_id, "delegation_id", action)
                        .map_err(invalid_arguments)?;
                    let instruction = required(&args.instruction, "instruction", action)
                        .map_err(invalid_arguments)?;
                    // A steer can start a turn, or the executor itself: new work, held while
                    // everything is paused, under the same admission as a start.
                    let _admission = crate::executors::admit(turn.config.codex_home.as_path())
                        .await
                        .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
                    let record = manager.get(id).map_err(refused)?;
                    // Steering can restart a goal or turn ordinary work into one, including
                    // after JT restarts and no judge has been registered yet.
                    if let Some(conversation) = record
                        .conversation_id
                        .as_deref()
                        .and_then(|id| codex_protocol::ThreadId::from_string(id).ok())
                    {
                        manager.set_judge(
                            &conversation.to_string(),
                            std::sync::Arc::new(crate::goal_judge::GoalJudgeAgent::new(
                                invocation.session.services.agent_control.clone(),
                                conversation,
                                &turn.config,
                            )),
                        );
                    }
                    let env = crate::executors::executor_env(
                        turn.config.codex_home.as_path(),
                        &record.executor,
                        &invocation.session.services.user_shell,
                    )
                    .await;
                    let outcome = manager
                        .steer(
                            id,
                            instruction.to_string(),
                            strategy(args.strategy.as_deref())?,
                            &env,
                        )
                        .await
                        .map_err(refused)?;
                    manager.record_control(id, ControlAction::Steer, ControlBy::Jt);
                    json!({ "delegation_id": id, "steer": steer_outcome(outcome) })
                }
                "respond" => {
                    let id = required(&args.delegation_id, "delegation_id", action)
                        .map_err(invalid_arguments)?;
                    let interaction = required(&args.interaction_id, "interaction_id", action)
                        .map_err(invalid_arguments)?;
                    let option = required(&args.option_id, "option_id", action)
                        .map_err(invalid_arguments)?;
                    // A draft whose review expired takes no answer, the user's or not: it is
                    // refused with the expiry first.
                    manager
                        .refuse_expired_answer(id, interaction)
                        .map_err(refused)?;
                    // Only the user's input that began while the request was pending answers it.
                    if !crate::executor_notices::UserAnswers::of(&invocation.session)
                        .answered(id, interaction)
                    {
                        return Err(FunctionCallError::RespondToModel(
                            "The user has not answered this request since it was put to them: \
                             ask the user, and answer with what they say."
                                .to_string(),
                        ));
                    }
                    // And only in this conversation, whose words they are: another
                    // conversation's work is answered there or in JT's inbox.
                    let record = manager.get(id).map_err(refused)?;
                    if record.conversation_id.as_deref()
                        != Some(invocation.session.thread_id().to_string().as_str())
                    {
                        return Err(FunctionCallError::RespondToModel(
                            "This request is another conversation's work, so it was not answered: \
                             answer only the requests of this conversation's work. The user can \
                             answer it in that conversation or in JT's inbox."
                                .to_string(),
                        ));
                    }
                    summary(
                        &manager
                            .respond(id, interaction, option, args.draft_hash.as_deref())
                            .map_err(refused)?,
                    )
                }
                "stop" => {
                    let id = required(&args.delegation_id, "delegation_id", action)
                        .map_err(invalid_arguments)?;
                    let stopped = manager.stop(id).await.map_err(refused)?;
                    manager.record_control(id, ControlAction::Stop, ControlBy::Jt);
                    summary(&stopped)
                }
                other => {
                    return Err(invalid_arguments(format!(
                        "unknown action `{other}`: use status, steer, respond, stop, \
                         pause_everything or resume_everything"
                    )));
                }
            };
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                result.to_string(),
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for ManageDelegationHandler {}

#[cfg(test)]
#[path = "manage_delegation_tests.rs"]
mod tests;
