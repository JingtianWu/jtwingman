//! Runs of adjacent calls in a reply's text, and the reply with them removed.

use std::collections::BTreeMap;
use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::TextContent;

use crate::NameMatcher;
use crate::ProtectedRanges;
use crate::grammar::Span;
use crate::grammar::byte_at;
use crate::grammar::consume_line_break;
use crate::grammar::skip_line_indentation;
use crate::grammar::skip_whitespace;
use crate::is_blank;
use crate::is_protected;
use crate::scan::MAX_PAYLOAD_BYTES;
use crate::scan::ScanKind;
use crate::scan::ToolCallScan;
use crate::scan::scan_plain_text_tool_call;

/// A reply's text blocks joined, with where each block sits in the joined text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) text: String,
    pub(crate) parts: Vec<Part>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) content_index: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Candidate {
    /// Where one part ends and the next begins.
    pub(crate) fn boundaries(&self) -> Vec<usize> {
        self.parts.iter().skip(1).map(|part| part.start).collect()
    }
}

/// The reply's text blocks, unless they are blank.
pub(crate) fn extract_candidate(message: &AssistantMessage) -> Option<Candidate> {
    let mut candidate = Candidate::default();
    for (content_index, block) in message.content.iter().enumerate() {
        if let AssistantBlock::Text(text) = block {
            let start = candidate.text.len();
            candidate.text.push_str(&text.text);
            candidate.parts.push(Part {
                content_index,
                start,
                end: candidate.text.len(),
            });
        }
    }
    (!is_blank(&candidate.text)).then_some(candidate)
}

/// A run of calls; `active_start` is where an unfinished last call begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sequence {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) active_start: Option<usize>,
    pub(crate) over_cap: bool,
}

pub(crate) struct ScannedCall {
    pub(crate) end: usize,
    pub(crate) incomplete: bool,
    pub(crate) over_cap: bool,
    pub(crate) payload_start: usize,
}

pub(crate) fn scanned_call(scan: &ToolCallScan) -> Option<ScannedCall> {
    match scan.kind {
        ScanKind::Complete { end, payload_start } => Some(ScannedCall {
            end,
            incomplete: false,
            over_cap: scan.over_cap,
            payload_start,
        }),
        ScanKind::Prefix {
            payload_start: Some(payload_start),
            ..
        } if scan.over_cap => Some(ScannedCall {
            end: scan.next,
            incomplete: true,
            over_cap: true,
            payload_start,
        }),
        ScanKind::Invalid {
            at,
            payload_start: Some(payload_start),
        } if scan.over_cap => Some(ScannedCall {
            end: at,
            incomplete: false,
            over_cap: true,
            payload_start,
        }),
        _ => None,
    }
}

pub(crate) fn is_prefix(scan: &ToolCallScan) -> bool {
    matches!(scan.kind, ScanKind::Prefix { .. })
}

/// After a removed call, its line's trailing indentation and line break go too.
pub(crate) fn consume_removed_line_end(text: &str, end: usize) -> usize {
    let line_break_start = skip_line_indentation(text, end);
    if line_break_start == text.len() {
        return line_break_start;
    }
    consume_line_break(text, line_break_start).unwrap_or(end)
}

/// The end of the character that takes a payload past the cap.
fn over_cap_offset(text: &str, start: usize) -> Option<usize> {
    let limit = start + MAX_PAYLOAD_BYTES;
    if text.len() <= limit {
        return None;
    }
    let mut end = limit + 1;
    while !text.is_char_boundary(end) {
        end += 1;
    }
    Some(end)
}

pub(crate) struct SequenceScan<'a> {
    pub(crate) text: &'a str,
    pub(crate) matcher: &'a dyn NameMatcher,
    pub(crate) boundaries: &'a [usize],
    pub(crate) protected: &'a [Span],
}

pub(crate) fn find_call_sequences(scan: &SequenceScan<'_>) -> Vec<Sequence> {
    let text = scan.text;
    let boundaries = scan.boundaries;
    let boundary_set: HashSet<usize> = boundaries.iter().copied().collect();
    let structural = (!boundary_set.is_empty()).then_some(&boundary_set);
    let scan_at =
        |at| scan_plain_text_tool_call(text, at, Some(scan.matcher), MAX_PAYLOAD_BYTES, structural);
    let mut sequences = Vec::new();
    let mut boundary_index = 0;
    let mut index = 0;
    while index < text.len() {
        let line_start = index == 0
            || matches!(byte_at(text, index - 1), Some(b'\n' | b'\r'))
            || boundary_set.contains(&index);
        if !line_start {
            index += 1;
            continue;
        }
        let sequence_start = index;
        let mut call_start = skip_line_indentation(text, index);
        if is_protected(call_start, scan.protected) {
            index += 1;
            continue;
        }
        let mut sequence_end = call_start;
        let mut has_over_cap = false;
        let mut active_start = None;
        let mut call_count = 0;
        let first = scan_at(call_start);
        let mut call = scanned_call(&first);
        if call.is_none() && is_prefix(&first) && first.has_named_candidate() {
            active_start = Some(call_start);
            call_count = 1;
            sequence_end = text.len();
        }
        while let Some(current) = call.as_mut()
            && call_start < text.len()
        {
            if current.incomplete && current.over_cap {
                let limit = over_cap_offset(text, current.payload_start).unwrap_or(usize::MAX);
                while boundary_index < boundaries.len() && boundaries[boundary_index] < limit {
                    boundary_index += 1;
                }
                while boundary_index < boundaries.len() {
                    let offset = boundaries[boundary_index];
                    boundary_index += 1;
                    if scanned_call(&scan_at(skip_line_indentation(text, offset))).is_some() {
                        current.end = offset;
                        current.incomplete = false;
                        break;
                    }
                }
            }
            call_count += 1;
            has_over_cap |= current.over_cap;
            sequence_end = consume_removed_line_end(text, current.end);
            if current.incomplete {
                active_start = Some(call_start);
                break;
            }
            let next_start = skip_whitespace(text, current.end);
            if next_start >= text.len() || is_protected(next_start, scan.protected) {
                break;
            }
            let next_scan = scan_at(next_start);
            let Some(next) = scanned_call(&next_scan) else {
                if is_prefix(&next_scan) && next_scan.has_named_candidate() {
                    active_start = Some(next_start);
                    sequence_end = text.len();
                }
                break;
            };
            call_start = next_start;
            call = Some(next);
        }
        if call_count > 0 {
            let aggregate_over_cap = sequence_end - sequence_start > MAX_PAYLOAD_BYTES;
            sequences.push(Sequence {
                start: sequence_start,
                end: sequence_end,
                active_start,
                over_cap: has_over_cap || aggregate_over_cap,
            });
            index = sequence_end.max(index + 1);
            continue;
        }
        index = (index + 1).max(first.next);
    }
    sequences
}

pub(crate) fn find_candidate_call_sequences(
    candidate: &Candidate,
    matcher: &dyn NameMatcher,
    protected: Option<&ProtectedRanges>,
) -> Vec<Sequence> {
    let ranges = protected
        .map(|resolve| resolve(&candidate.text))
        .unwrap_or_default();
    find_call_sequences(&SequenceScan {
        text: &candidate.text,
        matcher,
        boundaries: &candidate.boundaries(),
        protected: &ranges,
    })
}

/// Removes sorted ranges from consecutive pieces of the text they were found in.
pub(crate) struct RangeRemover<'a> {
    ranges: &'a [Span],
    index: usize,
}

impl<'a> RangeRemover<'a> {
    pub(crate) fn new(ranges: &'a [Span]) -> Self {
        Self { ranges, index: 0 }
    }

    /// `text` with the ranges removed, where `text` starts at `offset` in the source.
    pub(crate) fn remove(&mut self, text: &str, offset: usize) -> String {
        let end_offset = offset + text.len();
        while self
            .ranges
            .get(self.index)
            .is_some_and(|range| range.end <= offset)
        {
            self.index += 1;
        }
        let mut result = String::new();
        let mut cursor = 0;
        while let Some(range) = self.ranges.get(self.index)
            && range.start < end_offset
        {
            let start = range.start.saturating_sub(offset);
            let end = text.len().min(range.end - offset);
            if end > start {
                result.push_str(&text[cursor..cursor.max(start)]);
                cursor = cursor.max(end);
            }
            if range.end > end_offset {
                break;
            }
            self.index += 1;
        }
        if cursor == 0 {
            return text.to_string();
        }
        result.push_str(&text[cursor..]);
        result
    }
}

pub(crate) fn sequence_spans(sequences: &[Sequence]) -> Vec<Span> {
    sequences
        .iter()
        .map(|sequence| Span {
            start: sequence.start,
            end: sequence.end,
        })
        .collect()
}

/// A reply with calls removed or promoted, and where each kept source block went.
#[derive(Debug, Clone, PartialEq)]
pub struct Projection {
    pub message: AssistantMessage,
    pub source_to_projected: BTreeMap<usize, usize>,
}

impl Projection {
    /// The text the projection gives the source block `content_index`, if it kept it as text.
    pub fn text_for(&self, content_index: usize) -> Option<&str> {
        let index = self.source_to_projected.get(&content_index)?;
        match self.message.content.get(*index) {
            Some(AssistantBlock::Text(text)) => Some(&text.text),
            _ => None,
        }
    }
}

pub(crate) fn project_ranges_onto_message(
    message: &AssistantMessage,
    candidate: &Candidate,
    ranges: &[Span],
    preserve_empty_text_blocks: bool,
) -> Projection {
    let mut remover = RangeRemover::new(ranges);
    let mut content = Vec::new();
    let mut source_to_projected = BTreeMap::new();
    for (index, block) in message.content.iter().enumerate() {
        let part = candidate
            .parts
            .iter()
            .find(|part| part.content_index == index);
        let (Some(part), AssistantBlock::Text(text)) = (part, block) else {
            source_to_projected.insert(index, content.len());
            content.push(block.clone());
            continue;
        };
        let kept = remover.remove(&text.text, part.start);
        if !kept.is_empty() || preserve_empty_text_blocks {
            source_to_projected.insert(index, content.len());
            content.push(AssistantBlock::Text(TextContent {
                text: kept,
                ..text.clone()
            }));
        }
    }
    Projection {
        message: AssistantMessage {
            content,
            ..message.clone()
        },
        source_to_projected,
    }
}

/// How hard a scrub removes calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScrubOptions {
    /// Remove every recognized call, even in a reply that is only calls.
    pub force_known_candidates: bool,
    /// Remove an unfinished last call too.
    pub force_incomplete_candidates: bool,
    pub preserve_empty_text_blocks: bool,
}

/// The reply with unsafe or mixed calls removed: calls over the cap, every call when visible
/// text is outside them, or as `options` force. `None` when nothing is removed.
pub fn project_scrubbed_plain_text_tool_call_message(
    message: &AssistantMessage,
    matcher: &dyn NameMatcher,
    protected: Option<&ProtectedRanges>,
    options: ScrubOptions,
) -> Option<Projection> {
    let candidate = extract_candidate(message)?;
    let sequences = find_candidate_call_sequences(&candidate, matcher, protected);
    let all = sequence_spans(&sequences);
    let visible_outside_calls = !is_blank(&RangeRemover::new(&all).remove(&candidate.text, 0));
    let ranges: Vec<Span> = sequences
        .iter()
        .filter(|sequence| {
            options.force_known_candidates
                || sequence.over_cap
                || visible_outside_calls
                || (options.force_incomplete_candidates && sequence.active_start.is_some())
        })
        .map(|sequence| Span {
            start: sequence.start,
            end: sequence.end,
        })
        .collect();
    (!ranges.is_empty()).then(|| {
        project_ranges_onto_message(
            message,
            &candidate,
            &ranges,
            options.preserve_empty_text_blocks,
        )
    })
}

#[cfg(test)]
#[path = "sequences_tests.rs"]
mod tests;
