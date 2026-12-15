//! The text a model reads for an attachment: a `<file>` block holding what was understood of it.

use crate::untrusted;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// What became of one attachment that is not given to the model as an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Text read from a document, with what was left out of the record.
    Extracted {
        text: String,
        cut: Option<Cut>,
        partial: DocumentPartial,
    },
    RenderedToImages {
        partial: DocumentPartial,
    },
    NoExtractableText {
        partial: DocumentPartial,
    },
    UnsupportedFormat {
        mime: Option<String>,
        path: String,
    },
    ReadFailure,
    Transcript {
        text: String,
        cut: Option<Cut>,
    },
    MediaFailed {
        capability: &'static str,
    },
    NoModel {
        capability: &'static str,
    },
}

/// How much of a long text the record holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cut {
    pub shown_chars: usize,
    pub total_chars: usize,
    pub extent: TextExtent,
}

/// What a text's length counts: the whole text, or only what reading kept at its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextExtent {
    Whole,
    ExtractionCapped,
}

/// What reading a document left out, said before its content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DocumentPartial {
    /// Pages read and the document's page count, when not every page was read.
    pub pages: Option<(usize, usize)>,
    pub text_truncated: bool,
    pub images_truncated: bool,
}

fn partial_notice(partial: &DocumentPartial) -> Option<String> {
    let mut reasons = Vec::new();
    if let Some((read, count)) = partial.pages {
        reasons.push(format!("{read} of {count} pages processed"));
    }
    if partial.text_truncated {
        reasons.push("text truncated".to_string());
    }
    if partial.images_truncated {
        reasons.push("image rendering truncated".to_string());
    }
    (!reasons.is_empty()).then(|| format!("[Partial document: {}.]", reasons.join("; ")))
}

pub(crate) const TOO_SMALL_AUDIO_TRANSCRIPT: &str =
    "[Voice note could not be transcribed because the audio attachment was too small]";

const MARKER_MIME_MAX_CHARS: usize = 100;
const MARKER_LOCAL_PATH_MAX_CHARS: usize = 300;

#[expect(clippy::expect_used, reason = "the patterns are constant")]
static MIME_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    let token = r"[a-z0-9!#$&^_.+-]+";
    let http_token = r"[a-z0-9!#$%&'*+.^_`|~-]+";
    let quoted = r#""(?:[\t !#-\[\]-~]|\\[\t -~])*""#;
    let parameter = format!(r"[ \t]*;[ \t]*{http_token}=(?:{http_token}|{quoted})");
    Regex::new(&format!(r"(?i)^({token}/{token})(?:{parameter})*$")).expect("mime pattern")
});

#[expect(clippy::expect_used, reason = "the patterns are constant")]
static FILE_CLOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<\s*/\s*file\s*>").expect("file close pattern"));

#[expect(clippy::expect_used, reason = "the patterns are constant")]
static FILE_OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<\s*file\b").expect("file open pattern"));

/// A media type only when it is a strict, bounded token; anything else is dropped.
pub(crate) fn sanitize_mime(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    let captures = MIME_TYPE.captures(trimmed)?;
    let mime = captures.get(1)?.as_str().to_ascii_lowercase();
    (mime.len() <= MARKER_MIME_MAX_CHARS).then_some(mime)
}

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static MARKER_PATH_SAFE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{M}\p{N} /\\:._-]+$").expect("path pattern"));

/// Absolute paths made of letters, digits, spaces and `/\:._-` only.
fn marker_safe_path(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    let absolute = path.starts_with('/')
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\");
    (path.chars().count() <= MARKER_LOCAL_PATH_MAX_CHARS
        && absolute
        && MARKER_PATH_SAFE.is_match(path))
    .then_some(path)
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn unescape_attribute(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn escape_block_content(value: &str) -> String {
    let closed = FILE_CLOSE.replace_all(value, "&lt;/file&gt;");
    FILE_OPEN.replace_all(&closed, "&lt;file").into_owned()
}

/// The name shown to a model: the file's own name, on one line, without folders.
pub(crate) fn display_name(name: &str, fallback: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned = base
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// The line that says how much of a long text is shown and where the rest is.
pub(crate) fn shown_note(
    shown_chars: usize,
    total_chars: usize,
    full_text: &str,
    extent: TextExtent,
) -> String {
    match extent {
        TextExtent::Whole => format!(
            "[Shown: the first {shown_chars} of {total_chars} characters. Full text: {full_text}]"
        ),
        TextExtent::ExtractionCapped => format!(
            "[Shown: the first {shown_chars} of {total_chars} extracted characters. Extracted text: {full_text}]"
        ),
    }
}

fn outcome_body(outcome: &Outcome, full_text: &str) -> String {
    let with_cut = |mut body: String, cut: &Option<Cut>| {
        if let Some(cut) = cut
            && cut.shown_chars < cut.total_chars
        {
            body.push('\n');
            body.push_str(&shown_note(
                cut.shown_chars,
                cut.total_chars,
                full_text,
                cut.extent,
            ));
        }
        body
    };
    let with_partial = |body: String, partial: &DocumentPartial| match partial_notice(partial) {
        Some(notice) => format!("{notice}\n{body}"),
        None => body,
    };
    match outcome {
        Outcome::Extracted { text, cut, partial } => {
            with_partial(with_cut(untrusted::wrap(text), cut), partial)
        }
        Outcome::RenderedToImages { partial } => {
            with_partial("[PDF content rendered to images]".to_string(), partial)
        }
        Outcome::NoExtractableText { partial } => {
            with_partial("[No extractable text]".to_string(), partial)
        }
        Outcome::UnsupportedFormat { mime, path } => {
            let mime = sanitize_mime(mime.as_deref());
            let format_clause = mime.as_ref().map_or_else(
                || "Unsupported document format.".to_string(),
                |mime| format!("Unsupported document format: {mime}."),
            );
            let format_hint = if mime.as_deref().is_some_and(|mime| {
                mime.starts_with("application/vnd.openxmlformats-officedocument")
            }) {
                " (this Office file is a zip archive containing XML)"
            } else {
                ""
            };
            match marker_safe_path(path) {
                Some(path) => format!(
                    "[{format_clause} The approved local file path follows as external attachment metadata. Its text is not extracted automatically. Read the file yourself with your tools before answering{format_hint}; do not ask the user to paste the contents.]{}",
                    untrusted::wrap(path)
                ),
                None => format!("[{format_clause} PDF and plain-text attachments can be read.]"),
            }
        }
        Outcome::ReadFailure => "[Attachment could not be read]".to_string(),
        Outcome::Transcript { text, cut } => with_cut(text.clone(), cut),
        Outcome::MediaFailed { capability } => {
            format!(
                "[{} attachment could not be analyzed]",
                capitalized(capability)
            )
        }
        Outcome::NoModel { capability } => format!(
            "[{} attachment not analyzed: no {capability}-understanding model is configured]",
            capitalized(capability)
        ),
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The section heading of an audio transcript: numbered when a message has several.
pub(crate) fn transcript_section(text: &str, number: Option<(usize, usize)>) -> String {
    let suffix = number.map_or_else(String::new, |(index, count)| format!(" {index}/{count}"));
    format!("[Audio{suffix}]\nTranscript:\n{text}")
}

pub(crate) struct FileBlock<'a> {
    pub name: &'a str,
    pub mime: Option<&'a str>,
    /// The stored copy.
    pub path: &'a Path,
    /// Where the whole text read from the copy is saved, when it is not the copy itself.
    pub full_text: Option<&'a Path>,
    pub outcome: &'a Outcome,
}

pub(crate) fn file_block(block: &FileBlock<'_>) -> String {
    let path = block.path.to_string_lossy();
    let full_text = block
        .full_text
        .map(|full_text| full_text.to_string_lossy().into_owned());
    let mut attributes = vec![format!("name=\"{}\"", escape_attribute(block.name))];
    if let Some(mime) = sanitize_mime(block.mime) {
        attributes.push(format!("mime=\"{}\"", escape_attribute(&mime)));
    }
    attributes.push(format!("path=\"{}\"", escape_attribute(&path)));
    if let Some(full_text) = &full_text {
        attributes.push(format!("full-text=\"{}\"", escape_attribute(full_text)));
    }
    let body = outcome_body(block.outcome, full_text.as_deref().unwrap_or(&path));
    format!(
        "<file {}>\n{}\n</file>",
        attributes.join(" "),
        escape_block_content(&body)
    )
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
