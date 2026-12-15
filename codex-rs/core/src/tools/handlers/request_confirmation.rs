//! A background agent's pause before a consequential action: the user approves it once, approves routine actions for the rest of
//! the task, or rejects it. A protected action can only be approved once.
//!
//! When the action sends, posts, submits or books content, the agent passes that content whole as a
//! draft: the request carries it uncut with a SHA-256 hash of the canonical request and an expiry
//! 30 minutes after it is asked. A draft can only be approved once, whatever the task's earlier
//! approval, and its approval lets the task enter only the draft's text until its next confirmation
//! or the review's expiry.

use std::collections::BTreeMap;

use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const TOOL_NAME: &str = "request_confirmation";
/// The one question a confirmation asks.
pub(crate) const QUESTION_ID: &str = "confirmation";
pub(crate) const APPROVE_ONCE: &str = "Approve once";
pub(crate) const APPROVE_FOR_TASK: &str = "Approve for this task";
pub(crate) const REJECT: &str = "Reject";

/// How long the user has to review a draft.
pub(crate) const DRAFT_REVIEW_MILLIS: i64 = 30 * 60 * 1000;

/// What the model reads when the user's answer to a draft came after its review expired.
pub(crate) const REVIEW_EXPIRED: &str = "This review expired before the user approved it, so do \
     not take the action. Look at the target again, then call request_confirmation again with \
     the current draft.";

/// What `request_confirmation`'s `draft` parameter tells the model.
pub(crate) const DRAFT_DESCRIPTION: &str = "The exact content the action will send, post, submit \
     or book, for the user to review whole: what it is, where it goes, and each part with its \
     whole text. A confirmation with a draft can only be approved once. After approval, only this \
     text can be entered, each field in one piece, until the next confirmation or until the \
     review expires 30 minutes after asking.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AuthorizationClass {
    SessionApprovableAction,
    ProtectedAction,
}

/// What a draft's content is.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DraftKind {
    Message,
    Post,
    Form,
    Booking,
    Other,
}

/// The content an action would send, post, submit or book, exactly as it would go out: the
/// agent's words, for the user to review.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
    pub(crate) kind: DraftKind,
    /// The recipient, site or place it goes to.
    pub(crate) target: String,
    /// The whole content, each part with its exact text.
    pub(crate) fields: Vec<DraftField>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftField {
    pub(crate) name: String,
    pub(crate) value: String,
}

/// A draft put to the user: the request the agent's confirmation carries to them, by its call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftReview {
    /// The confirmation's call.
    pub(crate) call_id: String,
    /// The request whole: the class, the message, the draft, its hash and its expiry.
    pub(crate) raw_input: Value,
    /// The draft as text.
    pub(crate) content: String,
    pub(crate) values: Vec<String>,
    pub(crate) expires_at: i64,
}

impl DraftReview {
    /// The review of `draft`, asked by call `call_id` at `asked_at` (Unix milliseconds).
    pub(crate) fn new(
        call_id: &str,
        class: AuthorizationClass,
        message: &str,
        draft: &Draft,
        asked_at: i64,
    ) -> Self {
        let expires_at = asked_at.saturating_add(DRAFT_REVIEW_MILLIS);
        let mut raw_input = request(class, message, draft);
        raw_input["draft_hash"] = json!(draft_hash(class, message, draft));
        raw_input["expires_at"] = json!(expires_at);
        Self {
            call_id: call_id.to_string(),
            raw_input,
            content: draft_content(draft),
            values: draft
                .fields
                .iter()
                .map(|field| field.value.clone())
                .collect(),
            expires_at,
        }
    }

    /// What the user's approval of this review lets the task enter.
    pub(crate) fn approved(&self) -> ApprovedDraft {
        ApprovedDraft {
            values: self.values.clone(),
            expires_at: self.expires_at,
        }
    }
}

/// A draft the user approved: until the task's next confirmation or the review's expiry, the
/// only text the task may enter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApprovedDraft {
    pub(crate) values: Vec<String>,
    pub(crate) expires_at: i64,
}

impl ApprovedDraft {
    /// Whether the approval still holds at `now` (Unix milliseconds).
    pub(crate) fn holds_at(&self, now: i64) -> bool {
        !codex_executor::review_expired(self.expires_at, now)
    }

    /// Whether `text` is one of the draft's field values, with or without one trailing line
    /// break.
    pub(crate) fn covers(&self, text: &str) -> bool {
        let without_break = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .or_else(|| text.strip_suffix('\r'));
        self.values
            .iter()
            .any(|value| text == value || without_break == Some(value.as_str()))
    }
}

/// The request a draft's hash binds: its class, message and draft.
fn request(class: AuthorizationClass, message: &str, draft: &Draft) -> Value {
    json!({
        "authorization_class": class,
        "message": message,
        "draft": draft,
    })
}

/// SHA-256, in hex, of the canonical JSON of the request `{authorization_class, message, draft}`:
/// keys sorted, no spaces.
pub(crate) fn draft_hash(class: AuthorizationClass, message: &str, draft: &Draft) -> String {
    use sha2::Digest;
    let canonical = canonical_json(&request(class, message, draft));
    format!("{:x}", sha2::Sha256::digest(canonical.as_bytes()))
}

/// `value` as JSON with its keys sorted and no spaces.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries = map.iter().collect::<Vec<_>>();
            entries.sort_by_key(|(key, _)| *key);
            let entries = entries
                .into_iter()
                .map(|(key, value)| {
                    format!("{}:{}", Value::String(key.clone()), canonical_json(value))
                })
                .collect::<Vec<_>>();
            format!("{{{}}}", entries.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => other.to_string(),
    }
}

/// The draft as text: what it is and where it goes, then each field's name and whole text.
fn draft_content(draft: &Draft) -> String {
    let kind = serde_json::to_value(draft.kind)
        .ok()
        .and_then(|kind| kind.as_str().map(str::to_string))
        .unwrap_or_default();
    let mut content = format!("Draft {kind} for {}", draft.target);
    for field in &draft.fields {
        content.push_str(&format!("\n\n{}:\n{}", field.name, field.value));
    }
    content
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    authorization_class: AuthorizationClass,
    message: String,
    #[serde(default)]
    draft: Option<Draft>,
}

pub(crate) struct RequestConfirmationHandler;

impl ToolExecutor<ToolInvocation> for RequestConfirmationHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        let mut draft = JsonSchema::object(
            BTreeMap::from([
                (
                    "kind".to_string(),
                    JsonSchema::string_enum(
                        vec![
                            json!("message"),
                            json!("post"),
                            json!("form"),
                            json!("booking"),
                            json!("other"),
                        ],
                        Some("What the content is.".to_string()),
                    ),
                ),
                (
                    "target".to_string(),
                    JsonSchema::string(Some(
                        "Where it goes: the recipient, site or place.".to_string(),
                    )),
                ),
                (
                    "fields".to_string(),
                    JsonSchema::array(
                        JsonSchema::object(
                            BTreeMap::from([
                                ("name".to_string(), JsonSchema::string(None)),
                                (
                                    "value".to_string(),
                                    JsonSchema::string(Some(
                                        "The field's exact, whole text.".to_string(),
                                    )),
                                ),
                            ]),
                            Some(vec!["name".to_string(), "value".to_string()]),
                            Some(false.into()),
                        ),
                        Some("Each part of the content, such as a subject and a body.".to_string()),
                    ),
                ),
            ]),
            Some(vec![
                "kind".to_string(),
                "target".to_string(),
                "fields".to_string(),
            ]),
            Some(false.into()),
        );
        draft.description = Some(DRAFT_DESCRIPTION.to_string());
        let properties = BTreeMap::from([
            (
                "authorization_class".to_string(),
                JsonSchema::string_enum(
                    vec![json!("session_approvable_action"), json!("protected_action")],
                    Some(
                        "Confirmation category. session_approvable_action is eligible for approval \
                         for the rest of the task; protected_action requires one-time approval \
                         and cannot be approved for the task."
                            .to_string(),
                    ),
                ),
            ),
            ("message".to_string(), JsonSchema::string(None)),
            ("draft".to_string(), draft),
        ]);
        ToolSpec::Function(FunctionTool {
            name: TOOL_NAME.to_string(),
            description: "Pause immediately before an action requiring user confirmation. Use \
                          session_approvable_action only for actions eligible for approval for \
                          the rest of the task. Use protected_action for serious, high-stakes \
                          actions that may only be approved once. Never request confirmation for \
                          ordinary, low-risk application interactions. Do not use this for \
                          clarification, permissions, authentication, or user-only input. When \
                          the action sends, posts, submits or books content, pass that exact \
                          content as draft."
                .to_string(),
            strict: false,
            deferred: false,
            parameters: JsonSchema::object(
                properties,
                Some(vec![
                    "authorization_class".to_string(),
                    "message".to_string(),
                ]),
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
            let ToolInvocation {
                session,
                turn,
                call_id,
                payload,
                ..
            } = invocation;
            // The task's next confirmation ends what an approved draft let it enter.
            session.end_worker_draft().await;
            let ToolPayload::Function { arguments } = &payload else {
                return Err(invalid_arguments("expected function arguments"));
            };
            let args: Args = parse_arguments(arguments)?;
            let message = args.message.trim().to_string();
            if message.is_empty() {
                return Err(invalid_arguments("message must not be empty"));
            }
            if let Some(draft) = &args.draft {
                if draft.target.trim().is_empty() {
                    return Err(invalid_arguments("draft.target must not be empty"));
                }
                if draft.fields.is_empty() {
                    return Err(invalid_arguments(
                        "draft.fields must hold the content's whole text",
                    ));
                }
            }
            let approved = ask(
                &session,
                &turn,
                call_id,
                args.authorization_class,
                message,
                args.draft.as_ref(),
            )
            .await?;
            Ok(decision(if approved { "approved" } else { "denied" }))
        })
    }
}

/// How the user's answer to a confirmation counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Approved,
    /// Approved, with the task's routine actions for the rest of the task.
    ApprovedForTask,
    Denied,
    /// The draft's review expired before the answer: no approval.
    Expired,
    /// No answer came.
    Cancelled,
}

/// The options a confirmation of `class` offers: a protected action, or one with a draft, can
/// only be approved once.
pub(crate) fn options(class: AuthorizationClass, draft: bool) -> Vec<&'static str> {
    if class == AuthorizationClass::ProtectedAction || draft {
        vec![APPROVE_ONCE, REJECT]
    } else {
        vec![APPROVE_ONCE, APPROVE_FOR_TASK, REJECT]
    }
}

/// How the option `chosen`, if any came, answers a confirmation of `class`, with a draft whose
/// review expired or not: an answer after the review's expiry approves nothing.
pub(crate) fn answer(
    chosen: Option<&str>,
    class: AuthorizationClass,
    draft: bool,
    expired: bool,
) -> Answer {
    if expired {
        return Answer::Expired;
    }
    match chosen {
        None => Answer::Cancelled,
        Some(APPROVE_ONCE) => Answer::Approved,
        Some(APPROVE_FOR_TASK) if options(class, draft).contains(&APPROVE_FOR_TASK) => {
            Answer::ApprovedForTask
        }
        Some(_) => Answer::Denied,
    }
}

/// Asks the user to confirm a background agent's action of `class`, with the content it would
/// send as `draft`, unless they approved its routine actions for the task and there is no
/// draft; whether they approved it. An approved draft is all the task may enter until its next
/// confirmation or the review's expiry.
pub(crate) async fn ask(
    session: &Session,
    turn: &TurnContext,
    call_id: String,
    class: AuthorizationClass,
    message: String,
    draft: Option<&Draft>,
) -> Result<bool, FunctionCallError> {
    let protected = class == AuthorizationClass::ProtectedAction;
    // Routine actions the user approved for the task go ahead without asking again; content to
    // send is always shown.
    if !protected && draft.is_none() && session.worker_task().await.approved_for_task {
        return Ok(true);
    }
    let review = draft.map(|draft| {
        DraftReview::new(
            &call_id,
            class,
            &message,
            draft,
            codex_executor::now_millis(),
        )
    });
    session.set_worker_draft_review(review.clone()).await;
    let args = RequestUserInputArgs {
        questions: vec![RequestUserInputQuestion {
            id: QUESTION_ID.to_string(),
            header: "Confirm".to_string(),
            question: message,
            is_other: false,
            is_secret: false,
            options: Some(
                options(class, review.is_some())
                    .into_iter()
                    .map(option)
                    .collect(),
            ),
        }],
        is_blocking: true,
        auto_resolution_ms: None,
    };
    let answered = session.request_user_input(turn, call_id, args).await;
    session.set_worker_draft_review(None).await;
    let expired = review.as_ref().is_some_and(|review| {
        codex_executor::review_expired(review.expires_at, codex_executor::now_millis())
    });
    let chosen = answered.map(|answered| {
        answered
            .response
            .answers
            .get(QUESTION_ID)
            .and_then(|answer| answer.answers.first())
            .cloned()
            .unwrap_or_default()
    });
    match answer(chosen.as_deref(), class, review.is_some(), expired) {
        Answer::Approved => {
            if let Some(review) = &review {
                session.approve_worker_draft(review.approved()).await;
            }
            Ok(true)
        }
        Answer::ApprovedForTask => {
            session.approve_worker_task().await;
            Ok(true)
        }
        Answer::Denied => Ok(false),
        Answer::Expired => Err(FunctionCallError::RespondToModel(
            REVIEW_EXPIRED.to_string(),
        )),
        Answer::Cancelled => Err(FunctionCallError::RespondToModel(
            "The confirmation was cancelled before the user answered; do not take the action."
                .to_string(),
        )),
    }
}

fn option(label: &str) -> RequestUserInputQuestionOption {
    RequestUserInputQuestionOption {
        label: label.to_string(),
        description: String::new(),
    }
}

fn decision(decision: &str) -> Box<dyn crate::tools::context::ToolOutput> {
    boxed_tool_output(FunctionToolOutput::from_text(
        json!({ "decision": decision }).to_string(),
        Some(true),
    ))
}

impl CoreToolRuntime for RequestConfirmationHandler {}

#[cfg(test)]
#[path = "request_confirmation_tests.rs"]
mod tests;
