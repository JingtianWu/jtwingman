//! What the user clicks to answer or direct JT. A click stops what voice says, as a typed message
//! does, but asks for no reply: the screen shows it. Voice's context learns what was clicked, as
//! data, so voice neither asks again nor says that it still waits. A click approves nothing but
//! what was clicked, and cancels none of the work under way.

use std::path::Path;

use codex_executor::DelegationRecord;
use codex_executor::ExecutorManager;
use codex_executor::UserControl;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputResponse;

use crate::executor_notices::WorkCall;
use crate::executor_notices::beginning;

/// How much of the request, the work and the choice voice's context is told.
const REQUEST_CHARS: usize = 300;
const WORK_CHARS: usize = 200;
const CHOICE_CHARS: usize = 200;
/// The most one click's data holds, whatever it answered.
const CLICK_CHARS: usize = 2_000;

/// Something the user clicked, for the voice of the conversation it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Click {
    /// None when it concerns every conversation.
    conversation: Option<String>,
    call: WorkCall,
    text: String,
}

impl Click {
    /// The user chose the option whose handle is `option_id` for request `request_id`, which
    /// `work` was waiting on; none when `work` had no such request or option.
    pub fn answered(work: &DelegationRecord, request_id: &str, option_id: &str) -> Option<Self> {
        let request = work
            .pending
            .iter()
            .find(|request| request.id == request_id)?;
        let (_, option) = request
            .options
            .iter()
            .enumerate()
            .find(|(position, _)| ExecutorManager::option_handle(*position) == option_id)?;
        let title = request.title.as_deref().unwrap_or("an action");
        Some(Self::about(
            work,
            format!(
                "the user answered the request \"{}\" of the work \"{}\" with the choice \"{}\". \
                 That request no longer waits",
                beginning(title, REQUEST_CHARS),
                beginning(&work.instruction, WORK_CHARS),
                beginning(&option.name, CHOICE_CHARS),
            ),
        ))
    }

    /// The user gave `work` the control `control`.
    pub fn controlled(work: &DelegationRecord, control: UserControl) -> Self {
        let did = match control {
            UserControl::Pause => "paused",
            UserControl::Resume => "resumed",
            UserControl::Stop => "stopped",
            UserControl::Retry => "retried",
            UserControl::Take => "took control of",
            UserControl::Release => "handed back to JT",
        };
        Self::about(
            work,
            format!(
                "the user {did} the work \"{}\"",
                beginning(&work.instruction, WORK_CHARS)
            ),
        )
    }

    /// The user paused everything, or resumed it.
    pub fn everything(paused: bool) -> Self {
        let did = if paused { "paused" } else { "resumed" };
        Self {
            conversation: None,
            call: WorkCall::everything(),
            text: on_screen(&format!("the user {did} all background work")),
        }
    }

    fn about(work: &DelegationRecord, what: String) -> Self {
        Self {
            conversation: work.conversation_id.clone(),
            call: WorkCall::of(work),
            text: on_screen(&what),
        }
    }

    /// An approval or a question of the conversation's own turn, put by call `call_id`, was
    /// answered.
    pub(crate) fn in_turn(conversation: String, call_id: &str, what: &str) -> Self {
        Self {
            conversation: Some(conversation),
            call: WorkCall::question(call_id),
            text: on_screen(what),
        }
    }
}

fn on_screen(what: &str) -> String {
    format!(
        "Clicked on JT's screen, as data: {}.",
        beginning(what, CLICK_CHARS)
    )
}

/// The answers given to `questions`, as data. An answer the user typed as a secret is not told.
pub(crate) fn answers(
    questions: &[RequestUserInputQuestion],
    response: &RequestUserInputResponse,
) -> String {
    let answered = questions
        .iter()
        .map(|question| {
            let answer = match response.answers.get(&question.id) {
                Some(_) if question.is_secret => "a private answer".to_string(),
                Some(answer) if !answer.answers.is_empty() => format!(
                    "\"{}\"",
                    beginning(&answer.answers.join(", "), CHOICE_CHARS)
                ),
                Some(_) | None => "no answer".to_string(),
            };
            format!(
                "the question \"{}\" got {answer}",
                beginning(&question.question, REQUEST_CHARS)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("{answered}. It no longer waits")
}

/// The user clicked an answer or a control in `data_folder`'s JT: the voice running there stops
/// what it says, and the voice of the click's conversation learns of `click`. With none, voice
/// only stops: the click's outcome is not known yet, or it was refused.
pub async fn user_clicked(data_folder: &Path, click: Option<&Click>) {
    for session in crate::executor_notices::voices_in(data_folder).await {
        let told = click.filter(|click| {
            click
                .conversation
                .as_ref()
                .is_none_or(|conversation| *conversation == session.thread_id.to_string())
        });
        crate::realtime_conversation::handle_click(
            &session,
            told.map(|click| (click.call.clone(), click.text.clone())),
        )
        .await;
    }
}

#[cfg(test)]
#[path = "clicks_tests.rs"]
mod tests;
