//! A reply's contract events with plain-text calls held back while undecided. Text from a line
//! start that may be a call is held with every later event; text that proves not to be one is sent
//! on; a complete call followed by more text is removed and the rest sent; the reply's end decides
//! the rest.
//!
//! JT records each block when its end event arrives, from that event's partial, so a text block
//! whose calls are certain to be removed has them removed at its end, a block with no visible text
//! is not sent, and held blocks are sent again at the reply's end as start, one delta and end. A
//! call past the cap is never promoted and is removed. A candidate is held within its own text
//! block; later blocks are held whole until the end.

use codex_protocol::conversation::AssistantMessageEvent;

use crate::ProtectedRanges;
use crate::ToolNames;
use crate::grammar::byte_at;
use crate::grammar::skip_line_indentation;
use crate::is_blank;
use crate::is_protected;
use crate::protection::ProtectionScanState;
use crate::scan::MAX_PAYLOAD_BYTES;
use crate::scan::scan_plain_text_tool_call;
use crate::sequences::ScrubOptions;
use crate::sequences::is_prefix;
use crate::sequences::project_scrubbed_plain_text_tool_call_message;
use crate::sequences::scanned_call;
use crate::stream_end::Classification;

/// Visible text kept to decide whether a candidate is inside Markdown code.
const MAX_PROTECTION_CONTEXT_BYTES: usize = 1_000_000;
/// A candidate this short is classified on every delta; longer ones as they double.
const FIRST_SCAN_BYTES: usize = 256;

/// The text block being streamed.
pub(crate) struct Block {
    pub(crate) content_index: usize,
    /// Its start and blank deltas, held until visible text arrives.
    pub(crate) held: Vec<AssistantMessageEvent>,
    pub(crate) started: bool,
    /// The text sent for it.
    pub(crate) emitted: String,
    pub(crate) at_line_start: bool,
}

impl Block {
    fn new(content_index: usize) -> Self {
        Self {
            content_index,
            held: Vec::new(),
            started: false,
            emitted: String::new(),
            at_line_start: true,
        }
    }
}

/// A held candidate: its text from the line it starts on, and every event since.
pub(crate) struct Pending {
    pub(crate) content_index: usize,
    pub(crate) buffer: String,
    pub(crate) entries: Vec<AssistantMessageEvent>,
    /// How many of `entries` are the block's start and blank text held before the candidate.
    pub(crate) lead: usize,
    pub(crate) block_closed: bool,
    pub(crate) next_scan: usize,
}

/// The repair of one reply's events for a request with tools.
pub struct PlainTextToolCallStream {
    pub(crate) names: ToolNames,
    /// Markdown code ranges: the fence fast path assumes a resolver of exactly these.
    pub(crate) protected: Option<Box<ProtectedRanges>>,
    pub(crate) context: String,
    pub(crate) context_overflow: bool,
    pub(crate) fences: ProtectionScanState,
    pub(crate) block: Option<Block>,
    pub(crate) pending: Option<Pending>,
    /// Visible text has been sent, so the reply cannot be only calls.
    pub(crate) shown_text: bool,
    pub(crate) saw_start: bool,
}

pub(crate) fn next_at_line_start(previous: bool, text: &str) -> bool {
    match text.as_bytes().last() {
        None => previous,
        Some(last) => *last == b'\n' || *last == b'\r',
    }
}

impl PlainTextToolCallStream {
    pub fn new(names: ToolNames, protected: Option<Box<ProtectedRanges>>) -> Self {
        Self {
            names,
            protected,
            context: String::new(),
            context_overflow: false,
            fences: ProtectionScanState::default(),
            block: None,
            pending: None,
            shown_text: false,
            saw_start: false,
        }
    }

    /// The events to send for one event of the reply.
    pub fn push(&mut self, event: AssistantMessageEvent) -> Vec<AssistantMessageEvent> {
        let mut out = Vec::new();
        if matches!(
            event,
            AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
        ) {
            self.end(Some(event), &mut out);
            return out;
        }
        if let Some(pending) = self.pending.as_mut() {
            let open = !pending.block_closed;
            match &event {
                AssistantMessageEvent::TextDelta {
                    content_index,
                    delta,
                    ..
                } if open && *content_index == pending.content_index => {
                    pending.buffer.push_str(delta);
                    pending.entries.push(event);
                    self.classify_open(&mut out, false);
                }
                AssistantMessageEvent::TextEnd { content_index, .. }
                    if open && *content_index == pending.content_index =>
                {
                    pending.entries.push(event);
                    pending.block_closed = true;
                    self.classify_open(&mut out, true);
                }
                _ => pending.entries.push(event),
            }
            return out;
        }
        match event {
            AssistantMessageEvent::TextDelta {
                content_index,
                delta,
                ..
            } => self.visible_delta(content_index, delta, &mut out),
            event => self.release(event, &mut out),
        }
        out
    }

    /// The events to send when the reply's events stop without an end.
    pub fn finish(&mut self) -> Vec<AssistantMessageEvent> {
        let mut out = Vec::new();
        self.end(None, &mut out);
        out
    }

    /// The open block, when it is `content_index`'s.
    pub(crate) fn take_block(&mut self, content_index: usize) -> Option<Block> {
        if self
            .block
            .as_ref()
            .is_some_and(|block| block.content_index == content_index)
        {
            self.block.take()
        } else {
            None
        }
    }

    fn block_for(&mut self, content_index: usize) -> &mut Block {
        if self
            .block
            .as_ref()
            .is_some_and(|block| block.content_index != content_index)
        {
            self.block = None;
        }
        self.block.get_or_insert_with(|| {
            // A delta with no start of its own has nothing to hold.
            let mut block = Block::new(content_index);
            block.started = true;
            block
        })
    }

    fn advance_context(&mut self, text: &str) {
        if self.protected.is_none() || self.context_overflow {
            return;
        }
        if self.context.len() + text.len() > MAX_PROTECTION_CONTEXT_BYTES {
            self.context = String::new();
            self.context_overflow = true;
            return;
        }
        self.context.push_str(text);
        self.fences.advance(text);
    }

    /// Sends an event without looking for candidates in it.
    pub(crate) fn release(
        &mut self,
        event: AssistantMessageEvent,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        match event {
            AssistantMessageEvent::Start { .. } => {
                self.saw_start = true;
                out.push(event);
            }
            AssistantMessageEvent::TextStart { content_index, .. } => {
                if self
                    .block
                    .as_ref()
                    .is_some_and(|block| block.content_index != content_index)
                {
                    self.block = None;
                }
                let block = self.block.get_or_insert_with(|| Block::new(content_index));
                if !block.started {
                    block.held.push(event);
                }
            }
            AssistantMessageEvent::TextDelta {
                content_index,
                delta,
                ..
            } => self.release_text(content_index, delta, out),
            event @ AssistantMessageEvent::TextEnd { .. } => self.release_text_end(event, out),
            event => out.push(event),
        }
    }

    /// Sends visible text, holding blank text until the block shows something.
    pub(crate) fn release_text(
        &mut self,
        content_index: usize,
        text: String,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        if text.is_empty() {
            return;
        }
        let blank = is_blank(&text);
        let block = self.block_for(content_index);
        block.at_line_start = next_at_line_start(block.at_line_start, &text);
        let event = AssistantMessageEvent::TextDelta {
            content_index,
            delta: text.clone(),
            partial: None,
        };
        if !block.started && blank {
            block.held.push(event);
        } else {
            if !block.started {
                block.started = true;
                for held in std::mem::take(&mut block.held) {
                    if let AssistantMessageEvent::TextDelta { delta, .. } = &held {
                        block.emitted.push_str(delta);
                    }
                    out.push(held);
                }
            }
            block.emitted.push_str(&text);
            out.push(event);
            self.shown_text |= !blank;
        }
        self.advance_context(&text);
    }

    /// Ends a text block: calls certain to be removed are removed from it, since JT records it
    /// now, and a block that showed nothing is dropped.
    pub(crate) fn release_text_end(
        &mut self,
        event: AssistantMessageEvent,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        let AssistantMessageEvent::TextEnd {
            content_index,
            content,
            partial,
        } = event
        else {
            return;
        };
        let block = self.take_block(content_index);
        let (content, partial) = match project_scrubbed_plain_text_tool_call_message(
            &partial,
            &self.names,
            self.protected.as_deref(),
            ScrubOptions {
                preserve_empty_text_blocks: true,
                ..ScrubOptions::default()
            },
        ) {
            Some(projection) => (
                projection
                    .text_for(content_index)
                    .unwrap_or_default()
                    .to_string(),
                projection.message,
            ),
            None => (content, partial),
        };
        let (started, held, emitted) = match block {
            Some(block) => (block.started, block.held, block.emitted),
            None => (true, Vec::new(), String::new()),
        };
        if !started && is_blank(&content) {
            return;
        }
        let mut emitted = emitted;
        for held in held {
            if let AssistantMessageEvent::TextDelta { delta, .. } = &held {
                emitted.push_str(delta);
            }
            out.push(held);
        }
        if let Some(rest) = content.strip_prefix(emitted.as_str())
            && !rest.is_empty()
        {
            self.shown_text |= !is_blank(rest);
            out.push(AssistantMessageEvent::TextDelta {
                content_index,
                delta: rest.to_string(),
                partial: None,
            });
        }
        out.push(AssistantMessageEvent::TextEnd {
            content_index,
            content,
            partial,
        });
    }

    fn visible_delta(
        &mut self,
        content_index: usize,
        delta: String,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        let at_line_start = self.block_for(content_index).at_line_start;
        let Some(call_start) = self.potential_call_start(&delta, at_line_start) else {
            self.release_text(content_index, delta, out);
            return;
        };
        self.release_text(content_index, delta[..call_start].to_string(), out);
        let candidate = delta[call_start..].to_string();
        let block = self.block_for(content_index);
        let mut entries = if block.started {
            Vec::new()
        } else {
            std::mem::take(&mut block.held)
        };
        let lead = entries.len();
        entries.push(AssistantMessageEvent::TextDelta {
            content_index,
            delta: candidate.clone(),
            partial: None,
        });
        self.pending = Some(Pending {
            content_index,
            buffer: candidate,
            entries,
            lead,
            block_closed: false,
            next_scan: FIRST_SCAN_BYTES,
        });
        self.classify_open(out, false);
    }

    /// Where in `delta` a line may start a call outside Markdown code.
    fn potential_call_start(&self, delta: &str, at_line_start: bool) -> Option<usize> {
        let call_start = find_potential_call_start(delta, at_line_start, &self.names, &|_| false)?;
        let Some(resolve) = self.protected.as_deref() else {
            return Some(call_start);
        };
        if self.context_overflow {
            // The kept history no longer proves what is code; the reply's end decides.
            return None;
        }
        if let Some(lookup) = self.fences.fast_path(delta) {
            return find_potential_call_start(delta, at_line_start, &self.names, &|offset| {
                lookup.is_protected(offset)
            });
        }
        let ranges = resolve(&format!("{}{delta}", self.context));
        let base = self.context.len();
        find_potential_call_start(delta, at_line_start, &self.names, &|offset| {
            is_protected(base + offset, &ranges)
        })
    }

    /// Classifies the held candidate while its block streams, sending what is decided.
    fn classify_open(&mut self, out: &mut Vec<AssistantMessageEvent>, authoritative: bool) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        let length = pending.buffer.len();
        if !(authoritative
            || length > MAX_PAYLOAD_BYTES
            || length <= FIRST_SCAN_BYTES
            || length >= pending.next_scan)
        {
            self.pending = Some(pending);
            return;
        }
        pending.next_scan = (length + 1).max(pending.next_scan * 2);
        match self.classify(&pending, false) {
            Classification::Complete | Classification::Incomplete => self.pending = Some(pending),
            Classification::FalsePositive => {
                for event in pending.entries {
                    self.release(event, out);
                }
            }
            Classification::Stripped(text) => {
                let rest = pending.entries.split_off(pending.lead);
                let block = self.block_for(pending.content_index);
                if !block.started {
                    block.held = pending.entries;
                }
                // The suffix can contain another call or unfinished candidate after prose.
                self.visible_delta(pending.content_index, text, out);
                if let Some(end) = rest
                    .into_iter()
                    .find(|event| matches!(event, AssistantMessageEvent::TextEnd { .. }))
                {
                    out.extend(self.push(end));
                }
            }
        }
    }
}

/// The offset of the first line in `text` whose start may be a call to one of `names`.
pub(crate) fn find_potential_call_start(
    text: &str,
    at_line_start: bool,
    names: &ToolNames,
    is_protected: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    let mut index = 0;
    while index < text.len() {
        let line_start = (index == 0 && at_line_start)
            || (index > 0 && matches!(byte_at(text, index - 1), Some(b'\n' | b'\r')));
        if !line_start {
            index += 1;
            continue;
        }
        let start = skip_line_indentation(text, index);
        if is_protected(start) {
            index += 1;
            continue;
        }
        let scan = scan_plain_text_tool_call(text, start, Some(names), MAX_PAYLOAD_BYTES, None);
        if is_prefix(&scan) || scanned_call(&scan).is_some() {
            return Some(index);
        }
        index = (index + 1).max(scan.next);
    }
    None
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
