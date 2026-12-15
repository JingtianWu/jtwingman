//! Shorter forms of recorded attachment text, for a model that cannot take all of it.

use crate::render;
use crate::render::TextExtent;
use crate::untrusted;
use regex::Regex;
use std::path::PathBuf;
use std::sync::LazyLock;

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static SHOWN_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\n\[Shown: the first \d+ of (\d+) (extracted )?characters\. (?:Full|Extracted) text: [^\n]*\]",
    )
    .expect("shown note pattern")
});

const PARTIAL_NOTICE: &str = "[Partial document: ";
const TRANSCRIPT_LABEL: &str = "\nTranscript:\n";
const BLOCK_CLOSE: &str = "\n</file>";

/// A recorded attachment block taken apart around the text that can be shortened.
struct Parts<'a> {
    head: &'a str,
    text: &'a str,
    /// What follows the text inside the block, without the record's own cut note.
    rest: String,
    total_chars: usize,
    extent: TextExtent,
    full_text: String,
}

fn attribute(head: &str, name: &str) -> Option<String> {
    let start = head.find(&format!(" {name}=\""))? + name.len() + 3;
    let len = head[start..].find('"')?;
    Some(render::unescape_attribute(&head[start..start + len]))
}

fn parts(block: &str) -> Option<Parts<'_>> {
    let head_end = block.find('\n')? + 1;
    let head = &block[..head_end];
    if !head.starts_with("<file ") {
        return None;
    }
    let inner = block[head_end..].strip_suffix(BLOCK_CLOSE)?;
    // A document's partial-read notice comes before its content and stays with the head.
    let notice_len = if inner.starts_with(PARTIAL_NOTICE) {
        inner.find('\n')? + 1
    } else {
        0
    };
    let inner = &inner[notice_len..];
    let full_text = attribute(head, "full-text").or_else(|| attribute(head, "path"))?;
    let (prefix, text, rest) = if let Some((prefix, text, rest)) = untrusted::split(inner) {
        (prefix, text, rest)
    } else if inner.starts_with("[Audio")
        && let Some(label) = inner.find(TRANSCRIPT_LABEL)
    {
        let text_start = label + TRANSCRIPT_LABEL.len();
        let text_end = SHOWN_NOTE
            .find(inner)
            .map_or(inner.len(), |note| note.start())
            .max(text_start);
        (
            &inner[..text_start],
            &inner[text_start..text_end],
            &inner[text_end..],
        )
    } else {
        return None;
    };
    // A note from the record about its own cut gives the full length and is replaced.
    let recorded = SHOWN_NOTE.captures(rest);
    let recorded_total = recorded
        .as_ref()
        .and_then(|captures| captures.get(1)?.as_str().parse().ok());
    let extent = if recorded.is_some_and(|captures| captures.get(2).is_some()) {
        TextExtent::ExtractionCapped
    } else {
        TextExtent::Whole
    };
    let rest = SHOWN_NOTE.replace(rest, "").into_owned();
    Some(Parts {
        head: &block[..head_end + notice_len + prefix.len()],
        text,
        rest,
        total_chars: recorded_total.unwrap_or_else(|| text.chars().count()),
        extent,
        full_text,
    })
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Fits the text of a message's attachments into `budget_bytes` together.
///
/// Shares go to the shortest texts first, so short ones stay whole. A text over its share keeps
/// its start and says how much is shown and where the whole text is; that note counts within
/// the share. Parts that are not attachment text with something to shorten come back unchanged.
pub fn shorten_attachment_texts(texts: &[&str], budget_bytes: usize) -> Vec<String> {
    let parsed = texts.iter().map(|text| parts(text)).collect::<Vec<_>>();
    let lengths = parsed
        .iter()
        .map(|parts| parts.as_ref().map_or(0, |parts| parts.text.len()))
        .collect::<Vec<_>>();
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| lengths[index]);
    let mut remaining = budget_bytes;
    let mut shares = vec![0; texts.len()];
    for (position, &index) in order.iter().enumerate() {
        let share = remaining / (order.len() - position);
        shares[index] = lengths[index].min(share);
        remaining -= shares[index];
    }
    texts
        .iter()
        .zip(parsed)
        .zip(shares)
        .map(|((text, parts), share)| match parts {
            Some(parts) if parts.text.len() > share => {
                let widest_note = render::shown_note(
                    parts.total_chars,
                    parts.total_chars,
                    &parts.full_text,
                    parts.extent,
                );
                let shown = &parts.text
                    [..floor_char_boundary(parts.text, share.saturating_sub(widest_note.len()))];
                let note = render::shown_note(
                    shown.chars().count(),
                    parts.total_chars,
                    &parts.full_text,
                    parts.extent,
                );
                format!("{}{shown}{}\n{note}{BLOCK_CLOSE}", parts.head, parts.rest)
            }
            _ => (*text).to_string(),
        })
        .collect()
}

/// The stored copy a recorded attachment block names.
pub fn block_path(block: &str) -> Option<PathBuf> {
    let head = block.get(..block.find('\n')?)?;
    head.starts_with("<file ")
        .then(|| attribute(head, "path"))
        .flatten()
        .map(PathBuf::from)
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
