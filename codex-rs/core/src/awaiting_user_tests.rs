use std::path::PathBuf;
use std::sync::Arc;

use codex_executor::DelegationStatus;
use codex_executor::PendingInteraction;
use codex_executor::Strategy;
use codex_protocol::protocol::EventMsg;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_tools::ToolExecutor;
use codex_tools::ToolName;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::executor_notices::UserAnswers;
use crate::session::step_context::StepContext;
use crate::session::tests::make_session_and_context_with_rx;
use crate::session::turn_context::TurnContext;
use crate::state::ActiveTurn;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::turn_diff_tracker::TurnDiffTracker;

/// The gate's question about call `call_id`, with every choice it can offer: allow, allow for
/// this session, always allow and deny.
fn gate_question(call_id: &str) -> RequestUserInputArgs {
    let option = |label: &str| RequestUserInputQuestionOption {
        label: label.to_string(),
        description: String::new(),
    };
    RequestUserInputArgs {
        questions: vec![RequestUserInputQuestion {
            id: format!(
                "{}_{call_id}",
                authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX
            ),
            header: "Approve tool call?".to_string(),
            question: "Allow the mail MCP server to run tool \"send\"?".to_string(),
            is_other: false,
            is_secret: false,
            options: Some(vec![
                option("Allow"),
                option(authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION),
                option(authority::TOOL_CALL_APPROVAL_ACCEPT_ALWAYS),
                option(authority::TOOL_CALL_APPROVAL_DENY),
            ]),
        }],
        is_blocking: true,
        auto_resolution_ms: None,
    }
}

/// The active turn asks `args` as call `call_id`; returns once the question is out.
async fn ask(
    session: &Arc<Session>,
    turn: &Arc<TurnContext>,
    events: &async_channel::Receiver<codex_protocol::protocol::Event>,
    call_id: &str,
    args: RequestUserInputArgs,
) -> tokio::task::JoinHandle<bool> {
    let asking = tokio::spawn({
        let session = Arc::clone(session);
        let turn = Arc::clone(turn);
        let call_id = call_id.to_string();
        async move {
            session
                .request_user_input(&turn, call_id, args)
                .await
                .is_some()
        }
    });
    loop {
        let event = events.recv().await.expect("the question goes out");
        if matches!(event.msg, EventMsg::RequestUserInput(_)) {
            return asking;
        }
    }
}

/// The user answers the turn's question `question_id` with `label`.
async fn answer(session: &Session, turn: &TurnContext, question_id: &str, label: &str) {
    session
        .notify_user_input_response(
            &turn.sub_id,
            RequestUserInputResponse {
                answers: [(
                    question_id.to_string(),
                    RequestUserInputAnswer {
                        answers: vec![label.to_string()],
                    },
                )]
                .into(),
            },
        )
        .await;
}

fn choice(id: &str, scope: Scope) -> Choice {
    Choice {
        id: id.to_string(),
        name: id.to_string(),
        scope,
    }
}

#[tokio::test]
async fn awaiting_user_lists_proposals_task_requests_and_gate_questions() {
    let (session, turn, events) = make_session_and_context_with_rx().await;
    *session.active_turn.lock().await = Some(ActiveTurn::default());

    // Slow thinking proposes a reminder.
    ScheduleHandler::new()
        .handle(ToolInvocation {
            session: Arc::clone(&session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn: Arc::clone(&turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(TurnDiffTracker::default())),
            call_id: "create-1".to_string(),
            tool_name: ToolName::plain("schedule"),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({
                    "action": "create",
                    "name": "Stretch in an hour",
                    "when": { "kind": "in", "duration": "1h" },
                    "reminder": "Stretch",
                })
                .to_string(),
            },
        })
        .await
        .expect("a proposal");

    // A background task of this conversation asks the user to confirm, as a task's
    // confirmation reaches its record; another conversation's request is not this one's.
    let conversation = session.thread_id.to_string();
    let worker_request = |conversation: &str| {
        let mut record = DelegationRecord::new(
            codex_executor::COMPUTER_USE_EXECUTOR_ID,
            PathBuf::from("/work"),
            "Email Sam the report".to_string(),
            Strategy::Execute,
        );
        record.conversation_id = Some(conversation.to_string());
        record.status = DelegationStatus::Waiting;
        let option = |label: &str, kind: &str| InteractionOption {
            id: label.to_string(),
            name: label.to_string(),
            kind: kind.to_string(),
        };
        record.pending.push(PendingInteraction {
            id: "1".to_string(),
            tool_call_id: "call-confirm".to_string(),
            title: Some("Send the email to Sam?".to_string()),
            options: vec![
                option(request_confirmation::APPROVE_ONCE, "allow_once"),
                option(request_confirmation::APPROVE_FOR_TASK, "allow_always"),
                option(request_confirmation::REJECT, "reject_once"),
            ],
            note: None,
            draft: None,
        });
        record
    };
    let ours = worker_request(&conversation);
    let records = [ours.clone(), worker_request("another-conversation")];

    // The gate asks before a tool runs.
    let asking = ask(
        &session,
        &turn,
        &events,
        "call-gate",
        gate_question("call-gate"),
    )
    .await;

    let listed = awaiting_user_in(&session, &records)
        .await
        .into_iter()
        .map(|awaiting| (awaiting.ids, awaiting.title, awaiting.choices))
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        vec![
            (
                RequestIds::ScheduleProposal {
                    proposal_id: "create-1".to_string(),
                    schedule_id: None,
                },
                Some("Stretch in an hour".to_string()),
                vec![choice("confirm", Scope::Once)],
            ),
            (
                RequestIds::TaskRequest {
                    delegation_id: ours.id.clone(),
                    interaction_id: "1".to_string(),
                },
                Some("Send the email to Sam?".to_string()),
                vec![
                    choice("Approve once", Scope::Once),
                    choice("Approve for this task", Scope::Session),
                    choice("Reject", Scope::Decline),
                ],
            ),
            (
                RequestIds::TurnQuestion {
                    turn_id: turn.sub_id.clone(),
                    call_id: "call-gate".to_string(),
                    question_id: "tool_call_approval_call-gate".to_string(),
                },
                Some("Allow the mail MCP server to run tool \"send\"?".to_string()),
                vec![
                    choice("Allow", Scope::Once),
                    choice("Allow for this session", Scope::Session),
                    choice("Always allow", Scope::Always),
                    choice("Deny", Scope::Decline),
                ],
            ),
        ]
    );

    // Once answered, the gate's question no longer waits.
    answer(&session, &turn, "tool_call_approval_call-gate", "Deny").await;
    assert!(
        asking.await.expect("the gate's call ends"),
        "it got the answer"
    );
    let left = awaiting_user_in(&session, &records).await;
    assert!(
        left.iter()
            .all(|awaiting| !matches!(awaiting.ids, RequestIds::TurnQuestion { .. })),
        "{left:?}"
    );
}

#[tokio::test]
async fn a_gate_question_raised_after_the_users_words_is_not_answered_by_them() {
    let (session, turn, events) = make_session_and_context_with_rx().await;
    *session.active_turn.lock().await = Some(ActiveTurn::default());
    let answers = UserAnswers::of(&session);

    // The user says something while nothing waits.
    answers.user_spoke(Vec::new());
    // Then the gate asks.
    let asking = ask(
        &session,
        &turn,
        &events,
        "call-gate",
        gate_question("call-gate"),
    )
    .await;
    let awaiting = awaiting_user(&session).await;
    let [question] = awaiting.as_slice() else {
        panic!("one question waits: {awaiting:?}");
    };

    assert!(
        !answers.answered_request(&question.key),
        "words from before the question do not answer it"
    );

    // The user's next words begin while it waits: they answer it.
    answers.user_spoke(Vec::new());
    assert!(answers.answered_request(&question.key));

    // Once it is answered, later words no longer bind to it.
    answer(&session, &turn, "tool_call_approval_call-gate", "Allow").await;
    assert!(
        asking.await.expect("the gate's call ends"),
        "it got the answer"
    );
    answers.user_spoke(Vec::new());
    assert!(!answers.answered_request(&question.key));
}

/// A background agent's question asks for the user's own words: its continue is no approval and
/// its stop ends the task, as Codex's cancel stops its turn, so it is no approval at all. A stop
/// any request offers is a stop, never a decline.
#[tokio::test]
async fn an_agents_question_is_no_approval_and_a_stop_is_a_stop() {
    let (session, _turn, _events) = make_session_and_context_with_rx().await;
    let request = |tool_call_id: &str, options: &[(&str, &str)]| {
        let mut record = DelegationRecord::new(
            codex_executor::COMPUTER_USE_EXECUTOR_ID,
            PathBuf::from("/work"),
            "Fill in the form".to_string(),
            Strategy::Execute,
        );
        record.conversation_id = Some(session.thread_id.to_string());
        record.status = DelegationStatus::Waiting;
        record.pending.push(PendingInteraction {
            id: "1".to_string(),
            tool_call_id: tool_call_id.to_string(),
            title: Some("Which name goes on the form?".to_string()),
            options: options
                .iter()
                .map(|(id, kind)| InteractionOption {
                    id: id.to_string(),
                    name: id.to_string(),
                    kind: kind.to_string(),
                })
                .collect(),
            note: None,
            draft: None,
        });
        record
    };
    let records = [
        request(
            "needs_input",
            &[("continue", "allow_once"), ("stop", "reject_once")],
        ),
        request(
            "call-1",
            &[("allow_once", "allow_once"), ("stop", "reject_once")],
        ),
    ];

    let listed = awaiting_user_in(&session, &records)
        .await
        .into_iter()
        .map(|awaiting| (awaiting.is_approval(), awaiting.choices))
        .collect::<Vec<_>>();

    assert_eq!(
        listed,
        vec![
            (
                false,
                vec![
                    choice("continue", Scope::Other),
                    choice("stop", Scope::Cancel)
                ],
            ),
            (
                true,
                vec![
                    choice("allow_once", Scope::Once),
                    choice("stop", Scope::Cancel)
                ],
            ),
        ]
    );
}
