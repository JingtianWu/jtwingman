//! The JSON-payload call forms: `[tool:name]{...}`, `[name]` then a line break and `{...}` closed
//! by `[/name]` or `[END_TOOL_REQUEST]`, and Harmony's `<|channel|>commentary to=name
//! code<|message|>{...}<|call|>`.

use crate::grammar::END_TOOL_REQUEST;
use crate::grammar::HARMONY_CALL_MARKER;
use crate::grammar::HARMONY_CHANNEL_MARKER;
use crate::grammar::HARMONY_MESSAGE_MARKER;
use crate::grammar::JsonObjectScanState;
use crate::grammar::MAX_NAME_CHARS;
use crate::grammar::Span;
use crate::grammar::StructuralLineBreaks;
use crate::grammar::byte_at;
use crate::grammar::consume_structural_line_break_after_horizontal_whitespace;
use crate::grammar::is_plain_text_tool_name_byte;
use crate::grammar::scan_json_object;
use crate::grammar::skip_horizontal_whitespace;
use crate::grammar::skip_whitespace;

const HARMONY_CHANNELS: [&str; 3] = ["commentary", "analysis", "final"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonSyntax {
    Harmony,
    NamedBracket,
    ToolBracket,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonCandidate {
    pub json: Option<JsonObjectScanState>,
    pub name: Span,
    pub name_complete: bool,
    pub payload: Option<Span>,
    pub syntax: JsonSyntax,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonScan {
    Invalid {
        at: usize,
        candidate: Option<JsonCandidate>,
    },
    Prefix {
        candidate: Option<JsonCandidate>,
    },
    /// The candidate's name is complete and its payload set.
    Complete {
        candidate: JsonCandidate,
        end: usize,
    },
}

enum Opening {
    Complete { cursor: usize, value: JsonCandidate },
    Stopped(JsonScan),
}

fn candidate(syntax: JsonSyntax, name: Span, name_complete: bool) -> JsonCandidate {
    JsonCandidate {
        json: None,
        name,
        name_complete,
        payload: None,
        syntax,
    }
}

fn prefix(candidate: Option<JsonCandidate>) -> Opening {
    Opening::Stopped(JsonScan::Prefix { candidate })
}

fn invalid(at: usize, candidate: Option<JsonCandidate>) -> Opening {
    Opening::Stopped(JsonScan::Invalid { at, candidate })
}

/// Whether the rest of `text` from `start` is a proper prefix of `literal`.
fn is_literal_prefix_at(text: &str, start: usize, literal: &str) -> bool {
    let Some(rest) = text.as_bytes().get(start..) else {
        return false;
    };
    rest.len() < literal.len() && literal.as_bytes().starts_with(rest)
}

fn starts_with_at(text: &str, cursor: usize, literal: &str) -> bool {
    text.as_bytes()
        .get(cursor..)
        .is_some_and(|rest| rest.starts_with(literal.as_bytes()))
}

/// The end of a tool name, or `None` past 120 characters.
fn scan_tool_name_end(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    while is_plain_text_tool_name_byte(byte_at(text, end)) {
        if end - start == MAX_NAME_CHARS {
            return None;
        }
        end += 1;
    }
    Some(end)
}

fn named(syntax: JsonSyntax, name: Span) -> Option<JsonCandidate> {
    (name.start != name.end).then(|| candidate(syntax, name, false))
}

fn scan_bracket_opening(
    text: &str,
    start: usize,
    structural: Option<&StructuralLineBreaks>,
) -> Opening {
    let mut cursor = start + 1;
    let mut syntax = JsonSyntax::NamedBracket;
    if starts_with_at(text, cursor, "tool:") {
        syntax = JsonSyntax::ToolBracket;
        cursor += "tool:".len();
    } else if is_literal_prefix_at(text, cursor, "tool:") {
        return prefix(None);
    }
    let name_start = cursor;
    let Some(name_end) = scan_tool_name_end(text, name_start) else {
        return invalid(name_start + MAX_NAME_CHARS, None);
    };
    let name = Span {
        start: name_start,
        end: name_end,
    };
    cursor = name_end;
    if cursor == text.len() {
        return prefix(named(syntax, name));
    }
    if name_start == name_end || byte_at(text, cursor) != Some(b']') {
        return invalid(cursor, None);
    }
    cursor += 1;
    let value = candidate(syntax, name, true);
    if syntax == JsonSyntax::NamedBracket {
        let horizontal_end = skip_horizontal_whitespace(text, cursor);
        if horizontal_end == text.len() {
            return prefix(Some(value));
        }
        match consume_structural_line_break_after_horizontal_whitespace(text, cursor, structural) {
            Some(after) => cursor = after,
            None => return invalid(horizontal_end, Some(value)),
        }
    }
    Opening::Complete { cursor, value }
}

fn scan_harmony_opening(text: &str, start: usize) -> Opening {
    let mut cursor = start;
    if starts_with_at(text, cursor, HARMONY_CHANNEL_MARKER) {
        cursor += HARMONY_CHANNEL_MARKER.len();
    } else if is_literal_prefix_at(text, cursor, HARMONY_CHANNEL_MARKER) {
        return prefix(None);
    } else if byte_at(text, cursor) == Some(b'<') {
        return invalid(cursor, None);
    }

    let Some(channel) = HARMONY_CHANNELS
        .iter()
        .find(|channel| starts_with_at(text, cursor, channel))
    else {
        return if HARMONY_CHANNELS
            .iter()
            .any(|channel| is_literal_prefix_at(text, cursor, channel))
        {
            prefix(None)
        } else {
            invalid(cursor, None)
        };
    };
    cursor += channel.len();
    if cursor == text.len() {
        return prefix(None);
    }
    if !matches!(byte_at(text, cursor), Some(b' ' | b'\t')) {
        return invalid(cursor, None);
    }
    cursor = skip_horizontal_whitespace(text, cursor);
    if !starts_with_at(text, cursor, "to=") {
        return if is_literal_prefix_at(text, cursor, "to=") {
            prefix(None)
        } else {
            invalid(cursor, None)
        };
    }
    cursor += "to=".len();

    let name_start = cursor;
    let Some(name_end) = scan_tool_name_end(text, name_start) else {
        return invalid(name_start + MAX_NAME_CHARS, None);
    };
    let name = Span {
        start: name_start,
        end: name_end,
    };
    cursor = name_end;
    if cursor == text.len() {
        return prefix(named(JsonSyntax::Harmony, name));
    }
    if name_start == name_end || !matches!(byte_at(text, cursor), Some(b' ' | b'\t')) {
        return invalid(cursor, None);
    }
    cursor = skip_horizontal_whitespace(text, cursor);
    let value = candidate(JsonSyntax::Harmony, name, true);
    if !starts_with_at(text, cursor, "code") {
        return if is_literal_prefix_at(text, cursor, "code") {
            prefix(Some(value))
        } else {
            invalid(cursor, Some(value))
        };
    }
    cursor = skip_whitespace(text, cursor + "code".len());
    if starts_with_at(text, cursor, HARMONY_MESSAGE_MARKER) {
        cursor = skip_whitespace(text, cursor + HARMONY_MESSAGE_MARKER.len());
    } else if is_literal_prefix_at(text, cursor, HARMONY_MESSAGE_MARKER) {
        return prefix(Some(value));
    } else if byte_at(text, cursor) == Some(b'<') {
        return invalid(cursor, Some(value));
    }
    Opening::Complete { cursor, value }
}

/// The structural scan of a JSON-payload call at `start`, uncapped.
pub fn scan_plain_text_json_tool_call(
    text: &str,
    start: usize,
    structural: Option<&StructuralLineBreaks>,
) -> JsonScan {
    let opening = if byte_at(text, start) == Some(b'[') {
        scan_bracket_opening(text, start, structural)
    } else {
        scan_harmony_opening(text, start)
    };
    let (cursor, value) = match opening {
        Opening::Complete { cursor, value } => (cursor, value),
        Opening::Stopped(scan) => return scan,
    };

    let payload_start = skip_whitespace(text, cursor);
    if payload_start == text.len() {
        return JsonScan::Prefix {
            candidate: Some(value),
        };
    }
    if byte_at(text, payload_start) != Some(b'{') {
        return JsonScan::Invalid {
            at: payload_start,
            candidate: Some(value),
        };
    }

    let mut state = JsonObjectScanState::default();
    let json = scan_json_object(text, payload_start, &mut state);
    let with_payload = JsonCandidate {
        json: Some(state),
        payload: Some(Span {
            start: payload_start,
            end: json.end,
        }),
        ..value
    };
    if !json.complete {
        return JsonScan::Prefix {
            candidate: Some(with_payload),
        };
    }

    let named_bracket = with_payload.syntax == JsonSyntax::NamedBracket;
    let closing_start = skip_whitespace(text, json.end);
    if named_bracket && closing_start == text.len() {
        return JsonScan::Prefix {
            candidate: Some(with_payload),
        };
    }
    let name_close = format!(
        "[/{}]",
        &text[with_payload.name.start..with_payload.name.end]
    );
    let closings: Vec<&str> = if named_bracket {
        vec![END_TOOL_REQUEST, &name_close]
    } else {
        vec![HARMONY_CALL_MARKER, END_TOOL_REQUEST, &name_close]
    };
    let complete = |end| JsonScan::Complete {
        candidate: JsonCandidate {
            json: None,
            ..with_payload.clone()
        },
        end,
    };
    for closing in closings {
        if starts_with_at(text, closing_start, closing) {
            return complete(closing_start + closing.len());
        }
        if closing_start < text.len() && is_literal_prefix_at(text, closing_start, closing) {
            return JsonScan::Prefix {
                candidate: Some(with_payload),
            };
        }
    }
    if named_bracket {
        JsonScan::Invalid {
            at: closing_start,
            candidate: Some(with_payload),
        }
    } else {
        complete(json.end)
    }
}
