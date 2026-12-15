use super::Handover;
use super::Next;
use super::State;
use pretty_assertions::assert_eq;

fn start(state: &mut State) -> String {
    let (next, handover) = state.hand_over(format!("call-{}", state.next_seq + 1));
    assert_eq!(handover, Handover::Started);
    let Next::Start(turn_id) = next else {
        panic!("an idle reasoning starts: {next:?}");
    };
    turn_id
}

fn unresolved(state: &State) -> Vec<u64> {
    state.requests.iter().map(|request| request.seq).collect()
}

#[test]
fn a_hand_over_before_anything_is_accepted_restarts_with_both_requests() {
    let mut state = State::default();
    let first = start(&mut state);
    state.begin_sampling(&first);

    let (next, handover) = state.hand_over(format!("call-{}", state.next_seq + 1));
    let Next::Restart { cancelled, next } = next else {
        panic!("nothing was accepted: {next:?}");
    };
    assert_eq!(
        (handover, cancelled.as_str(), next == first),
        (Handover::Joined, first.as_str(), false)
    );
    // The cancelled turn's output is refused; the new one sees both requests.
    assert!(state.accept(&first).is_none());
    assert_eq!(unresolved(&state), vec![1, 2]);
    state.begin_sampling(&next);
    assert_eq!(
        state.accept(&next),
        Some(vec!["call-1".into(), "call-2".into()])
    );
    assert_eq!(unresolved(&state), Vec::<u64>::new());
}

#[test]
fn a_hand_over_after_an_accepted_tool_call_continues_the_turn() {
    let mut state = State::default();
    let turn = start(&mut state);
    state.begin_sampling(&turn);
    assert!(state.accept(&turn).is_some());

    let (next, handover) = state.hand_over(format!("call-{}", state.next_seq + 1));
    assert_eq!((next, handover), (Next::Continue, Handover::Joined));
    // The turn's next sampling request sees the new request and settles it.
    state.begin_sampling(&turn);
    assert!(state.accept(&turn).is_some());
    assert_eq!(state.finished(&turn), None);
    assert_eq!(unresolved(&state), Vec::<u64>::new());
}

/// The same user message is handed over once, whether reasoning works on it or has answered it,
/// unless that reasoning was interrupted before it accepted anything. New words are new.
#[test]
fn one_user_message_is_claimed_once_unless_its_reasoning_was_interrupted() {
    let mut state = State::default();
    assert_eq!(state.claim("words", "call-1"), None);
    let turn = start(&mut state);
    assert_eq!(state.claim("words", "again"), Some(Handover::Joined));

    state.begin_sampling(&turn);
    state.aborted(&turn);
    assert_eq!(state.claim("words", "call-2"), None);
    let turn = start(&mut state);
    state.begin_sampling(&turn);
    assert!(state.accept(&turn).is_some());
    assert_eq!(state.finished(&turn), None);
    assert_eq!(state.claim("words", "again"), Some(Handover::Answered));
    assert_eq!(state.claim("newer words", "call-3"), None);
}

#[test]
fn a_request_the_finished_turn_never_saw_starts_the_next_inference() {
    let mut state = State::default();
    let turn = start(&mut state);
    state.begin_sampling(&turn);
    assert!(state.accept(&turn).is_some());
    let (next, _) = state.hand_over(format!("call-{}", state.next_seq + 1));
    assert_eq!(next, Next::Continue);

    let following = state
        .finished(&turn)
        .expect("an inference for the new request");
    assert_ne!(following, turn);
    assert_eq!(unresolved(&state), vec![2]);
}

#[test]
fn a_quiet_end_answers_only_hand_overs_accepted_by_its_inference() {
    let delegation = super::ReasoningDelegation::default();
    let turn = start(&mut delegation.lock());
    delegation.begin_sampling(&turn);
    delegation.accept(&turn).unwrap();
    let (next, _) = delegation.lock().hand_over("second".to_string());
    assert_eq!(next, Next::Continue);
    assert_eq!(
        delegation.answered_requests(&turn),
        vec!["call-1".to_string()]
    );
    assert!(delegation.answered_requests("another-turn").is_empty());

    // A follow-up can end quietly after an earlier step accepted the first request.
    delegation.begin_sampling(&turn);
    assert_eq!(
        delegation.answered_requests(&turn),
        vec!["call-1".to_string()]
    );
    delegation.accept(&turn).unwrap();
    assert_eq!(
        delegation.answered_requests(&turn),
        vec!["call-1".to_string(), "second".to_string()]
    );
    assert_eq!(delegation.lock().finished(&turn), None);
    assert!(delegation.answered_requests(&turn).is_empty());
}

#[test]
fn an_aborted_turn_leaves_its_requests_unresolved_until_the_next_hand_over() {
    let mut state = State::default();
    let turn = start(&mut state);
    state.begin_sampling(&turn);
    state.aborted(&turn);
    assert_eq!(unresolved(&state), vec![1]);

    let next = start(&mut state);
    assert_ne!(next, turn);
    assert_eq!(unresolved(&state), vec![1, 2]);
}

#[test]
fn a_turn_that_is_not_the_inference_is_not_affected() {
    let mut state = State::default();
    assert!(state.accept("someone-elses-turn").is_some());
    assert_eq!(state.finished("someone-elses-turn"), None);
}

#[test]
fn a_failure_before_sampling_does_not_restart_the_same_requests() {
    let mut state = State::default();
    let turn = start(&mut state);
    assert_eq!(state.finished(&turn), None);
    assert_eq!(unresolved(&state), vec![1]);
    assert!(state.inference.is_none());
}

#[test]
fn only_requests_that_outlived_their_reasoning_count_as_interrupted() {
    let mut state = State::default();
    assert!(
        state.interrupted(),
        "requests left with no reasoning running"
    );

    // The first hand-over starts reasoning for itself.
    let first = start(&mut state);
    assert!(!state.interrupted());
    state.begin_sampling(&first);

    // A second one replaces reasoning that accepted nothing: the first was interrupted.
    let (Next::Restart { next, .. }, _) = state.hand_over("second".to_string()) else {
        panic!("nothing was accepted");
    };
    assert!(state.interrupted());
    state.begin_sampling(&next);
    assert!(state.accept(&next).is_some());
    assert!(!state.interrupted());

    // A request joining reasoning at work, then taken by the next inference, was not.
    let (Next::Continue, _) = state.hand_over("third".to_string()) else {
        panic!("reasoning accepted output");
    };
    assert!(!state.interrupted());
    let following = state
        .finished(&next)
        .expect("an inference for the third request");
    assert_ne!(following, next);
    assert!(!state.interrupted());
}

/// What voice says when reasoning asks `questions`, each an id, a question and its labels.
fn notice_asking(questions: &[(&str, &str, &[&str])]) -> Option<String> {
    use codex_protocol::protocol::EventMsg;
    use codex_protocol::request_user_input::RequestUserInputEvent;
    use codex_protocol::request_user_input::RequestUserInputQuestion;
    use codex_protocol::request_user_input::RequestUserInputQuestionOption;

    super::notice_for(&EventMsg::RequestUserInput(RequestUserInputEvent {
        call_id: "call-mcp".to_string(),
        turn_id: "turn".to_string(),
        questions: questions
            .iter()
            .map(|(id, question, labels)| RequestUserInputQuestion {
                id: id.to_string(),
                header: "Approve tool call?".to_string(),
                question: question.to_string(),
                is_other: false,
                is_secret: false,
                options: Some(
                    labels
                        .iter()
                        .map(|label| RequestUserInputQuestionOption {
                            label: label.to_string(),
                            description: String::new(),
                        })
                        .collect(),
                ),
            })
            .collect(),
        is_blocking: true,
        auto_resolution_ms: None,
    }))
}

#[test]
fn the_notice_puts_the_question() {
    let gate = "tool_call_approval_call-mcp";
    let asked = "Allow the mail MCP server to run tool \"send\"?\n\n{\"to\":\"sam\"}";
    // With this session offered: the question, then its choices; never the call's arguments.
    assert_eq!(
        notice_asking(&[(
            gate,
            asked,
            &["Allow", "Allow for this session", "Always allow", "Deny"],
        )]),
        Some(
            "Allow the mail MCP server to run tool \"send\"? You can approve this once, approve \
             for this session, or cancel."
                .to_string()
        )
    );
    // Without it: the question alone.
    assert_eq!(
        notice_asking(&[(gate, asked, &["Allow", "Deny"])]),
        Some("Allow the mail MCP server to run tool \"send\"?".to_string())
    );
    // A question that isn't the gate's stays in the app.
    assert_eq!(
        notice_asking(&[("color", "Which color?", &["Red", "Blue"])]),
        Some("I need your input. Please respond in the app.".to_string())
    );
}

/// What voice learns of `change`, as `delegate`, `turn_finished` and `turn_aborted` tell it.
fn told<T>(
    state: &mut State,
    change: impl FnOnce(&mut State) -> T,
) -> (T, Option<crate::realtime_conversation::ReasoningAnswer>) {
    let was_working = state.inference.is_some();
    let outcome = change(state);
    (outcome, state.answer_changed(was_working))
}

#[test]
fn voice_learns_only_a_first_hand_over_and_the_last_turns_end() {
    use crate::realtime_conversation::ReasoningAnswer;
    let mut state = State::default();
    let (turn, answer) = told(&mut state, start);
    assert_eq!(answer, Some(ReasoningAnswer::Pending(1)));
    state.begin_sampling(&turn);
    assert!(state.accept(&turn).is_some());

    // A second hand-over joins the work: nothing changes for voice.
    let ((next, _), answer) = told(&mut state, |state| state.hand_over("second".to_string()));
    assert_eq!((next, answer), (Next::Continue, None));

    // The turn ends and the next inference takes the request it never saw: no end between.
    let (following, answer) = told(&mut state, |state| state.finished(&turn));
    let following = following.expect("the next inference");
    assert_eq!(answer, None);
    state.begin_sampling(&following);
    let (_, answer) = told(&mut state, |state| state.finished(&following));
    assert_eq!(answer, Some(ReasoningAnswer::Ended(2)));
}

#[test]
fn an_aborted_or_failed_start_ends_the_hold() {
    use crate::realtime_conversation::ReasoningAnswer;
    let mut state = State::default();
    // A replaced inference is aborted, but the one replacing it still works.
    let (first, _) = told(&mut state, start);
    state.begin_sampling(&first);
    let ((next, _), answer) = told(&mut state, |state| state.hand_over("second".to_string()));
    let Next::Restart { cancelled, next } = next else {
        panic!("nothing was accepted: {next:?}");
    };
    assert_eq!(answer, None);
    let (_, answer) = told(&mut state, |state| state.aborted(&cancelled));
    assert_eq!(answer, None);
    // A turn that fails to start is aborted too.
    let (_, answer) = told(&mut state, |state| state.aborted(&next));
    assert_eq!(answer, Some(ReasoningAnswer::Ended(2)));
    let (turn, answer) = told(&mut state, start);
    assert_eq!(answer, Some(ReasoningAnswer::Pending(3)));
    state.begin_sampling(&turn);
    let (_, answer) = told(&mut state, |state| state.aborted(&turn));
    assert_eq!(answer, Some(ReasoningAnswer::Ended(4)));
}
