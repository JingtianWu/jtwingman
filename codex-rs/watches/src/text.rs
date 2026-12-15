//! Text appearing on a page or disappearing from it.

use codex_scheduler::CheckOutcome;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::reader::PageReader;

/// Which way a text watch fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// When the text comes onto the page.
    Appears,
    /// When the text leaves the page.
    Disappears,
}

/// What a text watch keeps between checks.
#[derive(Serialize, Deserialize)]
struct Seen {
    /// Whether the text was on the page.
    present: bool,
}

/// Looks for `text` on the page at `url`, whitespace collapsed and case ignored. The first check
/// notes whether the text is there and raises nothing; later checks fire only when it comes, or
/// goes, as `change` asks.
pub(crate) async fn check<R: PageReader>(
    reader: &R,
    url: &str,
    text: &str,
    change: Change,
    state: Option<&Value>,
) -> CheckOutcome {
    let page = match reader.read(url).await {
        Ok(page) => page,
        Err(error) => return CheckOutcome::Failed { error },
    };
    let present = comparable(&page.text).contains(&comparable(text));
    let was_present = state
        .and_then(|state| Seen::deserialize(state).ok())
        .map(|seen| seen.present);
    let fire = match change {
        Change::Appears => was_present == Some(false) && present,
        Change::Disappears => was_present == Some(true) && !present,
    };
    let message = fire.then(|| match change {
        Change::Appears => format!("\"{text}\" appeared on {url}"),
        Change::Disappears => format!("\"{text}\" disappeared from {url}"),
    });
    CheckOutcome::Evaluated {
        fire,
        message,
        state: serde_json::to_value(Seen { present }).ok(),
    }
}

/// Text as a watch compares it: each run of whitespace one space, the ends trimmed, lower case.
fn comparable(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
