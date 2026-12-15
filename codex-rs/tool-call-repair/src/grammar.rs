//! The plain-text tool-call grammar shared by parsing, stripping and stream holding. Offsets are
//! UTF-8 byte offsets; every marker and name character is ASCII.

use std::collections::HashSet;

/// Legacy marker some models emit after a serialized JSON tool request.
pub const END_TOOL_REQUEST: &str = "[END_TOOL_REQUEST]";
/// Harmony stream marker that introduces the target channel before a tool call.
pub const HARMONY_CHANNEL_MARKER: &str = "<|channel|>";
/// Harmony stream marker that may separate the header from the JSON payload.
pub const HARMONY_MESSAGE_MARKER: &str = "<|message|>";
/// Harmony stream marker that may close a serialized tool-call payload.
pub const HARMONY_CALL_MARKER: &str = "<|call|>";

pub(crate) const FUNCTION_OPEN: &str = "<function=";
pub(crate) const FUNCTION_CLOSE: &str = "</function>";
pub(crate) const PARAMETER_OPEN: &str = "<parameter=";
pub(crate) const PARAMETER_CLOSE: &str = "</parameter>";

/// Longest tool or parameter name accepted.
pub(crate) const MAX_NAME_CHARS: usize = 120;

/// A source range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// JavaScript's `\s`.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn byte_at(text: &str, index: usize) -> Option<u8> {
    text.as_bytes().get(index).copied()
}

/// Tool names in bracket and plain-text repairs match provider-safe ids only.
pub(crate) fn is_plain_text_tool_name_byte(byte: Option<u8>) -> bool {
    byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// XML-ish function tags allow namespace punctuation used by some model families.
pub(crate) fn is_xmlish_name_byte(byte: Option<u8>) -> bool {
    byte.is_some_and(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
    })
}

/// Skips spaces and tabs only, keeping line boundaries for grammar decisions.
pub(crate) fn skip_horizontal_whitespace(text: &str, start: usize) -> usize {
    let mut index = start;
    while matches!(byte_at(text, index), Some(b' ' | b'\t')) {
        index += 1;
    }
    index
}

fn skip_chars(text: &str, start: usize, accept: impl Fn(char) -> bool) -> usize {
    let Some(rest) = text.get(start..) else {
        return start;
    };
    let skipped: usize = rest
        .chars()
        .take_while(|c| accept(*c))
        .map(char::len_utf8)
        .sum();
    start + skipped
}

/// Skips indentation whitespace without crossing the current line boundary.
pub(crate) fn skip_line_indentation(text: &str, start: usize) -> usize {
    skip_chars(text, start, |c| {
        is_js_whitespace(c) && c != '\r' && c != '\n'
    })
}

/// Skips all whitespace when line structure no longer matters.
pub(crate) fn skip_whitespace(text: &str, start: usize) -> usize {
    skip_chars(text, start, is_js_whitespace)
}

/// Consumes a Unix or Windows line ending and returns the first offset after it.
pub(crate) fn consume_line_break(text: &str, start: usize) -> Option<usize> {
    match byte_at(text, start) {
        Some(b'\r') if byte_at(text, start + 1) == Some(b'\n') => Some(start + 2),
        Some(b'\r' | b'\n') => Some(start + 1),
        _ => None,
    }
}

/// Offsets where one text part ends and the next begins: they count as line breaks.
pub type StructuralLineBreaks = HashSet<usize>;

pub(crate) fn consume_structural_line_break_after_horizontal_whitespace(
    text: &str,
    start: usize,
    structural: Option<&StructuralLineBreaks>,
) -> Option<usize> {
    let right = skip_horizontal_whitespace(text, start);
    if let Some(actual) = consume_line_break(text, right) {
        return Some(actual);
    }
    let structural = structural?;
    (start..=right).find(|offset| structural.contains(offset))
}

/// The byte length of a span when it is within `max_bytes`.
pub(crate) fn byte_length_within_limit(span: Span, max_bytes: usize) -> Option<usize> {
    let length = span.end.saturating_sub(span.start);
    (length <= max_bytes).then_some(length)
}

pub(crate) fn starts_with_marker_ignore_case(text: &str, cursor: usize, marker: &str) -> bool {
    text.as_bytes()
        .get(cursor..cursor + marker.len())
        .is_some_and(|rest| rest.eq_ignore_ascii_case(marker.as_bytes()))
}

pub(crate) fn is_marker_prefix_ignore_case(text: &str, cursor: usize, marker: &str) -> bool {
    let bytes = text.as_bytes();
    let end = bytes.len().min(cursor + marker.len());
    let Some(rest) = bytes.get(cursor..end) else {
        return marker.is_empty();
    };
    rest.len() < marker.len() && marker.as_bytes()[..rest.len()].eq_ignore_ascii_case(rest)
}

pub(crate) fn index_of_marker_ignore_case(text: &str, marker: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    (start..bytes.len())
        .filter(|cursor| bytes[*cursor] == b'<')
        .find(|cursor| starts_with_marker_ignore_case(text, *cursor, marker))
}

/// Which XML-ish form a call takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlishSyntax {
    Function,
    NamedBracket,
    ToolBracket,
}

/// One `<parameter=name>value</parameter>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlishParameter {
    pub name: Span,
    pub value: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlishCandidate {
    pub active_parameter_open_end: Option<usize>,
    pub name: Span,
    pub name_complete: bool,
    pub parameters: Vec<XmlishParameter>,
    pub payload: Option<Span>,
    pub syntax: XmlishSyntax,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlishScan {
    Invalid {
        at: usize,
        candidate: Option<XmlishCandidate>,
    },
    /// `complete_end` is safe for static stripping only; the prefix stays non-executable.
    Prefix {
        candidate: Option<XmlishCandidate>,
        complete_end: Option<usize>,
    },
    /// The candidate's payload is always set.
    Complete {
        candidate: XmlishCandidate,
        end: usize,
    },
}

fn invalid(at: usize) -> XmlishScan {
    XmlishScan::Invalid {
        at,
        candidate: None,
    }
}

fn bare_prefix(candidate: Option<XmlishCandidate>) -> XmlishScan {
    XmlishScan::Prefix {
        candidate,
        complete_end: None,
    }
}

/// The structural scan of an XML-ish call at `start`, uncapped.
pub fn scan_xmlish_tool_call(
    text: &str,
    start: usize,
    structural: Option<&StructuralLineBreaks>,
) -> XmlishScan {
    let mut cursor = start;
    let syntax;
    let name;
    let opening = |syntax, name, name_complete| XmlishCandidate {
        active_parameter_open_end: None,
        name,
        name_complete,
        parameters: Vec::new(),
        payload: None,
        syntax,
    };

    match byte_at(text, cursor) {
        Some(b'<') => {
            if !starts_with_marker_ignore_case(text, cursor, FUNCTION_OPEN)
                && !is_marker_prefix_ignore_case(text, cursor, FUNCTION_OPEN)
            {
                return invalid(start);
            }
            if text.len() - cursor < FUNCTION_OPEN.len() {
                return bare_prefix(None);
            }
            cursor += FUNCTION_OPEN.len();
            let name_start = cursor;
            while is_xmlish_name_byte(byte_at(text, cursor))
                && cursor - name_start <= MAX_NAME_CHARS
            {
                cursor += 1;
            }
            name = Span {
                start: name_start,
                end: cursor,
            };
            syntax = XmlishSyntax::Function;
            if cursor - name_start > MAX_NAME_CHARS {
                return invalid(cursor);
            }
            if cursor == text.len() {
                return bare_prefix(Some(opening(syntax, name, false)));
            }
            if cursor == name_start || byte_at(text, cursor) != Some(b'>') {
                return invalid(cursor);
            }
            cursor += 1;
        }
        Some(b'[') => {
            cursor += 1;
            let first_start = cursor;
            while is_plain_text_tool_name_byte(byte_at(text, cursor))
                && cursor - first_start <= MAX_NAME_CHARS
            {
                cursor += 1;
            }
            if cursor - first_start > MAX_NAME_CHARS {
                return invalid(cursor);
            }
            let first_name = &text[first_start..cursor];
            if cursor == text.len() && "tool".starts_with(first_name) {
                return bare_prefix(None);
            }
            let mut bracket_syntax = XmlishSyntax::NamedBracket;
            let mut bracket_name = Span {
                start: first_start,
                end: cursor,
            };
            if byte_at(text, cursor) == Some(b':') && first_name == "tool" {
                bracket_syntax = XmlishSyntax::ToolBracket;
                cursor += 1;
                let name_start = cursor;
                while is_plain_text_tool_name_byte(byte_at(text, cursor))
                    && cursor - name_start <= MAX_NAME_CHARS
                {
                    cursor += 1;
                }
                bracket_name = Span {
                    start: name_start,
                    end: cursor,
                };
                if cursor - name_start > MAX_NAME_CHARS {
                    return invalid(cursor);
                }
            }
            syntax = bracket_syntax;
            name = bracket_name;
            if cursor == text.len() {
                return bare_prefix(Some(opening(syntax, name, false)));
            }
            if name.start == name.end || byte_at(text, cursor) != Some(b']') {
                return invalid(cursor);
            }
            cursor += 1;
            if syntax == XmlishSyntax::NamedBracket {
                if cursor == text.len() {
                    return bare_prefix(Some(opening(syntax, name, true)));
                }
                match consume_structural_line_break_after_horizontal_whitespace(
                    text, cursor, structural,
                ) {
                    Some(after) => cursor = after,
                    None => return invalid(cursor),
                }
            }
        }
        _ => return invalid(start),
    }

    let body_start = cursor;
    let mut parameters = Vec::new();
    let mut last_parameter_end: Option<usize> = None;
    let candidate = |parameters: &Vec<XmlishParameter>, payload_end, active| XmlishCandidate {
        active_parameter_open_end: active,
        name,
        name_complete: true,
        parameters: parameters.clone(),
        payload: Some(Span {
            start: body_start,
            end: payload_end,
        }),
        syntax,
    };
    let tool_bracket = syntax == XmlishSyntax::ToolBracket;
    loop {
        let marker_start = skip_whitespace(text, cursor);
        let prefix = |parameters: &Vec<XmlishParameter>, payload_end, active| XmlishScan::Prefix {
            candidate: Some(candidate(parameters, payload_end, active)),
            complete_end: if tool_bracket {
                last_parameter_end
            } else {
                None
            },
        };
        let complete = |parameters: &Vec<XmlishParameter>, payload_end, end| XmlishScan::Complete {
            candidate: candidate(parameters, payload_end, None),
            end,
        };
        let invalid_here = |parameters: &Vec<XmlishParameter>| XmlishScan::Invalid {
            at: marker_start,
            candidate: Some(candidate(parameters, marker_start, None)),
        };
        if marker_start == text.len() {
            return match last_parameter_end {
                Some(end) if tool_bracket => complete(&parameters, end, end),
                _ => bare_prefix(Some(candidate(&parameters, text.len(), None))),
            };
        }
        if starts_with_marker_ignore_case(text, marker_start, FUNCTION_CLOSE) {
            return if syntax != XmlishSyntax::Function && parameters.is_empty() {
                invalid_here(&parameters)
            } else {
                complete(
                    &parameters,
                    marker_start,
                    marker_start + FUNCTION_CLOSE.len(),
                )
            };
        }
        if is_marker_prefix_ignore_case(text, marker_start, FUNCTION_CLOSE) {
            return prefix(&parameters, marker_start, None);
        }
        if starts_with_marker_ignore_case(text, marker_start, PARAMETER_OPEN) {
            let name_start = marker_start + PARAMETER_OPEN.len();
            let mut name_end = name_start;
            while is_xmlish_name_byte(byte_at(text, name_end))
                && name_end - name_start <= MAX_NAME_CHARS
            {
                name_end += 1;
            }
            if name_end - name_start > MAX_NAME_CHARS {
                return invalid_here(&parameters);
            }
            if name_end == text.len() {
                return prefix(&parameters, marker_start, None);
            }
            if name_end == name_start || byte_at(text, name_end) != Some(b'>') {
                return invalid_here(&parameters);
            }
            let value_start = name_end + 1;
            let Some(close_start) = index_of_marker_ignore_case(text, PARAMETER_CLOSE, value_start)
            else {
                return prefix(&parameters, text.len(), Some(value_start));
            };
            let end = close_start + PARAMETER_CLOSE.len();
            parameters.push(XmlishParameter {
                name: Span {
                    start: name_start,
                    end: name_end,
                },
                value: Span {
                    start: value_start,
                    end: close_start,
                },
            });
            cursor = end;
            last_parameter_end = Some(end);
            continue;
        }
        if is_marker_prefix_ignore_case(text, marker_start, PARAMETER_OPEN) {
            return prefix(&parameters, marker_start, None);
        }
        if let Some(end) = last_parameter_end.filter(|_| tool_bracket) {
            return complete(&parameters, end, end);
        }
        return invalid_here(&parameters);
    }
}

/// Lexical state of a JSON object scan, carried across chunks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsonObjectScanState {
    pub depth: i64,
    pub escaped: bool,
    pub in_string: bool,
}

/// Where a JSON object scan stopped: after the closing brace, or at the end of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonObjectScan {
    pub end: usize,
    pub complete: bool,
}

/// Continues one object scan across parser spans or stream chunks.
pub fn scan_json_object(
    text: &str,
    start: usize,
    state: &mut JsonObjectScanState,
) -> JsonObjectScan {
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate().skip(start) {
        if state.in_string {
            if state.escaped {
                state.escaped = false;
            } else if *byte == b'\\' {
                state.escaped = true;
            } else if *byte == b'"' {
                state.in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => state.in_string = true,
            b'{' => state.depth += 1,
            b'}' => {
                state.depth -= 1;
                if state.depth == 0 {
                    return JsonObjectScan {
                        end: index + 1,
                        complete: true,
                    };
                }
            }
            _ => {}
        }
    }
    JsonObjectScan {
        end: text.len(),
        complete: false,
    }
}

#[cfg(test)]
#[path = "grammar_tests.rs"]
mod tests;
