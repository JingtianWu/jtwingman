use pretty_assertions::assert_eq;

use super::*;

fn words(text: &str) -> UserInput {
    UserInput::Text {
        text: text.to_string(),
        text_elements: Vec::new(),
    }
}

#[test]
fn a_correction_waits_for_the_next_turn_steers_the_current_one_or_finds_no_run() {
    let mut steering = Steering::default();
    let before_a_turn = steering.steer(words("Use the shopping list."));
    let taken = steering.take_queued();
    steering.in_turn("turn-1".to_string());
    let during_a_turn = steering.steer(words("Keep it read-only."));
    // The turn ended before the steer reached it: the next turn takes the correction.
    steering.queue(words("Keep it read-only."));
    steering.turn_ended();
    let after_it = steering.take_queued();
    steering.close_now();
    let after_the_run = steering.steer(words("Too late."));
    steering.reopen();
    let next_run = steering.steer(words("Again."));

    assert_eq!(
        (
            before_a_turn,
            taken,
            during_a_turn,
            after_it,
            after_the_run,
            next_run
        ),
        (
            Steer::Queued,
            vec![words("Use the shopping list.")],
            Steer::IntoTurn("turn-1".to_string()),
            vec![words("Keep it read-only.")],
            Steer::NotRunning,
            Steer::Queued,
        )
    );
}

#[test]
fn a_run_with_late_corrections_goes_on_and_one_without_them_closes() {
    let mut steering = Steering::default();
    steering.queue(words("Don't send it."));
    let with_late = steering.close();
    let still_queued = steering.take_queued();
    let without = steering.close();
    let then = steering.steer(words("After the end."));

    assert_eq!(
        (with_late, still_queued, without, then),
        (
            false,
            vec![words("Don't send it.")],
            true,
            Steer::NotRunning
        )
    );
}
