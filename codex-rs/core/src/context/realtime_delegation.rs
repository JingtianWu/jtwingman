//! What reasoning reads of what was said aloud: the request and the transcript since reasoning last
//! read the conversation, XML-escaped, each field capped at 4 KiB.

use super::ContextualUserFragment;
use codex_context_fragments::FragmentRole;
use codex_protocol::models::ContentItemKind;

const MAX_REALTIME_DELEGATION_FIELD_BYTES: usize = 4 * 1024;
const TRUNCATION_MARKER: &str = "…";

pub(crate) struct RealtimeDelegation<'a> {
    /// What is handed over now; none for talk without a hand-over.
    input: Option<&'a str>,
    transcript_delta: Option<&'a str>,
    /// What JT itself says about the hand-over, in its own words alone.
    notes: &'a [String],
}

impl<'a> RealtimeDelegation<'a> {
    pub(crate) fn new(input: Option<&'a str>, transcript_delta: Option<&'a str>) -> Self {
        Self {
            input,
            transcript_delta,
            notes: &[],
        }
    }

    pub(crate) fn with_notes(mut self, notes: &'a [String]) -> Self {
        self.notes = notes;
        self
    }
}

impl ContextualUserFragment for RealtimeDelegation<'_> {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("realtime_conversation.delegation".to_string())
    }

    fn role(&self) -> FragmentRole {
        FragmentRole::User
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<realtime_delegation>", "</realtime_delegation>")
    }

    fn body(&self) -> String {
        let mut body = String::from("\n");
        if let Some(input) = self.input {
            let input = escape_xml_text_bounded(input, Retain::Start);
            body.push_str(&format!("  <input>{input}</input>\n"));
        }
        for note in self.notes {
            body.push_str(&format!("  <note>{note}</note>\n"));
        }
        if let Some(transcript_delta) = self.transcript_delta.filter(|text| !text.is_empty()) {
            let transcript_delta = escape_xml_text_bounded(transcript_delta, Retain::End);
            body.push_str(&format!(
                "  <transcript_delta>{transcript_delta}</transcript_delta>\n"
            ));
        }
        body
    }
}

#[derive(Clone, Copy)]
enum Retain {
    Start,
    End,
}

fn escape_xml_text_bounded(input: &str, retain: Retain) -> String {
    let escaped = escape_xml_text(input);
    if escaped.len() <= MAX_REALTIME_DELEGATION_FIELD_BYTES {
        return escaped;
    }
    let retained_bytes = MAX_REALTIME_DELEGATION_FIELD_BYTES - TRUNCATION_MARKER.len();
    match retain {
        Retain::Start => {
            let mut end = retained_bytes;
            while !escaped.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}{TRUNCATION_MARKER}", &escaped[..end])
        }
        Retain::End => {
            let mut start = escaped.len() - retained_bytes;
            while !escaped.is_char_boundary(start) {
                start += 1;
            }
            format!("{TRUNCATION_MARKER}{}", &escaped[start..])
        }
    }
}

fn escape_xml_text(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
