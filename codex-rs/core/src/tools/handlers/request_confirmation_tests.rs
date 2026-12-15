use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputEvent;
use codex_protocol::request_user_input::RequestUserInputResponse;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

static HANDLER: RequestConfirmationHandler = RequestConfirmationHandler;

/// A background agent's turn whose confirmations go to the user.
struct Task {
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    events: async_channel::Receiver<Event>,
}

impl Task {
    async fn new() -> Self {
        let (session, turn, events) =
            crate::session::tests::make_session_and_context_with_rx().await;
        *session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
        Self {
            session,
            turn,
            events,
        }
    }

    /// The agent calls `request_confirmation` with `arguments` as call `call_id`: what the model
    /// reads, or why it was refused.
    fn confirm(
        &self,
        call_id: &str,
        arguments: serde_json::Value,
    ) -> tokio::task::JoinHandle<Result<String, String>> {
        let invocation = ToolInvocation {
            session: Arc::clone(&self.session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                &self.turn,
            )),
            turn: Arc::clone(&self.turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: call_id.to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        };
        tokio::spawn(async move {
            HANDLER
                .handle(invocation)
                .await
                .map(|output| output.log_output())
                .map_err(|error| error.to_string())
        })
    }

    /// The question the confirmation puts to the user, once it is asked.
    async fn asked(&self) -> RequestUserInputEvent {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = self.events.recv().await.expect("the session's events");
                if let EventMsg::RequestUserInput(request) = event.msg {
                    return request;
                }
            }
        })
        .await
        .expect("the user is asked")
    }

    /// Whether a question was put to the user since the last one seen.
    fn asked_since(&self) -> bool {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .any(|event| matches!(event.msg, EventMsg::RequestUserInput(_)))
    }

    /// The user answers the question with `label`.
    async fn answer(&self, label: &str) {
        self.session
            .notify_user_input_response(
                &self.turn.sub_id,
                RequestUserInputResponse {
                    answers: HashMap::from([(
                        QUESTION_ID.to_string(),
                        RequestUserInputAnswer {
                            answers: vec![label.to_string()],
                        },
                    )]),
                },
            )
            .await;
    }

    /// Asks the confirmation `arguments`, answered with `label`: what the model reads.
    async fn confirmed(&self, call_id: &str, arguments: serde_json::Value, label: &str) -> String {
        let confirming = self.confirm(call_id, arguments);
        self.asked().await;
        self.answer(label).await;
        tokio::time::timeout(WAIT, confirming)
            .await
            .expect("the confirmation ends")
            .expect("the confirmation's task")
            .expect("the confirmation is answered")
    }
}

/// The labels a question offers.
fn labels(request: &RequestUserInputEvent) -> Vec<String> {
    request.questions[0]
        .options
        .iter()
        .flatten()
        .map(|option| option.label.clone())
        .collect()
}

/// A long reply with line breaks and spacing, as a real message has.
fn long_body() -> String {
    format!(
        "Dear Ana,\n\n{}\n  See you at 6.\n",
        "Thanks for the notes. ".repeat(150)
    )
}

fn draft_arguments(class: &str, body: &str) -> serde_json::Value {
    json!({
        "authorization_class": class,
        "message": "Send this reply to Ana?",
        "draft": {
            "kind": "message",
            "target": "ana@example.com",
            "fields": [
                { "name": "subject", "value": "Re: notes" },
                { "name": "body", "value": body },
            ],
        },
    })
}

#[tokio::test]
async fn a_draft_travels_whole_to_the_users_request() {
    let task = Task::new().await;
    let body = long_body();
    let before = codex_executor::now_millis();
    let confirming = task.confirm("confirm-1", draft_arguments("protected_action", &body));
    let asked = task.asked().await;
    let after = codex_executor::now_millis();
    let review = task
        .session
        .worker_task()
        .await
        .draft_review
        .expect("the draft is put to the user");
    task.answer(REJECT).await;
    confirming.await.expect("the confirmation's task").ok();

    let mut raw_input = review.raw_input.clone();
    let expires_at = raw_input["expires_at"].as_i64().expect("an expiry");
    let hash = raw_input["draft_hash"]
        .as_str()
        .expect("a hash")
        .to_string();
    raw_input
        .as_object_mut()
        .expect("an object")
        .retain(|key, _| key != "expires_at" && key != "draft_hash");
    assert_eq!(
        (review.call_id.as_str(), asked.call_id.as_str(), raw_input),
        (
            "confirm-1",
            "confirm-1",
            json!({
                "authorization_class": "protected_action",
                "message": "Send this reply to Ana?",
                "draft": {
                    "kind": "message",
                    "target": "ana@example.com",
                    "fields": [
                        { "name": "subject", "value": "Re: notes" },
                        { "name": "body", "value": body },
                    ],
                },
            }),
        )
    );
    // The review lasts 30 minutes from when it was asked.
    assert!(
        (before + DRAFT_REVIEW_MILLIS..=after + DRAFT_REVIEW_MILLIS).contains(&expires_at),
        "{expires_at}"
    );
    assert_eq!(hash.len(), 64);
    // The draft as text keeps every field whole.
    assert_eq!(
        review.content,
        format!("Draft message for ana@example.com\n\nsubject:\nRe: notes\n\nbody:\n{body}")
    );
    // Asked or not, the review ends with the answer.
    assert_eq!(task.session.worker_task().await.draft_review, None);
}

#[test]
fn the_hash_is_sha256_of_the_canonical_request() {
    use sha2::Digest;
    let draft = Draft {
        kind: DraftKind::Message,
        target: "Ana in Messages".to_string(),
        fields: vec![DraftField {
            name: "body".to_string(),
            value: "See you at 6.\nBring \"the\" keys — thanks".to_string(),
        }],
    };
    // Keys sorted at every level, no spaces, JSON's own escaping.
    let canonical = "{\"authorization_class\":\"session_approvable_action\",\"draft\":{\"fields\":\
                     [{\"name\":\"body\",\"value\":\"See you at 6.\\nBring \\\"the\\\" keys — \
                     thanks\"}],\"kind\":\"message\",\"target\":\"Ana in Messages\"},\"message\":\
                     \"Send this message to Ana?\"}";
    let expected = format!("{:x}", sha2::Sha256::digest(canonical.as_bytes()));

    assert_eq!(
        draft_hash(
            AuthorizationClass::SessionApprovableAction,
            "Send this message to Ana?",
            &draft
        ),
        expected
    );
    // The hash binds the whole request: another message, class or text is another hash.
    let mut changed = draft.clone();
    changed.fields[0].value.push('!');
    for other in [
        draft_hash(
            AuthorizationClass::ProtectedAction,
            "Send this message to Ana?",
            &draft,
        ),
        draft_hash(
            AuthorizationClass::SessionApprovableAction,
            "Send it?",
            &draft,
        ),
        draft_hash(
            AuthorizationClass::SessionApprovableAction,
            "Send this message to Ana?",
            &changed,
        ),
    ] {
        assert_ne!(other, expected);
    }
}

#[test]
fn an_expired_review_is_not_an_approval() {
    for class in [
        AuthorizationClass::SessionApprovableAction,
        AuthorizationClass::ProtectedAction,
    ] {
        assert_eq!(
            [
                answer(
                    Some(APPROVE_ONCE),
                    class,
                    /*draft*/ true,
                    /*expired*/ true
                ),
                answer(
                    Some(REJECT),
                    class,
                    /*draft*/ true,
                    /*expired*/ true
                ),
                // The executor withdraws an expired request without an answer.
                answer(None, class, /*draft*/ true, /*expired*/ true),
                answer(
                    Some(APPROVE_ONCE),
                    class,
                    /*draft*/ true,
                    /*expired*/ false
                ),
            ],
            [
                Answer::Expired,
                Answer::Expired,
                Answer::Expired,
                Answer::Approved
            ]
        );
    }
    // The model is told to look again and ask again.
    assert!(REVIEW_EXPIRED.contains("do not take the action"));
    assert!(REVIEW_EXPIRED.contains("call request_confirmation again with the current draft"));
}

#[tokio::test]
async fn a_draft_is_asked_even_after_approve_for_the_task() {
    let task = Task::new().await;
    task.session.approve_worker_task().await;

    let confirming = task.confirm(
        "confirm-1",
        draft_arguments("session_approvable_action", "See you at 6."),
    );
    let asked = task.asked().await;
    task.answer(APPROVE_ONCE).await;
    let read = confirming
        .await
        .expect("the confirmation's task")
        .expect("answered");

    assert_eq!(
        (asked.questions[0].question.as_str(), read),
        (
            "Send this reply to Ana?",
            json!({ "decision": "approved" }).to_string()
        )
    );
    // The approval covers the draft's text, until the next confirmation.
    assert_eq!(
        task.session
            .worker_task()
            .await
            .approved_draft
            .map(|draft| draft.values),
        Some(vec!["Re: notes".to_string(), "See you at 6.".to_string()])
    );
}

#[tokio::test]
async fn a_draft_offers_only_approve_once_and_reject() {
    for class in ["session_approvable_action", "protected_action"] {
        let task = Task::new().await;
        let confirming = task.confirm("confirm-1", draft_arguments(class, "See you at 6."));
        let asked = task.asked().await;
        // An answer it does not offer approves nothing, the task included.
        task.answer(APPROVE_FOR_TASK).await;
        let read = confirming
            .await
            .expect("the confirmation's task")
            .expect("answered");
        let state = task.session.worker_task().await;

        assert_eq!(
            (
                labels(&asked),
                read,
                state.approved_for_task,
                state.approved_draft
            ),
            (
                vec![APPROVE_ONCE.to_string(), REJECT.to_string()],
                json!({ "decision": "denied" }).to_string(),
                false,
                None,
            ),
            "{class}"
        );
    }
}

#[tokio::test]
async fn routine_confirmations_still_honour_approve_for_the_task() {
    let task = Task::new().await;
    let routine = json!({
        "authorization_class": "session_approvable_action",
        "message": "Archive the newsletter?",
    });
    let first = task.confirm("confirm-1", routine.clone());
    let asked = task.asked().await;
    task.answer(APPROVE_FOR_TASK).await;
    let first = first.await.expect("the confirmation's task");

    // The next routine action goes ahead without asking.
    let second = tokio::time::timeout(WAIT, task.confirm("confirm-2", routine))
        .await
        .expect("answered without asking")
        .expect("the confirmation's task");

    assert_eq!(
        (labels(&asked), first, second, task.asked_since()),
        (
            vec![
                APPROVE_ONCE.to_string(),
                APPROVE_FOR_TASK.to_string(),
                REJECT.to_string()
            ],
            Ok(json!({ "decision": "approved" }).to_string()),
            Ok(json!({ "decision": "approved" }).to_string()),
            false,
        )
    );
}

#[tokio::test]
async fn an_approved_draft_lasts_until_the_next_confirmation() {
    let task = Task::new().await;
    task.confirmed(
        "confirm-1",
        draft_arguments("protected_action", "See you at 6."),
        APPROVE_ONCE,
    )
    .await;
    let approved = task.session.worker_task().await.approved_draft;

    let next = task.confirm(
        "confirm-2",
        json!({ "authorization_class": "protected_action", "message": "Delete the thread?" }),
    );
    task.asked().await;
    let during_the_next = task.session.worker_task().await.approved_draft;
    task.answer(REJECT).await;
    next.await.expect("the confirmation's task").ok();

    assert_eq!(
        (
            approved.map(|draft| draft.values),
            during_the_next,
            task.session.worker_task().await.approved_draft,
        ),
        (
            Some(vec!["Re: notes".to_string(), "See you at 6.".to_string()]),
            None,
            None,
        )
    );
}

#[test]
fn the_spec_describes_the_draft() {
    let ToolSpec::Function(tool) = HANDLER.spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");

    assert_eq!(
        (
            schema["properties"]["draft"]["description"].as_str(),
            schema["properties"]["draft"]["required"].clone(),
            schema["properties"]["draft"]["properties"]["kind"]["enum"].clone(),
            schema["required"].clone(),
        ),
        (
            Some(
                "The exact content the action will send, post, submit or book, for the user to \
                 review whole: what it is, where it goes, and each part with its whole text. A \
                 confirmation with a draft can only be approved once. After approval, only this \
                 text can be entered, each field in one piece, until the next confirmation or \
                 until the review expires 30 minutes after asking."
            ),
            json!(["kind", "target", "fields"]),
            json!(["message", "post", "form", "booking", "other"]),
            json!(["authorization_class", "message"]),
        )
    );
    assert!(
        tool.description.ends_with(
            "When the action sends, posts, submits or books content, pass that exact content as \
             draft."
        ),
        "{}",
        tool.description
    );
}
