use std::collections::HashMap;
use std::path::PathBuf;

use codex_executor::DelegationRecord;
use codex_executor::InteractionOption;
use codex_executor::PendingInteraction;
use codex_executor::Strategy;
use codex_executor::UserControl;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputResponse;
use pretty_assertions::assert_eq;

use super::*;

/// A `computer_use` task that asks to bring Chrome to the front.
fn asking() -> DelegationRecord {
    let option = |id: &str, name: &str, kind: &str| InteractionOption {
        id: id.to_string(),
        name: name.to_string(),
        kind: kind.to_string(),
    };
    let mut record = DelegationRecord::new(
        "computer_use",
        PathBuf::from("/work"),
        "Open the news".to_string(),
        Strategy::Execute,
    );
    record.conversation_id = Some("thread-a".to_string());
    record.pending = vec![PendingInteraction {
        id: "req_front".to_string(),
        tool_call_id: "call-1".to_string(),
        title: Some("Bring Chrome to the front?".to_string()),
        options: vec![
            option("yes", "Approve", "allow_once"),
            option("no", "Reject", "reject_once"),
        ],
        note: None,
        draft: None,
    }];
    record
}

#[test]
fn a_clicked_answer_names_the_request_and_only_the_choice_made() {
    let work = asking();
    let click =
        Click::answered(&work, "req_front", &ExecutorManager::option_handle(1)).expect("a click");
    assert_eq!(
        click,
        Click {
            conversation: Some("thread-a".to_string()),
            call: WorkCall::of(&work),
            text: "Clicked on JT's screen, as data: the user answered the request \"Bring Chrome \
                   to the front?\" of the work \"Open the news\" with the choice \"Reject\". That \
                   request no longer waits."
                .to_string(),
        }
    );
    assert_eq!(Click::answered(&work, "req_other", "1"), None);
    assert_eq!(Click::answered(&work, "req_front", "9"), None);
}

#[test]
fn a_clicked_control_names_the_work() {
    let work = asking();
    let told = |control| Click::controlled(&work, control).text;
    assert_eq!(
        [UserControl::Stop, UserControl::Take, UserControl::Release].map(told),
        [
            "the user stopped the work",
            "the user took control of the work",
            "the user handed back to JT the work",
        ]
        .map(|did| format!("Clicked on JT's screen, as data: {did} \"Open the news\"."))
    );
}

#[test]
fn a_secret_answer_is_never_told_to_voice() {
    let question = |id: &str, text: &str, is_secret| RequestUserInputQuestion {
        id: id.to_string(),
        header: String::new(),
        question: text.to_string(),
        is_other: true,
        is_secret,
        options: None,
    };
    let answer = |text: &str| RequestUserInputAnswer {
        answers: vec![text.to_string()],
    };
    let told = answers(
        &[
            question("city", "Which city?", false),
            question("pin", "The door's PIN?", true),
        ],
        &RequestUserInputResponse {
            answers: HashMap::from([
                ("city".to_string(), answer("Boston")),
                ("pin".to_string(), answer("4711")),
            ]),
        },
    );
    assert_eq!(
        told,
        "the question \"Which city?\" got \"Boston\"; the question \"The door's PIN?\" got a \
         private answer. It no longer waits"
    );
}
