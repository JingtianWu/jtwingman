//! Comparing two checks of a watched page line by line.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::LazyLock;

use regex::Regex;

/// The most lines of a page a check keeps.
const MAX_LINES: usize = 2000;
/// The most characters of a line a check keeps.
const LINE_CHARS: usize = 300;
/// The most characters of a line a summary shows.
const SHOWN_CHARS: usize = 160;

/// Relative times ("posted 1 day ago" then "posted 2 days ago", "58 minutes ago" then "1 hour
/// ago") tick on their own, so a change in them alone is not news.
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static RELATIVE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:[0-9]+|an?|one)\s+(?:sec(?:ond)?|min(?:ute)?|hour|hr|day|week|month|year)s?\s+ago\b|\bvor\s+(?:[0-9]+|einer?|einem)\s+(?:sekunde|minute|stunde|tag|woche|monat|jahr)(?:e|en|n)?\b",
    )
    .expect("relative time pattern")
});

/// A number, with its separators.
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9]+(?:[.,][0-9]+)*").expect("number pattern"));

/// A plural "s" after a letter.
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static PLURAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\p{L})s\b").expect("plural pattern"));

/// The lines of a page's text for comparing two checks: whitespace collapsed, blank and repeated
/// lines left out, each at most 300 characters, at most 2000 of them.
pub(crate) fn page_lines(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let collapsed = collapse(raw);
        let line: String = collapsed.chars().take(LINE_CHARS).collect();
        if !line.is_empty() && seen.insert(line.clone()) {
            lines.push(line);
        }
        if lines.len() >= MAX_LINES {
            break;
        }
    }
    lines
}

/// Text with each run of whitespace as one space and the ends trimmed.
pub(crate) fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text with relative times blanked out: equal results mean only those times changed.
pub(crate) fn without_relative_times(text: &str) -> String {
    RELATIVE_TIME.replace_all(text, "<time>").into_owned()
}

/// How a page's lines changed between two checks.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PageDiff {
    pub(crate) added: Vec<String>,
    pub(crate) updated: Vec<String>,
    pub(crate) removed: Vec<String>,
}

/// A line with relative times and numbers blanked and plurals made singular, so a changed price,
/// stock count or version pairs the line with its earlier self as an update.
fn numberless(line: &str) -> String {
    let timeless = without_relative_times(line);
    let numbers = NUMBER.replace_all(&timeless, "#");
    PLURAL.replace_all(&numbers, "${1}").to_lowercase()
}

/// Lines paired by a key, each current line with at most one unused previous line.
struct Paired<'a> {
    paired: Vec<&'a str>,
    unpaired: Vec<&'a str>,
    left: Vec<&'a str>,
}

/// Pairs each current line with one unused previous line of the same key, so one remaining line
/// can never account for another that was removed.
fn pair<'a>(previous: &[&'a str], current: &[&'a str], key: fn(&str) -> String) -> Paired<'a> {
    let mut open: HashMap<String, VecDeque<&'a str>> = HashMap::new();
    for line in previous {
        open.entry(key(line)).or_default().push_back(line);
    }
    let mut used = HashSet::new();
    let mut paired = Vec::new();
    let mut unpaired = Vec::new();
    for line in current {
        match open.get_mut(&key(line)).and_then(VecDeque::pop_front) {
            Some(earlier) => {
                used.insert(earlier);
                paired.push(*line);
            }
            None => unpaired.push(*line),
        }
    }
    let left = previous
        .iter()
        .copied()
        .filter(|line| !used.contains(line))
        .collect();
    Paired {
        paired,
        unpaired,
        left,
    }
}

/// The lines added, updated and removed between two checks' lines.
pub(crate) fn diff_page(previous: &[String], current: &[String]) -> PageDiff {
    let previous: Vec<&str> = previous.iter().map(String::as_str).collect();
    let current: Vec<&str> = current.iter().map(String::as_str).collect();
    let same = pair(&previous, &current, str::to_string);
    // A line where only a relative time changed is left out.
    let retimed = pair(&same.left, &same.unpaired, without_relative_times);
    let renumbered = pair(&retimed.left, &retimed.unpaired, numberless);
    let owned =
        |lines: Vec<&str>| -> Vec<String> { lines.into_iter().map(str::to_string).collect() };
    PageDiff {
        added: owned(renumbered.unpaired),
        updated: owned(renumbered.paired),
        removed: owned(renumbered.left),
    }
}

/// A short "New / Updated / Removed" summary, or nothing when no line changed.
pub(crate) fn describe_page_diff(diff: &PageDiff) -> String {
    let mut summary = Vec::new();
    for (title, lines, limit) in [
        ("New", &diff.added, 8),
        ("Updated", &diff.updated, 4),
        ("Removed", &diff.removed, 4),
    ] {
        if lines.is_empty() {
            continue;
        }
        summary.push(format!("{title}:"));
        summary.extend(lines.iter().take(limit).map(|line| {
            let shown: String = line.chars().take(SHOWN_CHARS).collect();
            format!("• {shown}")
        }));
        if lines.len() > limit {
            summary.push(format!("+{} more", lines.len() - limit));
        }
    }
    summary.join("\n")
}

#[cfg(test)]
#[path = "page_diff_tests.rs"]
mod tests;
