use super::truncate_realtime_text_to_token_budget;
use pretty_assertions::assert_eq;

fn long_turn_text(index: usize) -> String {
    format!(
        "turn-{index}-start {} turn-{index}-middle {} turn-{index}-end",
        "head filler ".repeat(160),
        "tail filler ".repeat(240),
    )
}

#[test]
fn current_thread_turn_truncation_preserves_start_and_end() {
    let section = truncate_realtime_text_to_token_budget(
        &long_turn_text(/*index*/ 0),
        /*budget_tokens*/ 300,
    );

    assert_eq!(
        (
            section.contains("turn-0-start"),
            section.contains("turn-0-middle"),
            section.contains("turn-0-end"),
            section.contains("tokens truncated"),
        ),
        (true, false, true, true),
    );
}
