// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The formats a published transcript comes in, read as who speaks and what is said when, then
//! tidied into whole sentences.

use std::sync::LazyLock;

use codex_watches::Document;
use regex::Regex;
use scraper::Html;
use serde::Deserialize;

use super::Entry;

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static BLOCK_KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(NOTE|STYLE|REGION)\b").expect("block keyword pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static VOICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<v(?:\.[^\s>]*)?\s+([^>]*)>").expect("voice span pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("tag pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static SUBRIP_SPEAKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t]*([a-zA-Z0-9 ]+):[ \t](.*)$").expect("subrip speaker pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static HTML_SPEAKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-zA-Z0-9 ]+):[ \t](.*)$").expect("html speaker pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]{2,}").expect("spaces"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static NEW_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("new lines"));

/// What ends a sentence, or a line that may stand on its own.
const SENTENCE_ENDS: [&str; 13] = [
    ".", "!", "?", "…", "-", ")", "]", ">", "}", "\"", "”", "'", "’",
];
/// What may end a sentence inside a line.
const MID_SENTENCE_ENDS: [&str; 4] = [".", "!", "?", "…"];
/// Those followed by a closing quotation mark, looked for first.
const MID_SENTENCE_QUOTED_ENDS: [&str; 16] = [
    ".\"", ".”", ".'", ".’", "!\"", "!”", "!'", "!’", "?\"", "?”", "?'", "?’", "…\"", "…”", "…'",
    "…’",
];

/// The formats JT reads, in the order an episode's transcripts are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Format {
    Vtt,
    Json,
    Srt,
    Html,
    Plain,
}

impl Format {
    /// The format of a transcript of MIME type `mime`, if JT reads it.
    pub(super) fn of(mime: &str) -> Option<Self> {
        match essence(mime).as_str() {
            "text/vtt" => Some(Self::Vtt),
            "application/json" => Some(Self::Json),
            "application/srt" | "application/x-subrip" => Some(Self::Srt),
            "text/html" => Some(Self::Html),
            "text/plain" => Some(Self::Plain),
            _ => None,
        }
    }
}

/// A MIME type without its parameters, in lower case.
pub(super) fn essence(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// The transcript in `document`, read as `format`, or why it can't be read.
pub(super) fn read(format: Format, document: &Document) -> Result<Vec<Entry>, String> {
    let entries = match format {
        Format::Vtt => sanitize(vtt(&document.source)?),
        Format::Json => sanitize(json(&document.source)?),
        Format::Srt => sanitize(srt(&document.source)?),
        Format::Html => sanitize(html(document)?),
        Format::Plain => plain(&document.source),
    };
    if entries
        .iter()
        .any(|entry| matches!(entry, Entry::Text { .. }))
    {
        Ok(entries)
    } else {
        Err("it has no text".to_string())
    }
}

/// A cue of a WebVTT or SubRip file: when it starts and ends, and its text on one line.
struct Cue {
    start_ms: u64,
    end_ms: Option<u64>,
    text: String,
}

/// The timed cues of a WebVTT or SubRip file; a cue without a readable start, or with no text,
/// is passed over.
fn cues(raw: &str) -> Vec<Cue> {
    let normalized = raw.replace("\r\n", "\n");
    let lines = normalized.split('\n').collect::<Vec<_>>();
    let mut cues = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim();
        if line.is_empty()
            || line.eq_ignore_ascii_case("WEBVTT")
            || BLOCK_KEYWORD.is_match(line)
            || !line.contains("-->")
        {
            index += 1;
            continue;
        }
        let (start, rest) = line.split_once("-->").unwrap_or((line, ""));
        let start = timestamp_ms(start);
        let end = timestamp_ms(rest.split_whitespace().next().unwrap_or_default());
        index += 1;
        let mut text = Vec::new();
        while let Some(cue_line) = lines.get(index) {
            let cue_line = cue_line.trim();
            if cue_line.is_empty() {
                break;
            }
            if !BLOCK_KEYWORD.is_match(cue_line) {
                text.push(cue_line);
            }
            index += 1;
        }
        index += 1;
        let Some(start_ms) = start else {
            continue;
        };
        let text = collapse(&text.join(" "));
        if !text.is_empty() {
            cues.push(Cue {
                start_ms,
                end_ms: end,
                text,
            });
        }
    }
    cues
}

/// A cue time, `H:MM:SS.mmm`, `MM:SS.mmm` (with `.` or `,`) or plain seconds, in milliseconds.
fn timestamp_ms(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let seconds_of = |part: &str| {
        let (whole, fraction) = part
            .split_once(['.', ','])
            .map_or((part, None), |(whole, fraction)| (whole, Some(fraction)));
        (digits(whole) && fraction.is_none_or(digits))
            .then(|| part.replacen(',', ".", 1).parse::<f64>().ok())
            .flatten()
    };
    if !value.contains(',') && !value.contains(':') {
        let seconds = seconds_of(value)?;
        return Some((seconds * 1000.0).round() as u64);
    }
    let mut parts = value.split(':').map(str::trim).collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let seconds = seconds_of(parts.pop()?)?;
    if seconds >= 60.0 {
        return None;
    }
    let minutes_part = parts.pop()?;
    let minutes = digits(minutes_part)
        .then(|| minutes_part.parse::<f64>().ok())
        .flatten()?;
    let hours = match parts.pop() {
        Some(hours) => {
            let hours = digits(hours).then(|| hours.parse::<f64>().ok()).flatten()?;
            if minutes >= 60.0 {
                return None;
            }
            hours
        }
        None => 0.0,
    };
    Some(((hours * 3600.0 + minutes * 60.0 + seconds) * 1000.0).round() as u64)
}

/// Whether `text` is one or more ASCII digits.
fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `text` with each run of whitespace one space, trimmed.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A cue's text without its tags, its character references decoded.
fn cue_text(text: &str) -> String {
    collapse(&decode_references(&TAG.replace_all(text, "")))
}

/// `text` with its HTML character references decoded, and nothing else changed.
fn decode_references(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    Html::parse_fragment(&text.replace('<', "&lt;"))
        .root_element()
        .text()
        .collect()
}

/// A WebVTT transcript: each cue's voices as its speakers, then its text.
fn vtt(source: &str) -> Result<Vec<Entry>, String> {
    let cues = cues(source);
    if cues.is_empty() {
        return Err("it has no WebVTT cues".to_string());
    }
    Ok(cues
        .into_iter()
        .flat_map(|cue| {
            let text = cue_text(&cue.text);
            if text.is_empty() {
                return Vec::new();
            }
            let speakers = VOICE
                .captures_iter(&cue.text)
                .filter_map(|voice| voice.get(1))
                .map(|name| name.as_str().trim())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            let mut entries = Vec::new();
            if !speakers.is_empty() {
                entries.push(Entry::Speaker(speakers));
            }
            entries.push(Entry::timed(text, Some(cue.start_ms), cue.end_ms));
            entries
        })
        .collect())
}

/// A SubRip transcript: each cue's text, with a leading `Name: ` as its speaker.
fn srt(source: &str) -> Result<Vec<Entry>, String> {
    let cues = cues(source);
    if cues.is_empty() {
        return Err("it has no SubRip cues".to_string());
    }
    Ok(cues
        .into_iter()
        .flat_map(|cue| {
            let text = cue_text(&cue.text);
            if text.is_empty() {
                return Vec::new();
            }
            spoken(&SUBRIP_SPEAKER, text, Some(cue.start_ms), cue.end_ms)
        })
        .collect())
}

/// `text` as its speaker and what they say, when `speaker` finds a name in front of it.
fn spoken(speaker: &Regex, text: String, start_ms: Option<u64>, end_ms: Option<u64>) -> Vec<Entry> {
    match speaker.captures(&text) {
        Some(found) => vec![
            Entry::Speaker(found[1].to_string()),
            Entry::timed(found[2].to_string(), start_ms, end_ms),
        ],
        None => vec![Entry::timed(text, start_ms, end_ms)],
    }
}

/// A JSON transcript's segments.
#[derive(Deserialize)]
struct JsonTranscript {
    #[serde(default)]
    segments: Vec<JsonSegment>,
    /// A WebVTT document some hosts send along with the segments.
    #[serde(default)]
    vtt: Option<String>,
}

/// One segment, in the Podcast Index shape (`body`, `startTime`, `endTime`) or the shape with
/// `text`, `start` and `end`; times in seconds.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonSegment {
    body: Option<String>,
    text: Option<String>,
    start_time: Option<f64>,
    end_time: Option<f64>,
    start: Option<f64>,
    end: Option<f64>,
    speaker: Option<String>,
}

/// A JSON transcript: the Podcast Index shape's segments; else its WebVTT document when it has
/// one that reads; else its segments.
fn json(source: &str) -> Result<Vec<Entry>, String> {
    let transcript = serde_json::from_str::<JsonTranscript>(source)
        .map_err(|error| format!("it is not a JSON transcript: {error}"))?;
    let podcast_index = transcript
        .segments
        .first()
        .is_some_and(|first| first.speaker.is_some() && first.body.is_some());
    if !podcast_index
        && let Some(document) = transcript
            .vtt
            .as_deref()
            .filter(|document| document.contains("WEBVTT"))
        && let Ok(entries) = vtt(document)
        && !entries.is_empty()
    {
        return Ok(entries);
    }
    Ok(transcript
        .segments
        .into_iter()
        .flat_map(|segment| {
            let mut entries = Vec::new();
            if let Some(speaker) = segment.speaker {
                entries.push(Entry::Speaker(speaker));
            }
            if let Some(text) = segment.body.or(segment.text) {
                entries.push(Entry::timed(
                    text,
                    milliseconds(segment.start_time.or(segment.start)),
                    milliseconds(segment.end_time.or(segment.end)),
                ));
            }
            entries
        })
        .collect())
}

/// Seconds as whole milliseconds, when they are a time.
fn milliseconds(seconds: Option<f64>) -> Option<u64> {
    seconds
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| (seconds * 1000.0).round() as u64)
}

/// An HTML transcript: each line of its text, with a leading `Name: ` as its speaker. A page
/// with a script is a web page rather than a transcript.
fn html(document: &Document) -> Result<Vec<Entry>, String> {
    if document.source.contains("</script>") {
        return Err("it is a web page with a script, not a transcript".to_string());
    }
    Ok(document
        .text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .flat_map(|line| spoken(&HTML_SPEAKER, line.to_string(), None, None))
        .collect())
}

/// A plain-text transcript, as it is.
fn plain(source: &str) -> Vec<Entry> {
    let text = source.trim();
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Entry::timed(text.to_string(), None, None)]
    }
}

/// The entries tidied: whitespace compacted, lines split mid-sentence joined into sentences,
/// speakers next to each other joined, a speaker repeated without a change dropped, and empty
/// entries dropped.
fn sanitize(entries: Vec<Entry>) -> Vec<Entry> {
    let compacted = entries.into_iter().map(compact_white_space).collect();
    remove_repeated_speakers(join_consecutive_speakers(join_split_sentences(compacted)))
        .into_iter()
        .map(|entry| match entry {
            Entry::Speaker(name) => Entry::Speaker(name.trim().to_string()),
            Entry::Text {
                text,
                start_ms,
                end_ms,
            } => Entry::timed(text.trim().to_string(), start_ms, end_ms),
        })
        .filter(|entry| match entry {
            Entry::Speaker(name) => !name.is_empty(),
            Entry::Text { text, .. } => !text.is_empty(),
        })
        .collect()
}

fn compact_white_space(entry: Entry) -> Entry {
    match entry {
        Entry::Speaker(name) => Entry::Speaker(collapse_inner(&name)),
        Entry::Text {
            text,
            start_ms,
            end_ms,
        } => Entry::timed(
            NEW_LINES
                .replace_all(&SPACES.replace_all(&text, " "), "\n\n")
                .into_owned(),
            start_ms,
            end_ms,
        ),
    }
}

/// `text` with each run of whitespace one space, not trimmed.
fn collapse_inner(text: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(character);
            in_space = false;
        }
    }
    out
}

/// The phrase being gathered into a sentence, and when it starts and ends.
#[derive(Default)]
struct Phrase {
    text: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
}

impl Phrase {
    fn append(&mut self, text: &str, start_ms: Option<u64>, end_ms: Option<u64>) {
        self.text.push(' ');
        self.text.push_str(text.trim());
        let earlier =
            matches!((start_ms, self.start_ms), (Some(start), Some(gathered)) if start < gathered);
        if self.start_ms.is_none() || earlier {
            self.start_ms = start_ms;
        }
        if end_ms > self.end_ms {
            self.end_ms = end_ms;
        }
    }

    /// The phrase with `text` added, as a sentence; the phrase starts again empty.
    fn sentence(&mut self, text: &str, start_ms: Option<u64>, end_ms: Option<u64>) -> Entry {
        self.append(text, start_ms, end_ms);
        let Phrase {
            text,
            start_ms,
            end_ms,
        } = std::mem::take(self);
        Entry::timed(text, start_ms, end_ms)
    }

    /// The sentence `text` finishes, if it finishes one; what follows in it starts the next.
    fn split(&mut self, text: &str, start_ms: Option<u64>, end_ms: Option<u64>) -> Option<Entry> {
        let Some((index, end)) = find_last_any_of(text, &MID_SENTENCE_QUOTED_ENDS)
            .or_else(|| find_last_any_of(text, &MID_SENTENCE_ENDS))
        else {
            self.append(text, start_ms, end_ms);
            return None;
        };
        let (finished, left_over) = text.split_at(index + end.len());
        let split_ms = split_time(
            start_ms,
            end_ms,
            finished.chars().count(),
            text.chars().count(),
        );
        let sentence = self.sentence(finished, start_ms, split_ms);
        self.append(left_over, split_ms, end_ms);
        Some(sentence)
    }
}

/// Lines that end mid-sentence joined with what follows, so each line is whole sentences.
fn join_split_sentences(entries: Vec<Entry>) -> Vec<Entry> {
    let mut phrase = Phrase::default();
    let mut joined = Vec::new();
    for entry in entries {
        match entry {
            Entry::Speaker(_) => joined.push(entry),
            Entry::Text {
                text,
                start_ms,
                end_ms,
            } => {
                if SENTENCE_ENDS.iter().any(|end| text.ends_with(end)) {
                    joined.push(phrase.sentence(&text, start_ms, end_ms));
                } else if let Some(sentence) = phrase.split(&text, start_ms, end_ms) {
                    joined.push(sentence);
                }
            }
        }
    }
    if !phrase.text.is_empty() {
        joined.push(Entry::timed(phrase.text, phrase.start_ms, phrase.end_ms));
    }
    joined
}

/// Where in `text` the last of `needles` starts, and which it is.
fn find_last_any_of<'a>(text: &str, needles: &[&'a str]) -> Option<(usize, &'a str)> {
    text.char_indices().rev().find_map(|(index, _)| {
        needles
            .iter()
            .find(|needle| text[index..].starts_with(**needle))
            .map(|needle| (index, *needle))
    })
}

/// The time `at` characters into a line of `total` characters, shared out evenly over the line's
/// time; the line's end when it has no time to share.
fn split_time(start_ms: Option<u64>, end_ms: Option<u64>, at: usize, total: usize) -> Option<u64> {
    match (start_ms, end_ms) {
        (Some(start), Some(end)) if end > start && total > 0 => {
            let offset = (end - start) * at as u64 / total as u64;
            Some((start + offset).clamp(start, end))
        }
        _ => end_ms,
    }
}

/// Speakers with no line between them joined into one, their names sorted.
fn join_consecutive_speakers(entries: Vec<Entry>) -> Vec<Entry> {
    let mut names: Vec<String> = Vec::new();
    let mut joined = Vec::new();
    let flush = |names: &mut Vec<String>, joined: &mut Vec<Entry>| {
        if !names.is_empty() {
            names.sort();
            joined.push(Entry::Speaker(names.join(", ")));
            names.clear();
        }
    };
    for entry in entries {
        match entry {
            Entry::Speaker(name) => {
                if !name.is_empty() {
                    for one in name.split(", ") {
                        if !names.iter().any(|known| known == one) {
                            names.push(one.to_string());
                        }
                    }
                }
            }
            text @ Entry::Text { .. } => {
                flush(&mut names, &mut joined);
                joined.push(text);
            }
        }
    }
    flush(&mut names, &mut joined);
    joined
}

/// A speaker dropped when they are the one already speaking.
fn remove_repeated_speakers(entries: Vec<Entry>) -> Vec<Entry> {
    let mut last: Option<String> = None;
    entries
        .into_iter()
        .filter(|entry| match entry {
            Entry::Speaker(name) => {
                if last.as_deref() == Some(name.as_str()) {
                    false
                } else {
                    last = Some(name.clone());
                    true
                }
            }
            Entry::Text { .. } => true,
        })
        .collect()
}
