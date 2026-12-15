//! `resolve_request`: fast thinking answers what waits for the user in one hop, with what the
//! user clearly said: a background work's request is approved once, approved for the session or
//! task it offers, or declined so the work goes on without it; so is a question slow thinking's
//! authority gate puts to the user about a tool call; a proposed schedule the user declines is
//! dropped. Only words the user began while the request waited answer it, they answer one
//! request only, and no answer ever allows anything always. A question that asks for the user's
//! own words is no approval, and is left to slow thinking.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use codex_executor::ExecutorManager;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use crate::awaiting_user::RequestIds;
use crate::awaiting_user::Scope;
use crate::executor_notices::UserAnswers;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::ScheduleHandler;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const TOOL_NAME: &str = "resolve_request";

/// What the request no longer waiting, or never waiting in this conversation, gets.
const NO_MATCHING_REQUEST: &str = "There is no matching pending approval.";

/// What a session or task approval of a request that offers neither gets.
const ONCE_ONLY: &str =
    "This protected action can only be approved once. Please approve it once or cancel.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveArgs {
    decision: Decision,
    #[serde(default)]
    delegation_id: Option<String>,
    #[serde(default)]
    interaction_id: Option<String>,
    #[serde(default)]
    proposal_id: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    question_id: Option<String>,
    #[serde(default)]
    post_confirmation_request: Option<bool>,
}

/// What the user decided.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    ApproveOnce,
    ApproveForSession,
    Reject,
}

/// The request a call names, by its kind's ids.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    TaskRequest {
        delegation_id: String,
        interaction_id: String,
    },
    ScheduleProposal {
        proposal_id: String,
    },
    /// A question the active turn's call put to the user.
    TurnQuestion {
        call_id: String,
        question_id: String,
    },
}

impl Target {
    /// The request the call's ids name: a background work's request, a proposed schedule or a
    /// question of the active turn.
    fn of(args: &ResolveArgs) -> Result<Self, FunctionCallError> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        match (
            given(&args.delegation_id),
            given(&args.interaction_id),
            given(&args.proposal_id),
            given(&args.call_id),
            given(&args.question_id),
        ) {
            (Some(delegation_id), Some(interaction_id), None, None, None) => {
                Ok(Self::TaskRequest {
                    delegation_id,
                    interaction_id,
                })
            }
            (None, None, Some(proposal_id), None, None) => {
                Ok(Self::ScheduleProposal { proposal_id })
            }
            (None, None, None, Some(call_id), Some(question_id)) => Ok(Self::TurnQuestion {
                call_id,
                question_id,
            }),
            _ => Err(invalid_arguments(
                "name the request with delegation_id and interaction_id, with call_id and \
                 question_id, or with proposal_id",
            )),
        }
    }
}

/// The conversation resolves one request at a time.
#[derive(Default)]
struct Resolving(AtomicBool);

/// Held while a request is being resolved; the next resolution may start once it is dropped.
struct Resolution(Arc<Resolving>);

impl Drop for Resolution {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn spec() -> ToolSpec {
    let text = |description: &str| JsonSchema::string(Some(description.to_string()));
    let properties = BTreeMap::from([
        (
            "decision".to_string(),
            JsonSchema::string_enum(
                vec![
                    json!("approve_once"),
                    json!("approve_for_session"),
                    json!("reject"),
                ],
                Some(
                    "approve_once: the user approves only this request; a plain yes means \
                     approve_once. approve_for_session: only when the request explicitly offers \
                     a session or task scope and the user clearly asks for it; never inferred. \
                     reject: the user declines it; the task goes on without it, and a proposed \
                     schedule is dropped."
                        .to_string(),
                ),
            ),
        ),
        (
            "delegation_id".to_string(),
            text(
                "For background work's request: copy its delegation_id supplied in the Running Work data.",
            ),
        ),
        (
            "interaction_id".to_string(),
            text(
                "For background work's request: copy the waiting request's id supplied in the Running Work data.",
            ),
        ),
        (
            "proposal_id".to_string(),
            text("For a proposed schedule: copy its proposal_id."),
        ),
        (
            "call_id".to_string(),
            text("For a question slow thinking put to the user: copy its call_id."),
        ),
        (
            "question_id".to_string(),
            text("For a question slow thinking put to the user: copy its question_id."),
        ),
        (
            "post_confirmation_request".to_string(),
            JsonSchema::boolean(Some(
                "Set to true only when the same user message both resolves the confirmation and \
                 contains an independent request to handle afterward. Otherwise omit it."
                    .to_string(),
            )),
        ),
    ]);
    ToolSpec::Function(FunctionTool {
        name: TOOL_NAME.to_string(),
        description: "Resolve the identified request that waits for the user: approve it once, \
                      approve the scope it explicitly offers for this session or task, or \
                      decline it and let the task continue without it. Call it only after the \
                      user actually answered; never decide for them. It never allows anything \
                      always."
            .to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["decision".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub struct ResolveRequestHandler;

impl ToolExecutor<ToolInvocation> for ResolveRequestHandler {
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
            let args: ResolveArgs = parse_arguments(arguments)?;
            let target = Target::of(&args)?;
            let session = &invocation.session;
            // One resolution at a time.
            let resolving = session
                .services
                .thread_extension_data
                .get_or_init(Resolving::default);
            if resolving.0.swap(true, Ordering::SeqCst) {
                return Err(FunctionCallError::RespondToModel(
                    "Another request is still being resolved.".to_string(),
                ));
            }
            let _resolution = Resolution(resolving);
            let turn = &invocation.turn;
            let manager = crate::executors::manager(
                turn.config.codex_home.as_path(),
                turn.config.executor_adapters_dir.as_deref(),
            );
            let refused = |error: codex_executor::DelegationError| {
                FunctionCallError::RespondToModel(error.to_string())
            };
            let records = manager.list().map_err(refused)?;
            // The request must still wait, in this conversation.
            let Some(waiting) = crate::awaiting_user::awaiting_user_in(session, &records)
                .await
                .into_iter()
                .find(|waiting| match (&target, &waiting.ids) {
                    (
                        Target::TaskRequest {
                            delegation_id,
                            interaction_id,
                        },
                        RequestIds::TaskRequest {
                            delegation_id: waiting_delegation,
                            interaction_id: waiting_interaction,
                        },
                    ) => {
                        delegation_id == waiting_delegation && interaction_id == waiting_interaction
                    }
                    (
                        Target::ScheduleProposal { proposal_id },
                        RequestIds::ScheduleProposal {
                            proposal_id: waiting,
                            ..
                        },
                    ) => proposal_id == waiting,
                    (
                        Target::TurnQuestion {
                            call_id,
                            question_id,
                        },
                        RequestIds::TurnQuestion {
                            call_id: waiting_call,
                            question_id: waiting_question,
                            ..
                        },
                    ) => call_id == waiting_call && question_id == waiting_question,
                    (Target::TaskRequest { .. }, _)
                    | (Target::ScheduleProposal { .. }, _)
                    | (Target::TurnQuestion { .. }, _) => false,
                })
            else {
                return Err(FunctionCallError::RespondToModel(
                    NO_MATCHING_REQUEST.to_string(),
                ));
            };
            // A question asks for the user's own words, which slow thinking gives it.
            if !waiting.is_approval() {
                return Err(FunctionCallError::RespondToModel(
                    "This request is a question for the user, not an approval: think deeper to \
                     answer it with what the user said."
                        .to_string(),
                ));
            }
            // Only the user's input that began while the request waited answers it.
            let answers = UserAnswers::of(session);
            let Some(input) = answers.input_answering(&waiting.key) else {
                return Err(FunctionCallError::RespondToModel(
                    "The user has not answered this request since it was put to them: ask the \
                     user, and answer with what they say."
                        .to_string(),
                ));
            };
            let post_confirmation_request = args.post_confirmation_request.unwrap_or(false);
            // The first choice of the decision's reach, as the least escalating of equals is the
            // first offered. Nothing maps to `Always` or `Cancel`: voice never allows anything
            // always, and declining never stops the work.
            let chosen = || {
                let (scope, unavailable) = match args.decision {
                    Decision::ApproveOnce => (
                        Scope::Once,
                        "This request offers no way to approve it once: think deeper to answer \
                         it.",
                    ),
                    Decision::ApproveForSession => (Scope::Session, ONCE_ONLY),
                    Decision::Reject => (
                        Scope::Decline,
                        "This request offers no way to decline it and let its task go on: think \
                         deeper to refuse or stop it.",
                    ),
                };
                waiting
                    .choices
                    .iter()
                    .position(|choice| choice.scope == scope)
                    .ok_or_else(|| FunctionCallError::RespondToModel(unavailable.to_string()))
            };
            let accepted = if args.decision == Decision::Reject {
                "The denial was accepted and the task will resume."
            } else {
                "The approval was accepted and the task will resume."
            };
            let result = match target {
                Target::TaskRequest {
                    delegation_id,
                    interaction_id,
                } => {
                    let position = chosen()?;
                    // Approving a draft binds the version the user saw, which voice cannot show;
                    // declining one sends nothing, so voice may.
                    let drafted = records
                        .iter()
                        .filter(|record| record.id == delegation_id)
                        .flat_map(|record| &record.pending)
                        .any(|interaction| {
                            interaction.id == interaction_id && interaction.draft.is_some()
                        });
                    if drafted && args.decision != Decision::Reject {
                        return Err(FunctionCallError::RespondToModel(
                            "This request asks the user to approve a draft, which only slow \
                             thinking shows and checks: think deeper to approve it. Declining it \
                             needs no draft."
                                .to_string(),
                        ));
                    }
                    manager
                        .respond(
                            &delegation_id,
                            &interaction_id,
                            &ExecutorManager::option_handle(position),
                            /*draft_hash*/ None,
                        )
                        .map_err(refused)?;
                    json!({
                        "state": "accepted",
                        "message": accepted,
                        "delegation_id": delegation_id,
                        "post_confirmation_request": post_confirmation_request,
                    })
                }
                Target::TurnQuestion {
                    call_id,
                    question_id,
                } => {
                    let RequestIds::TurnQuestion { turn_id, .. } = &waiting.ids else {
                        return Err(FunctionCallError::RespondToModel(
                            NO_MATCHING_REQUEST.to_string(),
                        ));
                    };
                    // The question takes the chosen label as its answer, as the app gives it.
                    let label = waiting.choices[chosen()?].id.clone();
                    session
                        .notify_user_input_response(
                            turn_id,
                            RequestUserInputResponse {
                                answers: HashMap::from([(
                                    question_id,
                                    RequestUserInputAnswer {
                                        answers: vec![label],
                                    },
                                )]),
                            },
                        )
                        .await;
                    json!({
                        "state": "accepted",
                        "message": accepted,
                        "call_id": call_id,
                        "post_confirmation_request": post_confirmation_request,
                    })
                }
                Target::ScheduleProposal { proposal_id } => {
                    if args.decision != Decision::Reject {
                        return Err(FunctionCallError::RespondToModel(
                            "A proposed schedule is kept with schedule confirm.".to_string(),
                        ));
                    }
                    if !ScheduleHandler::drop_proposal(session, &proposal_id) {
                        return Err(FunctionCallError::RespondToModel(
                            NO_MATCHING_REQUEST.to_string(),
                        ));
                    }
                    json!({
                        "state": "accepted",
                        "message": "The denial was accepted and the schedule was not kept.",
                        "proposal_id": proposal_id,
                        "post_confirmation_request": post_confirmation_request,
                    })
                }
            };
            // The input answered this request, so it answers no other that waited with it.
            answers.spend(input);
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                result.to_string(),
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for ResolveRequestHandler {}

#[cfg(test)]
#[path = "resolve_request_tests.rs"]
mod tests;
