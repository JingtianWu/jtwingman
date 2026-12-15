//! Reasoning that models write inside tags (`<think>…</think>` and its relatives) in their visible
//! text. Tags inside Markdown code are text.
//!
//! Text is released once nothing later in the stream can change whether a tag in it is inside code.

use pulldown_cmark::Event;
use pulldown_cmark::Options;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;

const REASONING_TAG_NAMES: [&str; 14] = [
    "think",
    "thinking",
    "thought",
    "reasoning",
    "internal",
    "antthinking",
    "antml:think",
    "antml:thinking",
    "antml:thought",
    "antml:reasoning",
    "mm:think",
    "mm:thinking",
    "mm:thought",
    "mm:reasoning",
];

/// A piece of model text: visible, or reasoning written in tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagDelta {
    Text(String),
    Thinking(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TagMatch {
    index: usize,
    len: usize,
    is_close: bool,
    is_self_closing: bool,
    /// `<internal>` reasoning is never emitted.
    is_private: bool,
}

enum ParsedTag {
    Tag(TagMatch),
    /// More text could still complete a reasoning tag here.
    Pending,
    /// Not a reasoning tag; scanning resumes at `next`.
    Invalid {
        next: usize,
    },
}

enum TagName {
    Invalid,
    Pending,
    Name {
        end: usize,
        is_close: bool,
        is_private: bool,
    },
}

fn skip_tag_whitespace(text: &str, mut cursor: usize) -> usize {
    while let Some(character) = text[cursor..].chars().next()
        && character.is_whitespace()
    {
        cursor += character.len_utf8();
    }
    cursor
}

fn parse_tag_name(text: &str, start: usize) -> TagName {
    let mut cursor = skip_tag_whitespace(text, start + 1);
    let mut is_close = false;
    if text[cursor..].starts_with('/') {
        is_close = true;
        cursor = skip_tag_whitespace(text, cursor + 1);
    }
    let name_start = cursor;
    while text[cursor..]
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphanumeric() || character == ':')
    {
        cursor += 1;
    }
    let name = text[name_start..cursor].to_ascii_lowercase();
    let at_end = cursor == text.len();
    if name.is_empty() {
        return if at_end {
            TagName::Pending
        } else {
            TagName::Invalid
        };
    }
    if !REASONING_TAG_NAMES.contains(&name.as_str()) {
        let can_become_known = REASONING_TAG_NAMES
            .iter()
            .any(|known| known.starts_with(&name));
        return if at_end && can_become_known {
            TagName::Pending
        } else {
            TagName::Invalid
        };
    }
    if at_end {
        return TagName::Pending;
    }
    let boundary = text[cursor..].chars().next().unwrap_or_default();
    if !boundary.is_whitespace() && boundary != '/' && boundary != '>' {
        return TagName::Invalid;
    }
    TagName::Name {
        end: cursor,
        is_close,
        is_private: name == "internal",
    }
}

fn invalid_tag(text: &str, start: usize) -> ParsedTag {
    let next = text[start + 1..]
        .find('<')
        .map_or(text.len(), |offset| start + 1 + offset);
    ParsedTag::Invalid { next }
}

/// The reasoning tag starting at `start` (a `<`). Quoted attribute values may hold `>`.
fn parse_tag_at(text: &str, start: usize, final_text: bool) -> ParsedTag {
    let (end, is_close, is_private) = match parse_tag_name(text, start) {
        TagName::Name {
            end,
            is_close,
            is_private,
        } => (end, is_close, is_private),
        TagName::Pending if !final_text => return ParsedTag::Pending,
        TagName::Pending | TagName::Invalid => return invalid_tag(text, start),
    };
    let mut quote = None;
    let mut last_significant = None;
    for (offset, character) in text[end..].char_indices() {
        if let Some(open) = quote {
            if character == open {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            '<' => return invalid_tag(text, start),
            '>' => {
                let tag_end = end + offset + 1;
                return ParsedTag::Tag(TagMatch {
                    index: start,
                    len: tag_end - start,
                    is_close,
                    is_self_closing: !is_close && last_significant == Some('/'),
                    is_private,
                });
            }
            _ if !character.is_whitespace() => last_significant = Some(character),
            _ => {}
        }
    }
    if final_text {
        invalid_tag(text, start)
    } else {
        ParsedTag::Pending
    }
}

/// Every reasoning tag in `text`; with more text to come, scanning stops at a tag that could
/// still complete.
fn scan_tags(text: &str, final_text: bool) -> Vec<TagMatch> {
    let mut tags = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find('<') {
        let start = cursor + offset;
        match parse_tag_at(text, start, final_text) {
            ParsedTag::Tag(tag) => {
                cursor = tag.index + tag.len;
                tags.push(tag);
            }
            ParsedTag::Pending => return tags,
            ParsedTag::Invalid { next } => cursor = next,
        }
    }
    tags
}

/// The byte ranges of Markdown code in `text`: code needs a backtick, a tilde, a tab or
/// four spaces.
pub fn code_regions(text: &str) -> Vec<(usize, usize)> {
    if !text.contains(['`', '~', '\t']) && !text.contains("    ") {
        return Vec::new();
    }
    markdown_ownership(text).0
}

/// The byte ranges of Markdown code (inline code, fenced and indented blocks, with their
/// delimiters) in `text`, sorted. HTML is not parsed, so a tag never hides code from the scan.
fn markdown_ownership(text: &str) -> (Vec<(usize, usize)>, usize) {
    let mut neutral = text.to_string();
    loop {
        let mut spans = Vec::new();
        let mut html_starts = Vec::new();
        let mut depth = 0;
        let mut retain_start = text.len();
        for (event, range) in Parser::new_ext(&neutral, Options::ENABLE_TABLES).into_offset_iter() {
            if depth == 0 {
                retain_start = range.start;
            }
            match event {
                Event::Start(tag) => {
                    depth += 1;
                    match tag {
                        Tag::CodeBlock(_) => spans.push((range.start, range.end)),
                        Tag::HtmlBlock => {
                            if let Some(offset) = neutral[range.clone()].find('<') {
                                html_starts.push(range.start + offset);
                            }
                        }
                        _ => {}
                    }
                }
                Event::End(_) => depth -= 1,
                Event::Code(_) => spans.push((range.start, range.end)),
                Event::InlineHtml(_) => html_starts.push(range.start),
                _ => {}
            }
        }
        if html_starts.is_empty() {
            spans.sort_unstable();
            return (spans, retain_start);
        }
        // Disable only parser-recognized HTML, preserving autolinks and link destinations.
        // Removing a block opener can uncover more HTML; reparse until none remains.
        // Both characters are one byte, so original source offsets stay valid.
        for start in html_starts {
            neutral.replace_range(start..start + 1, "x");
        }
    }
}

fn is_inside_code(index: usize, spans: &[(usize, usize)]) -> bool {
    spans
        .iter()
        .any(|(start, end)| *start <= index && index < *end)
}

/// Reasoning still open when the reduced text ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PendingReasoning {
    content: String,
    contains_private: bool,
    open_tag: String,
    /// A close tag inside it shows it was meant to be closed, so it is not recovered as text.
    protected_close: bool,
    visible_before: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Reduction {
    depth: usize,
    visible_ever: bool,
    pending: Option<PendingReasoning>,
}

/// How unbalanced tags are treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A stray close tag stays text, and reasoning never closed becomes text again.
    Visible,
    /// A stray close tag between text drops the text before it; unclosed reasoning stays hidden.
    Hide,
}

fn emit(output: &mut Vec<TagDelta>, state: &mut Reduction, delta: TagDelta) {
    let (text, is_text) = match &delta {
        TagDelta::Text(text) => (text, true),
        TagDelta::Thinking(text) => (text, false),
    };
    if text.is_empty() {
        return;
    }
    if is_text && !text.trim().is_empty() {
        state.visible_ever = true;
    }
    match (output.last_mut(), delta) {
        (Some(TagDelta::Text(previous)), TagDelta::Text(text))
        | (Some(TagDelta::Thinking(previous)), TagDelta::Thinking(text)) => {
            previous.push_str(&text);
        }
        (_, delta) => output.push(delta),
    }
}

fn append(output: &mut Vec<TagDelta>, state: &mut Reduction, value: &str) {
    if value.is_empty() {
        return;
    }
    if state.depth > 0
        && let Some(pending) = &mut state.pending
    {
        pending.content.push_str(value);
        pending.protected_close |= scan_tags(value, true).iter().any(|tag| tag.is_close);
    } else {
        emit(output, state, TagDelta::Text(value.to_string()));
    }
}

/// Splits `text[start..]` into visible text and reasoning, ignoring tags inside `code_spans`.
fn reduce(
    text: &str,
    start: usize,
    code_spans: &[(usize, usize)],
    state: &mut Reduction,
    final_text: bool,
    mode: Mode,
) -> Vec<TagDelta> {
    let mut output = Vec::new();
    let tags: Vec<TagMatch> = scan_tags(&text[start..], final_text)
        .into_iter()
        .map(|tag| TagMatch {
            index: tag.index + start,
            ..tag
        })
        .filter(|tag| !is_inside_code(tag.index, code_spans))
        .collect();
    let mut cursor = start;
    for tag in tags {
        let before_tag = &text[cursor..tag.index];
        append(&mut output, state, before_tag);
        let tag_end = tag.index + tag.len;
        let tag_text = &text[tag.index..tag_end];
        cursor = tag_end;
        if tag.is_self_closing {
            continue;
        }
        if !tag.is_close {
            if state.depth == 0 {
                state.pending = Some(PendingReasoning {
                    contains_private: tag.is_private,
                    open_tag: tag_text.to_string(),
                    visible_before: state.visible_ever,
                    ..PendingReasoning::default()
                });
            } else if let Some(pending) = &mut state.pending {
                // A nested private block makes the enclosing reasoning non-emitting.
                pending.contains_private |= tag.is_private;
            }
            state.depth += 1;
            continue;
        }
        if state.depth > 0 {
            state.depth -= 1;
            if state.depth == 0 {
                if let Some(pending) = state.pending.take()
                    && !pending.contains_private
                {
                    emit(&mut output, state, TagDelta::Thinking(pending.content));
                }
            } else if let Some(pending) = &mut state.pending {
                pending.protected_close = true;
            }
            continue;
        }
        match mode {
            Mode::Visible => append(&mut output, state, tag_text),
            Mode::Hide => {
                if !before_tag.trim().is_empty() && !text[tag_end..].trim().is_empty() {
                    output.retain(|delta| matches!(delta, TagDelta::Thinking(_)));
                    state.visible_ever = false;
                }
            }
        }
    }
    append(&mut output, state, &text[cursor..]);
    if final_text
        && state.depth > 0
        && let Some(pending) = state.pending.take()
    {
        state.depth = 0;
        if !pending.contains_private {
            let recover_as_text = mode == Mode::Visible && !pending.protected_close;
            let delta = if !recover_as_text {
                TagDelta::Thinking(pending.content)
            } else if pending.visible_before {
                TagDelta::Text(format!("{}{}", pending.open_tag, pending.content))
            } else {
                TagDelta::Text(pending.content)
            };
            emit(&mut output, state, delta);
        }
    }
    output
}

/// Splits streamed text into visible text and tagged reasoning. Plain text streams at once;
/// ambiguous Markdown and tags wait until nothing later can change their ownership by
/// Markdown code. After [`Self::mark_strict`] (structured reasoning seen), text waits for the
/// next [`Self::flush`], and unclosed reasoning stays hidden.
#[derive(Debug, Default)]
pub struct ReasoningTagPartitioner {
    /// The current Markdown block context; `emitted` marks what has been reduced.
    source: String,
    emitted: usize,
    reduction: Reduction,
    strict: bool,
    /// A tag or Markdown delimiter is waiting for more text.
    held: bool,
}

impl ReasoningTagPartitioner {
    pub fn mark_strict(&mut self) {
        self.strict = true;
    }

    /// Text from a chunk that also carried structured reasoning.
    pub fn push(&mut self, chunk: &str) -> Vec<TagDelta> {
        self.strict = true;
        self.source.push_str(chunk);
        Vec::new()
    }

    pub fn push_visible(&mut self, chunk: &str) -> Vec<TagDelta> {
        self.source.push_str(chunk);
        if self.strict {
            return Vec::new();
        }
        self.release()
    }

    /// Reduces everything still held, closing open reasoning.
    pub fn flush(&mut self) -> Vec<TagDelta> {
        let (spans, _) = markdown_ownership(&self.source);
        let mode = if self.strict {
            Mode::Hide
        } else {
            Mode::Visible
        };
        let output = reduce(
            &self.source,
            self.emitted,
            &spans,
            &mut self.reduction,
            true,
            mode,
        );
        self.source.clear();
        self.emitted = 0;
        self.held = false;
        output
    }

    pub fn has_pending(&self) -> bool {
        self.emitted < self.source.len() || self.reduction.depth > 0
    }

    /// Whether more text can change how held text divides.
    pub fn has_pending_syntax(&self) -> bool {
        self.held || self.reduction.depth > 0
    }

    /// Reduces the held text up to the first tag that is incomplete or whose code ownership
    /// can still change.
    fn release(&mut self) -> Vec<TagDelta> {
        let (spans, retain_start) = markdown_ownership(&self.source);
        let limit = self.stable_limit(&spans);
        self.held = limit < self.source.len();
        let output = reduce(
            &self.source[..limit],
            self.emitted,
            &spans,
            &mut self.reduction,
            false,
            Mode::Visible,
        );
        self.emitted = limit;
        // Keep the last top-level block: a list can continue after a blank line.
        if self.emitted == self.source.len()
            && self.reduction.depth == 0
            && ends_with_blank_line(&self.source)
            && !spans.iter().any(|(_, end)| *end == self.source.len())
        {
            self.source.drain(..retain_start);
            self.emitted -= retain_start;
        }
        output
    }

    fn stable_limit(&self, spans: &[(usize, usize)]) -> usize {
        let text = &self.source;
        let mut cursor = self.emitted;
        while let Some(offset) = text[cursor..].find(['<', '`']) {
            let start = cursor + offset;
            if text.as_bytes()[start] == b'`' {
                if let Some((_, end)) = spans
                    .iter()
                    .find(|(span_start, span_end)| *span_start <= start && start < *span_end)
                {
                    if *end == text.len() {
                        return start;
                    }
                } else if !has_blank_line(&text[start..]) {
                    return start;
                }
                cursor = start + 1;
                continue;
            }
            let tag = match parse_tag_at(text, start, false) {
                ParsedTag::Pending => return start,
                ParsedTag::Invalid { .. } => {
                    cursor = start + 1;
                    continue;
                }
                ParsedTag::Tag(tag) => tag,
            };
            // A following separator can turn this line into a GFM table header,
            // changing which backticks share a cell and therefore own this tag.
            let line_start = text[..start].rfind(['\r', '\n']).map_or(0, |end| end + 1);
            let line_end = text[start..].find(['\r', '\n']).map(|end| start + end);
            let line = &text[line_start..line_end.unwrap_or(text.len())];
            if line.contains('|')
                && line_end.is_none_or(|end| {
                    let next = end
                        + if text[end..].starts_with("\r\n") {
                            2
                        } else {
                            1
                        };
                    !text[next..].contains(['\r', '\n'])
                })
            {
                return start;
            }
            if let Some((_, end)) = spans
                .iter()
                .find(|(span_start, span_end)| *span_start <= start && start < *span_end)
            {
                // Code still open at the end of the text may yet close after the tag.
                if *end == text.len() {
                    return start;
                }
            } else if self.unmatched_backtick_before(start, spans) {
                // A later backtick could still open code around the tag.
                return start;
            }
            cursor = tag.index + tag.len;
        }
        text.len()
    }

    /// A backtick outside code before `index`, with no blank line between them.
    fn unmatched_backtick_before(&self, index: usize, spans: &[(usize, usize)]) -> bool {
        self.source[..index]
            .match_indices('`')
            .any(|(position, _)| {
                !is_inside_code(position, spans) && !has_blank_line(&self.source[position..index])
            })
    }
}

fn has_blank_line(text: &str) -> bool {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .split('\n')
        .skip(1)
        .collect::<Vec<_>>()
        .split_last()
        .is_some_and(|(_, inner)| {
            inner
                .iter()
                .any(|line| line.trim_matches([' ', '\t']).is_empty())
        })
}

fn ends_with_blank_line(text: &str) -> bool {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let Some(without_final) = normalized.strip_suffix('\n') else {
        return false;
    };
    let last_line = without_final.rsplit('\n').next().unwrap_or_default();
    without_final.contains('\n') && last_line.trim_matches([' ', '\t']).is_empty()
}

#[cfg(test)]
#[path = "reasoning_tags_tests.rs"]
mod tests;
