use pretty_assertions::assert_eq;

use super::*;

#[test]
fn a_reply_runs_its_first_call_and_refuses_the_rest() {
    let mut steps = VoiceSteps::new();
    assert_eq!(steps.admit("clock__curr_time", "call_1"), Admission::Run);
    assert!(matches!(
        steps.admit("clock__curr_time", "call_2"),
        Admission::Refuse(_)
    ));
    let _ = steps.finished("call_1", ToolEnd::Succeeded);
    assert!(steps.advance());
    assert_eq!(steps.kind(), &StepKind::Act);
}

#[test]
fn three_more_replies_after_a_tool_then_a_report_whose_calls_are_refused() {
    let mut steps = VoiceSteps::new();
    for index in 0..4 {
        let call_id = format!("call_{index}");
        assert_eq!(steps.admit("clock__curr_time", &call_id), Admission::Run);
        let _ = steps.finished(&call_id, ToolEnd::Succeeded);
        assert!(steps.advance());
    }
    assert_eq!(
        steps.kind(),
        &StepKind::Report {
            limit_reached: true
        }
    );
    assert!(matches!(
        steps.admit("clock__curr_time", "call_report"),
        Admission::Refuse(_)
    ));
    // One more chance to report, then the turn ends.
    assert!(steps.advance());
    steps.admit("clock__curr_time", "call_again");
    assert!(!steps.advance());
}

#[test]
fn waiting_for_the_user_ends_the_turn_unless_the_reply_spoke() {
    let mut steps = VoiceSteps::new();
    assert_eq!(steps.admit("wait_for_user", "wait_1"), Admission::Run);
    let _ = steps.finished("wait_1", ToolEnd::Succeeded);
    assert!(!steps.advance());

    let mut spoken = VoiceSteps::new();
    spoken.spoke();
    assert!(matches!(
        spoken.admit("wait_for_user", "wait_2"),
        Admission::Refuse(_)
    ));
}

#[test]
fn new_input_starts_new_steps() {
    let mut steps = VoiceSteps::new();
    steps.admit("manage_delegation", "call_1");
    let _ = steps.finished("call_1", ToolEnd::Failed);
    assert!(steps.advance());
    assert!(matches!(steps.kind(), StepKind::Report { .. }));
    steps.new_input(1);
    assert_eq!(steps.kind(), &StepKind::Act);
}

/// Background work's news starts a report: it calls no tools, and the turn ends after it.
#[test]
fn background_news_is_told_in_a_report_that_calls_no_tools() {
    let mut steps = VoiceSteps::new();
    steps.report_work(/*generation*/ 1);
    assert_eq!(
        steps.kind(),
        &StepKind::Report {
            limit_reached: false
        }
    );
    assert!(matches!(
        steps.admit("manage_delegation", "call_1"),
        Admission::Refuse(_)
    ));
    // A refused call gets one more chance to report; then the turn ends.
    assert!(steps.advance());
    assert!(!steps.advance());
    // The user's next input starts its own steps.
    steps.new_input(/*generation*/ 2);
    assert_eq!(steps.kind(), &StepKind::Act);
}
