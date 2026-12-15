//! Everything in a conversation that waits for the user: the schedules slow thinking proposed
//! and has not kept, the requests the conversation's background work waits on, and the
//! questions the active turn put to the user (its authority gate's among them). Each comes with
//! its ids, what it asks and its choices, and each choice with how far it reaches. Reading
//! changes nothing.

use std::sync::Arc;

use codex_executor::DelegationRecord;
use codex_executor::InteractionOption;
use codex_executor::PendingInteraction;
use codex_protocol::request_user_input::RequestUserInputQuestion;

use crate::executor_notices;
use crate::session::session::Session;
use crate::tools::authority;
use crate::tools::handlers::ScheduleHandler;
use crate::tools::handlers::request_confirmation;

/// Something that waits for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AwaitingUser {
    pub(crate) ids: RequestIds,
    /// The key the user's inputs are bound to it under: only an input that began while it
    /// waited answers it.
    pub(crate) key: String,
    /// What it asks, in its source's words.
    pub(crate) title: Option<String>,
    pub(crate) choices: Vec<Choice>,
}

/// What waits: its kind, with the ids that answer it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RequestIds {
    /// A schedule, or a change of the kept schedule `schedule_id`, slow thinking proposed;
    /// `schedule confirm` with `proposal_id` keeps it.
    ScheduleProposal {
        proposal_id: String,
        schedule_id: Option<String>,
    },
    /// A request the conversation's background work waits on; the executor manager takes the
    /// answer.
    TaskRequest {
        delegation_id: String,
        interaction_id: String,
    },
    /// A question the active turn's call `call_id` put to the user; the session takes the
    /// answer for turn `turn_id`, keyed by `question_id`.
    TurnQuestion {
        turn_id: String,
        call_id: String,
        question_id: String,
    },
}

/// One way to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    /// What the answer carries: the option's id, the question's label, or the schedule action.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) scope: Scope,
}

/// How far a choice reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Allows this request only.
    Once,
    /// Allows it for the rest of the session or task.
    Session,
    /// Allows or refuses beyond the session: it changes a lasting policy.
    Always,
    /// Declines this request; the work goes on without it.
    Decline,
    /// Declines it and stops the work's turn.
    Cancel,
    /// A choice of unknown reach, or an answer that is not an approval.
    Other,
}

/// The options that allow for the rest of the session or task, by id: a task's confirmation
/// and the gate's (as background work offers them too), and Codex's for a command, a
/// permission and an MCP call.
const SESSION_OPTIONS: [&str; 5] = [
    request_confirmation::APPROVE_FOR_TASK,
    authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION,
    "allow_for_session",
    "allow_permissions_session",
    "allow_session",
];

/// The options that decline and stop the work: Codex's cancel, which stops its turn where its
/// decline lets the turn go on, and the stop of a background agent's question, which ends the
/// task.
const STOP_OPTIONS: [&str; 2] = ["cancel", "stop"];

/// The call a background agent's question goes out under. It asks for the user's own words, so
/// its continue only resumes the task and is no approval.
const AGENT_QUESTION: &str = "needs_input";

/// The schedule action that keeps a proposal.
const CONFIRM: &str = "confirm";

impl AwaitingUser {
    /// Whether it asks for an approval: a choice that allows it once or for the session, or
    /// declines it and lets the work go on. A question that only the user's own words answer,
    /// such as a background agent's, offers none.
    pub(crate) fn is_approval(&self) -> bool {
        self.choices
            .iter()
            .any(|choice| matches!(choice.scope, Scope::Once | Scope::Session | Scope::Decline))
    }
}

/// Everything waiting for the user in `session`'s conversation now.
pub(crate) async fn awaiting_user(session: &Session) -> Vec<AwaitingUser> {
    let config = session.get_config().await;
    let manager =
        crate::executors::manager(&config.codex_home, config.executor_adapters_dir.as_deref());
    let records = manager.list().unwrap_or_else(|error| {
        tracing::warn!("could not read delegations for what waits for the user: {error}");
        Vec::new()
    });
    awaiting_user_in(session, &records).await
}

/// What waits for the user in `session`'s conversation, with the data folder's delegations
/// `records` already read: its open proposals, then its work's requests, then its turn's
/// questions.
pub(crate) async fn awaiting_user_in(
    session: &Session,
    records: &[DelegationRecord],
) -> Vec<AwaitingUser> {
    let mut awaiting: Vec<AwaitingUser> = ScheduleHandler::open_proposals(session)
        .into_iter()
        .map(|proposal| AwaitingUser {
            key: proposal.key(),
            title: proposal.name,
            choices: vec![Choice {
                id: CONFIRM.to_string(),
                name: CONFIRM.to_string(),
                scope: Scope::Once,
            }],
            ids: RequestIds::ScheduleProposal {
                proposal_id: proposal.proposal_id,
                schedule_id: proposal.schedule_id,
            },
        })
        .collect();
    awaiting.extend(task_requests(records, &session.thread_id.to_string()));
    awaiting.extend(turn_questions(session).await);
    awaiting
}

/// The requests `conversation`'s background work waits on.
fn task_requests(records: &[DelegationRecord], conversation: &str) -> Vec<AwaitingUser> {
    records
        .iter()
        .filter(|record| record.conversation_id.as_deref() == Some(conversation))
        .flat_map(|record| {
            record.pending.iter().map(|interaction| AwaitingUser {
                ids: RequestIds::TaskRequest {
                    delegation_id: record.id.clone(),
                    interaction_id: interaction.id.clone(),
                },
                key: executor_notices::work_request(&record.id, &interaction.id),
                title: interaction.title.clone(),
                choices: interaction
                    .options
                    .iter()
                    .map(|option| Choice {
                        id: option.id.clone(),
                        name: option.name.clone(),
                        scope: option_scope(interaction, option),
                    })
                    .collect(),
            })
        })
        .collect()
}

/// How far option `option` of a background work's request `interaction` reaches: its protocol
/// kind, with the session-wide allows and the stops told apart by id. An unknown kind is of
/// unknown reach, and so is the continue of a background agent's question.
fn option_scope(interaction: &PendingInteraction, option: &InteractionOption) -> Scope {
    match option.kind.as_str() {
        "allow_once" if interaction.tool_call_id == AGENT_QUESTION => Scope::Other,
        "allow_once" => Scope::Once,
        "allow_always" if SESSION_OPTIONS.contains(&option.id.as_str()) => Scope::Session,
        "allow_always" | "reject_always" => Scope::Always,
        "reject_once" if STOP_OPTIONS.contains(&option.id.as_str()) => Scope::Cancel,
        "reject_once" => Scope::Decline,
        _ => Scope::Other,
    }
}

/// The questions the active turn waits on the user for.
async fn turn_questions(session: &Session) -> Vec<AwaitingUser> {
    let turn_state = session
        .active_turn
        .lock()
        .await
        .as_ref()
        .map(|turn| Arc::clone(&turn.turn_state));
    let Some(turn_state) = turn_state else {
        return Vec::new();
    };
    let state = turn_state.lock().await;
    state
        .user_input_questions()
        .flat_map(|asked| {
            asked.questions.iter().map(move |question| AwaitingUser {
                ids: RequestIds::TurnQuestion {
                    turn_id: asked.turn_id.to_string(),
                    call_id: asked.call_id.to_string(),
                    question_id: question.id.clone(),
                },
                key: executor_notices::turn_question(asked.turn_id, asked.call_id),
                title: Some(question.question.clone()),
                choices: question
                    .options
                    .iter()
                    .flatten()
                    .map(|option| Choice {
                        id: option.label.clone(),
                        name: option.label.clone(),
                        scope: question_scope(question, &option.label),
                    })
                    .collect(),
            })
        })
        .collect()
}

/// How far the answer `label` to `question` reaches. Only the gate's questions are approvals;
/// of its labels, the one not named here is its plain allow.
fn question_scope(question: &RequestUserInputQuestion, label: &str) -> Scope {
    if !question
        .id
        .starts_with(authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX)
    {
        return Scope::Other;
    }
    match label {
        authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION => Scope::Session,
        authority::TOOL_CALL_APPROVAL_ACCEPT_ALWAYS => Scope::Always,
        authority::TOOL_CALL_APPROVAL_DENY => Scope::Decline,
        _ => Scope::Once,
    }
}

#[cfg(test)]
#[path = "awaiting_user_tests.rs"]
mod tests;
