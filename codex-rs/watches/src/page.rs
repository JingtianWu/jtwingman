//! A page's text changing.

#[path = "page_diff.rs"]
mod page_diff;

use codex_scheduler::CheckOutcome;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use sha2::Digest as _;
use sha2::Sha256;

use crate::reader::PageReader;
use page_diff::collapse;
use page_diff::describe_page_diff;
use page_diff::diff_page;
use page_diff::page_lines;
use page_diff::without_relative_times;

/// The most characters of the page an alert quotes when no saved line shows the change.
const QUOTED_CHARS: usize = 240;

/// What a page watch keeps between checks.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    /// SHA-256 of the page's text, whitespace collapsed.
    hash: String,
    /// The same with relative times blanked out.
    timeless_hash: String,
    /// The page's lines, for listing what changed.
    lines: Vec<String>,
}

/// Reads the page at `url` and compares it with the last check. The first check saves the page
/// and raises nothing; a later one fires when the text changed in more than its relative times,
/// listing the new, updated and removed lines, or quoting the page's start when the change lies
/// past the saved lines.
pub(crate) async fn check<R: PageReader>(
    reader: &R,
    url: &str,
    state: Option<&Value>,
) -> CheckOutcome {
    let page = match reader.read(url).await {
        Ok(page) => page,
        Err(error) => return CheckOutcome::Failed { error },
    };
    let text = collapse(&page.text);
    let now = Seen {
        hash: sha256(&text),
        timeless_hash: sha256(&without_relative_times(&text)),
        lines: page_lines(&page.text),
    };
    let before = state.and_then(|state| Seen::deserialize(state).ok());
    let message = before
        .filter(|before| before.hash != now.hash && before.timeless_hash != now.timeless_hash)
        .map(|before| {
            let changes = describe_page_diff(&diff_page(&before.lines, &now.lines));
            if changes.is_empty() {
                let start: String = text.chars().take(QUOTED_CHARS).collect();
                format!("Changed at {url}: {start}")
            } else {
                format!("Changed at {url}\n{changes}")
            }
        });
    CheckOutcome::Evaluated {
        fire: message.is_some(),
        message,
        state: serde_json::to_value(now).ok(),
    }
}

/// The SHA-256 of `text`, in hex.
fn sha256(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
