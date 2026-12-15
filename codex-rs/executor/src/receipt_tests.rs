use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::*;
use crate::DelegationStatus;
use crate::Strategy;

fn said(executor: &str, words: &str) -> DelegationRecord {
    DelegationRecord {
        status: DelegationStatus::Idle,
        last_message: Some(words.to_string()),
        ..DelegationRecord::new(
            executor,
            PathBuf::from("/work"),
            "Open the note".to_string(),
            Strategy::Execute,
        )
    }
}

/// What each record's receipt reads: its state, failed, needs input, steps and tokens, message.
type Read<'a> = Option<(Option<&'a str>, bool, bool, Option<(u64, u64)>, &'a str)>;

fn read(record: &DelegationRecord) -> Read<'_> {
    Receipt::of(record).map(|receipt| {
        (
            receipt.state(),
            receipt.failed(),
            receipt.needs_input(),
            receipt.spent(),
            receipt.message,
        )
    })
}

#[test]
fn only_jts_own_agents_results_carry_a_receipt() {
    let failed = "The driver tool was declined.\n\nReceipt: failed; 2 of 30 steps, 1s of work, \
                  120 tokens; actions 0 succeeded, 1 failed, 0 unknown.";
    let records = [
        said(crate::COMPUTER_USE_EXECUTOR_ID, failed),
        said(crate::BROWSER_USE_EXECUTOR_ID, failed),
        said(crate::BRIEFING_EXECUTOR_ID, failed),
        said(
            crate::COMPUTER_USE_EXECUTOR_ID,
            "Which account?\n\nReceipt: needs input; 4 of 30 steps, 9s of work, 300 tokens; \
             actions 1 succeeded, 0 failed, 0 unknown.",
        ),
        said(
            crate::BROWSER_USE_EXECUTOR_ID,
            "The hours are 9 to 5.\n\nReceipt: completed; 3 of 30 steps, 2s of work, 80 tokens; \
             actions 2 succeeded, 0 failed, 0 unknown.",
        ),
        // A coding agent's words that only look like a receipt.
        said(crate::CODEX_EXECUTOR_ID, failed),
        // A worker's words with no receipt, and a receipt with no state.
        said(crate::COMPUTER_USE_EXECUTOR_ID, "Done."),
        said(crate::COMPUTER_USE_EXECUTOR_ID, "Done.\n\nReceipt: failed"),
    ];

    assert_eq!(
        records.iter().map(read).collect::<Vec<_>>(),
        vec![
            Some((
                Some("failed"),
                true,
                false,
                Some((2, 120)),
                "The driver tool was declined."
            )),
            Some((
                Some("failed"),
                true,
                false,
                Some((2, 120)),
                "The driver tool was declined."
            )),
            Some((
                Some("failed"),
                true,
                false,
                Some((2, 120)),
                "The driver tool was declined."
            )),
            Some((
                Some("needs input"),
                false,
                true,
                Some((4, 300)),
                "Which account?"
            )),
            Some((
                Some("completed"),
                false,
                false,
                Some((3, 80)),
                "The hours are 9 to 5."
            )),
            None,
            None,
            Some((None, false, false, None, "Done.")),
        ]
    );
}
