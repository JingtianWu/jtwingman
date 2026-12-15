//! One call candidate classified across both grammars, standalone call blocks parsed, and full-line
//! call blocks stripped from visible text.

use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;

use crate::NameMatcher;
use crate::ProtectedRanges;
use crate::grammar::FUNCTION_OPEN;
use crate::grammar::HARMONY_CHANNEL_MARKER;
use crate::grammar::Span;
use crate::grammar::StructuralLineBreaks;
use crate::grammar::XmlishScan;
use crate::grammar::byte_at;
use crate::grammar::byte_length_within_limit;
use crate::grammar::consume_line_break;
use crate::grammar::consume_structural_line_break_after_horizontal_whitespace;
use crate::grammar::is_plain_text_tool_name_byte;
use crate::grammar::scan_xmlish_tool_call;
use crate::grammar::skip_horizontal_whitespace;
use crate::grammar::skip_line_indentation;
use crate::grammar::skip_whitespace;
use crate::grammar::starts_with_marker_ignore_case;
use crate::is_protected;
use crate::json_call::JsonScan;
use crate::json_call::scan_plain_text_json_tool_call;

/// The largest serialized payload one repaired call may have.
pub const MAX_PAYLOAD_BYTES: usize = 256_000;

/// A parsed standalone call block with its source offsets.
#[derive(Debug, Clone, PartialEq)]
pub struct PlainTextToolCallBlock {
    pub arguments: Map<String, Value>,
    pub end: usize,
    pub name: String,
    pub raw: String,
    pub start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanKind {
    Complete {
        end: usize,
        payload_start: usize,
    },
    Prefix {
        complete_end: Option<usize>,
        payload_start: Option<usize>,
    },
    Invalid {
        at: usize,
        payload_start: Option<usize>,
    },
}

/// Both grammars' scans of one candidate, and what they decide together. `next` always
/// advances past `start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallScan {
    pub json: JsonScan,
    pub xmlish: XmlishScan,
    pub matches_json: bool,
    pub matches_xmlish: bool,
    pub kind: ScanKind,
    pub next: usize,
    pub over_cap: bool,
}

impl ToolCallScan {
    /// Whether either grammar has read a nonempty tool name.
    pub(crate) fn has_named_candidate(&self) -> bool {
        [seen_json(&self.json).name, seen_xmlish(&self.xmlish).name]
            .iter()
            .flatten()
            .any(|(name, _)| name.end > name.start)
    }
}

/// What a scan names and holds: its name and whether the name is complete, and its payload.
struct Seen {
    prefix: bool,
    name: Option<(Span, bool)>,
    payload: Option<Span>,
}

fn seen_json(scan: &JsonScan) -> Seen {
    let (prefix, candidate) = match scan {
        JsonScan::Invalid { candidate, .. } => (false, candidate.as_ref()),
        JsonScan::Prefix { candidate } => (true, candidate.as_ref()),
        JsonScan::Complete { candidate, .. } => (false, Some(candidate)),
    };
    Seen {
        prefix,
        name: candidate.map(|candidate| (candidate.name, candidate.name_complete)),
        payload: candidate.and_then(|candidate| candidate.payload),
    }
}

fn seen_xmlish(scan: &XmlishScan) -> Seen {
    let (prefix, candidate) = match scan {
        XmlishScan::Invalid { candidate, .. } => (false, candidate.as_ref()),
        XmlishScan::Prefix { candidate, .. } => (true, candidate.as_ref()),
        XmlishScan::Complete { candidate, .. } => (false, Some(candidate)),
    };
    Seen {
        prefix,
        name: candidate.map(|candidate| (candidate.name, candidate.name_complete)),
        payload: candidate.and_then(|candidate| candidate.payload),
    }
}

/// Whether the scan's name may be a tool's; the payload counts only then.
fn accepted(text: &str, seen: &Seen, matcher: Option<&dyn NameMatcher>) -> (bool, Option<Span>) {
    let Some((name, complete)) = seen.name else {
        return (seen.prefix, None);
    };
    let name = &text[name.start..name.end];
    let matches = match matcher {
        None => true,
        Some(matcher) if complete => matcher.has_exact_name(name),
        Some(matcher) => matcher.has_name_prefix(name),
    };
    if matches {
        (true, seen.payload)
    } else {
        (false, None)
    }
}

fn parse_json_arguments(text: &str, payload: Span) -> Option<Map<String, Value>> {
    match serde_json::from_str(&text[payload.start..payload.end]) {
        Ok(Value::Object(arguments)) => Some(arguments),
        _ => None,
    }
}

/// Classifies the JSON or XML-ish candidate at `start`.
pub fn scan_plain_text_tool_call(
    text: &str,
    start: usize,
    matcher: Option<&dyn NameMatcher>,
    max_payload_bytes: usize,
    structural: Option<&StructuralLineBreaks>,
) -> ToolCallScan {
    let xmlish = scan_xmlish_tool_call(text, start, structural);
    let json = scan_plain_text_json_tool_call(text, start, structural);
    let xml_seen = seen_xmlish(&xmlish);
    let json_seen = seen_json(&json);
    let (xml_accepted, xml_payload) = accepted(text, &xml_seen, matcher);
    let (json_accepted, json_payload) = accepted(text, &json_seen, matcher);
    let over_cap = |payload: Option<Span>| {
        payload
            .is_some_and(|payload| byte_length_within_limit(payload, max_payload_bytes).is_none())
    };
    let xml_over_cap = over_cap(xml_payload);
    let json_over_cap = over_cap(json_payload);
    let result = |kind, next, over_cap| ToolCallScan {
        json: json.clone(),
        xmlish: xmlish.clone(),
        matches_json: json_accepted,
        matches_xmlish: xml_accepted,
        kind,
        next,
        over_cap,
    };

    if xml_accepted && let XmlishScan::Complete { candidate, end } = &xmlish {
        let payload_start = candidate.payload.map_or(*end, |payload| payload.start);
        return result(
            ScanKind::Complete {
                end: *end,
                payload_start,
            },
            *end,
            xml_over_cap,
        );
    }
    if json_accepted && let JsonScan::Complete { candidate, end } = &json {
        let payload = candidate.payload.unwrap_or(Span {
            start: *end,
            end: *end,
        });
        if json_over_cap || parse_json_arguments(text, payload).is_some() {
            return result(
                ScanKind::Complete {
                    end: *end,
                    payload_start: payload.start,
                },
                *end,
                json_over_cap,
            );
        }
        return result(
            ScanKind::Invalid {
                at: *end,
                payload_start: Some(payload.start),
            },
            *end,
            false,
        );
    }

    if xml_accepted
        && let XmlishScan::Invalid { at, .. } = &xmlish
        && xml_over_cap
        && let Some(payload) = xml_payload
    {
        let payload_start = Some(payload.start);
        return result(
            ScanKind::Invalid {
                at: *at,
                payload_start,
            },
            *at,
            true,
        );
    }
    if json_accepted
        && let JsonScan::Invalid { at, .. } = &json
        && json_over_cap
        && let Some(payload) = json_payload
    {
        let payload_start = Some(payload.start);
        return result(
            ScanKind::Invalid {
                at: *at,
                payload_start,
            },
            *at,
            true,
        );
    }

    let xml_prefix = xml_accepted && xml_seen.prefix;
    let json_prefix = json_accepted && json_seen.prefix;
    if xml_prefix || json_prefix {
        let payload = if xml_prefix {
            xml_payload
        } else {
            json_payload
        };
        let complete_end = match &xmlish {
            XmlishScan::Prefix { complete_end, .. } => *complete_end,
            _ => None,
        };
        return result(
            ScanKind::Prefix {
                complete_end,
                payload_start: payload.map(|payload| payload.start),
            },
            text.len(),
            over_cap(payload),
        );
    }

    let mut next = start + 1;
    if xml_accepted {
        next = next.max(match &xmlish {
            XmlishScan::Invalid { at, .. } => *at,
            _ => text.len(),
        });
    }
    if json_accepted {
        next = next.max(match &json {
            JsonScan::Complete { end, .. } => *end,
            JsonScan::Invalid { at, .. } => *at,
            JsonScan::Prefix { .. } => text.len(),
        });
    }
    result(
        ScanKind::Invalid {
            at: next,
            payload_start: None,
        },
        next,
        false,
    )
}

fn extract_xmlish_parameter_value(
    text: &str,
    value: Span,
    structural: Option<&StructuralLineBreaks>,
) -> String {
    let mut extracted = text[value.start..value.end].to_string();
    if consume_line_break(text, skip_horizontal_whitespace(text, value.start)).is_none()
        && let Some(boundary) =
            consume_structural_line_break_after_horizontal_whitespace(text, value.start, structural)
    {
        let offset = (boundary - value.start).min(extracted.len());
        extracted.insert(offset, '\n');
    }
    let Some(payload_start) = consume_line_break(&extracted, 0) else {
        return extracted;
    };
    let rest = &extracted[payload_start..];
    let rest = rest
        .strip_suffix("\r\n")
        .or_else(|| rest.strip_suffix('\r'))
        .or_else(|| rest.strip_suffix('\n'))
        .unwrap_or(rest);
    rest.to_string()
}

/// Which tool names may be repaired, and the payload cap.
#[derive(Debug, Clone, Default)]
pub struct ParseOptions {
    pub allowed_tool_names: Option<HashSet<String>>,
    pub max_payload_bytes: Option<usize>,
}

fn parse_block_at_any_syntax(
    text: &str,
    start: usize,
    options: &ParseOptions,
    structural: Option<&StructuralLineBreaks>,
) -> Option<PlainTextToolCallBlock> {
    let max_payload_bytes = options.max_payload_bytes.unwrap_or(MAX_PAYLOAD_BYTES);
    let allowed = |name: &str| {
        options
            .allowed_tool_names
            .as_ref()
            .is_none_or(|names| names.contains(name))
    };
    let block = |name: Span, end: usize, arguments| PlainTextToolCallBlock {
        arguments,
        end,
        name: text[name.start..name.end].to_string(),
        raw: text[start..end].to_string(),
        start,
    };
    if let JsonScan::Complete { candidate, end } =
        scan_plain_text_json_tool_call(text, start, structural)
        && let Some(payload) = candidate.payload
        && allowed(&text[candidate.name.start..candidate.name.end])
        && byte_length_within_limit(payload, max_payload_bytes).is_some()
        && let Some(arguments) = parse_json_arguments(text, payload)
    {
        return Some(block(candidate.name, end, arguments));
    }
    if let XmlishScan::Complete { candidate, end } = scan_xmlish_tool_call(text, start, structural)
        && let Some(payload) = candidate.payload
        && allowed(&text[candidate.name.start..candidate.name.end])
        && byte_length_within_limit(payload, max_payload_bytes).is_some()
    {
        let arguments = candidate
            .parameters
            .iter()
            .map(|parameter| {
                (
                    text[parameter.name.start..parameter.name.end].to_string(),
                    Value::String(extract_xmlish_parameter_value(
                        text,
                        parameter.value,
                        structural,
                    )),
                )
            })
            .collect();
        return Some(block(candidate.name, end, arguments));
    }
    None
}

/// The call blocks `text` consists of, or `None` when anything else is in it.
pub fn parse_standalone_plain_text_tool_call_blocks(
    text: &str,
    options: &ParseOptions,
    structural: Option<&StructuralLineBreaks>,
) -> Option<Vec<PlainTextToolCallBlock>> {
    let mut blocks = Vec::new();
    let mut cursor = skip_whitespace(text, 0);
    while cursor < text.len() {
        let block = parse_block_at_any_syntax(text, cursor, options, structural)?;
        cursor = skip_whitespace(text, block.end);
        blocks.push(block);
    }
    (!blocks.is_empty()).then_some(blocks)
}

fn is_line_start(text: &str, index: usize) -> bool {
    index == 0 || matches!(byte_at(text, index - 1), Some(b'\n' | b'\r'))
}

/// Whether some line could open a call: three quick patterns.
fn has_call_shaped_line(text: &str) -> bool {
    (0..text.len())
        .filter(|index| is_line_start(text, *index))
        .any(|index| {
            let start = skip_line_indentation(text, index);
            let rest = &text[start..];
            let bracket_name = |rest: &str| {
                let name = rest
                    .bytes()
                    .take_while(|byte| is_plain_text_tool_name_byte(Some(*byte)))
                    .count();
                name > 0 && rest.as_bytes().get(name) == Some(&b']')
            };
            let bracket = rest.strip_prefix('[').is_some_and(|rest| {
                bracket_name(rest) || rest.strip_prefix("tool:").is_some_and(bracket_name)
            });
            let channel_rest = rest.strip_prefix(HARMONY_CHANNEL_MARKER).unwrap_or(rest);
            let harmony = ["commentary", "analysis", "final"].iter().any(|channel| {
                channel_rest.strip_prefix(channel).is_some_and(|after| {
                    let spaces = after.len() - after.trim_start_matches([' ', '\t']).len();
                    spaces > 0 && after[spaces..].starts_with("to=")
                })
            });
            bracket || harmony || starts_with_marker_ignore_case(text, start, FUNCTION_OPEN)
        })
}

/// Removes full-line standalone call blocks from visible text, keeping protected ones.
pub fn strip_plain_text_tool_call_blocks(
    text: &str,
    protected: Option<&ProtectedRanges>,
) -> String {
    if text.is_empty() || !has_call_shaped_line(text) {
        return text.to_string();
    }
    let ranges = protected.map(|resolve| resolve(text)).unwrap_or_default();
    let scan_at = |at| scan_plain_text_tool_call(text, at, None, MAX_PAYLOAD_BYTES, None);
    let mut result = String::new();
    let mut cursor = 0;
    let mut index = 0;
    while index < text.len() {
        if !is_line_start(text, index) {
            index += 1;
            continue;
        }
        let block_start = skip_line_indentation(text, index);
        if is_protected(block_start, &ranges) {
            index += 1;
            continue;
        }
        let scan = scan_at(block_start);
        let mut block_end = match scan.kind {
            ScanKind::Prefix {
                complete_end: None, ..
            } => {
                result.push_str(&text[cursor..]);
                return result;
            }
            ScanKind::Invalid { .. } => {
                // The scanner owns everything before `next` as one malformed candidate, so
                // line starts inside its payload are not rescanned.
                index = (index + 1).max(scan.next);
                continue;
            }
            ScanKind::Complete { end, .. } => end,
            ScanKind::Prefix {
                complete_end: Some(end),
                ..
            } => end,
        };
        result.push_str(&text[cursor..index]);
        loop {
            let adjacent_start = skip_line_indentation(text, block_end);
            if is_protected(adjacent_start, &ranges) {
                break;
            }
            let adjacent_end = match scan_at(adjacent_start).kind {
                ScanKind::Complete { end, .. } => Some(end),
                ScanKind::Prefix { complete_end, .. } => complete_end,
                ScanKind::Invalid { .. } => None,
            };
            match adjacent_end {
                Some(end) if end > block_end => block_end = end,
                _ => break,
            }
        }
        let line_break_start = skip_line_indentation(text, block_end);
        cursor = if line_break_start == text.len() {
            line_break_start
        } else {
            consume_line_break(text, line_break_start).unwrap_or(block_end)
        };
        index = cursor;
    }
    result.push_str(&text[cursor..]);
    result
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
