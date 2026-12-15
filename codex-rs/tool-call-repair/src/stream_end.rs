//! A held candidate classified, and the reply's end: promoted calls, or held events sent again with
//! calls removed.

use std::collections::BTreeMap;

use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::DoneReason;

use crate::Normalization;
use crate::grammar::skip_line_indentation;
use crate::grammar::skip_whitespace;
use crate::normalize_terminal_message;
use crate::promote::promoted_tool_call_events;
use crate::protection::ProtectionScanState;
use crate::scan::MAX_PAYLOAD_BYTES;
use crate::scan::scan_plain_text_tool_call;
use crate::sequences::Candidate;
use crate::sequences::Part;
use crate::sequences::Projection;
use crate::sequences::RangeRemover;
use crate::sequences::ScrubOptions;
use crate::sequences::extract_candidate;
use crate::sequences::find_candidate_call_sequences;
use crate::sequences::is_prefix;
use crate::sequences::project_scrubbed_plain_text_tool_call_message;
use crate::sequences::sequence_spans;
use crate::stream::Pending;
use crate::stream::PlainTextToolCallStream;

/// What a held candidate is so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Classification {
    /// Complete calls and nothing after them yet.
    Complete,
    /// A call still arriving.
    Incomplete,
    /// Not a call: send it as it came.
    FalsePositive,
    /// Leading calls removed; the rest is visible text.
    Stripped(String),
}

fn forced_scrub() -> ScrubOptions {
    ScrubOptions {
        force_known_candidates: true,
        force_incomplete_candidates: false,
        preserve_empty_text_blocks: true,
    }
}

fn identity(message: &AssistantMessage) -> Projection {
    Projection {
        message: message.clone(),
        source_to_projected: (0..message.content.len())
            .map(|index| (index, index))
            .collect(),
    }
}

/// The event with its content index moved and the final message as its partial.
fn project_event(
    event: AssistantMessageEvent,
    map: &BTreeMap<usize, usize>,
    message: &AssistantMessage,
) -> Option<AssistantMessageEvent> {
    use AssistantMessageEvent as Event;
    let partial = message.clone();
    let index = |content_index: usize| map.get(&content_index).copied();
    Some(match event {
        Event::ThinkingStart { content_index, .. } => Event::ThinkingStart {
            content_index: index(content_index)?,
            partial,
        },
        Event::ThinkingDelta {
            content_index,
            delta,
            ..
        } => Event::ThinkingDelta {
            content_index: index(content_index)?,
            delta,
            partial: None,
        },
        Event::ThinkingEnd {
            content_index,
            content,
            ..
        } => Event::ThinkingEnd {
            content_index: index(content_index)?,
            content,
            partial,
        },
        Event::ToolCallStart { content_index, .. } => Event::ToolCallStart {
            content_index: index(content_index)?,
            partial,
        },
        Event::ToolCallDelta {
            content_index,
            delta,
            ..
        } => Event::ToolCallDelta {
            content_index: index(content_index)?,
            delta,
            partial: None,
        },
        Event::ToolCallEnd {
            content_index,
            tool_call,
            ..
        } => Event::ToolCallEnd {
            content_index: index(content_index)?,
            tool_call,
            partial,
        },
        Event::Start { .. } => Event::Start { partial },
        _ => return None,
    })
}

fn event_index(event: &AssistantMessageEvent) -> usize {
    use AssistantMessageEvent as Event;
    match event {
        Event::TextStart { content_index, .. }
        | Event::TextDelta { content_index, .. }
        | Event::TextEnd { content_index, .. }
        | Event::ThinkingStart { content_index, .. }
        | Event::ThinkingDelta { content_index, .. }
        | Event::ThinkingEnd { content_index, .. }
        | Event::ToolCallStart { content_index, .. }
        | Event::ToolCallDelta { content_index, .. }
        | Event::ToolCallEnd { content_index, .. } => *content_index,
        _ => usize::MAX,
    }
}

impl PlainTextToolCallStream {
    pub(crate) fn classify(&self, pending: &Pending, finalize: bool) -> Classification {
        let candidate = Candidate {
            text: pending.buffer.clone(),
            parts: vec![Part {
                content_index: pending.content_index,
                start: 0,
                end: pending.buffer.len(),
            }],
        };
        let text = &candidate.text;
        let terminal_scan = scan_plain_text_tool_call(
            text,
            skip_line_indentation(text, 0),
            Some(&self.names),
            MAX_PAYLOAD_BYTES,
            None,
        );
        let has_named = terminal_scan.has_named_candidate();
        let sequences =
            find_candidate_call_sequences(&candidate, &self.names, self.protected.as_deref());
        let over_cap: Vec<_> = sequences
            .iter()
            .filter(|sequence| sequence.over_cap)
            .copied()
            .collect();
        let leading = sequences.first().filter(|sequence| sequence.start == 0);
        if let Some(leading) = leading
            && leading.active_start.is_some()
            && !over_cap.is_empty()
        {
            // The rest of an over-cap call is held here.
            return Classification::Incomplete;
        }
        if !over_cap.is_empty() {
            let kept = RangeRemover::new(&sequence_spans(&over_cap)).remove(text, 0);
            return Classification::Stripped(kept);
        }
        match leading {
            Some(leading) if leading.active_start.is_none() => {
                if skip_whitespace(text, leading.end) < text.len() {
                    let kept = RangeRemover::new(&sequence_spans(&[*leading])).remove(text, 0);
                    return Classification::Stripped(kept);
                }
                return if text.len() > MAX_PAYLOAD_BYTES {
                    Classification::Stripped(String::new())
                } else {
                    Classification::Complete
                };
            }
            Some(_) => {
                return if !has_named && finalize {
                    Classification::FalsePositive
                } else {
                    Classification::Incomplete
                };
            }
            None => {}
        }
        let prefix = is_prefix(&terminal_scan);
        if prefix && !has_named && text.len() > MAX_PAYLOAD_BYTES {
            return Classification::FalsePositive;
        }
        if prefix && (!finalize || has_named) {
            return Classification::Incomplete;
        }
        Classification::FalsePositive
    }

    /// Sends held events again under `projection`: each text block as start, the text not yet
    /// sent, and end, unless it shows nothing; other blocks moved to their place.
    fn send_projected(
        &mut self,
        entries: Vec<AssistantMessageEvent>,
        projection: &Projection,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        let mut started_here = Vec::new();
        for event in entries {
            match event {
                AssistantMessageEvent::TextStart { content_index, .. } => {
                    started_here.push(content_index);
                }
                AssistantMessageEvent::TextDelta { .. } => {}
                AssistantMessageEvent::TextEnd { content_index, .. } => {
                    let Some(text) = projection.text_for(content_index).map(str::to_string) else {
                        continue;
                    };
                    let block = self.take_block(content_index);
                    let started = block.as_ref().is_some_and(|block| block.started)
                        || (block.is_none() && !started_here.contains(&content_index));
                    let emitted = block.map(|block| block.emitted).unwrap_or_default();
                    if !started && crate::is_blank(&text) {
                        continue;
                    }
                    let index = projection.source_to_projected[&content_index];
                    if !started {
                        out.push(AssistantMessageEvent::TextStart {
                            content_index: index,
                            partial: projection.message.clone(),
                        });
                    }
                    let rest = if started {
                        text.strip_prefix(emitted.as_str()).unwrap_or_default()
                    } else {
                        text.as_str()
                    };
                    if !rest.is_empty() {
                        out.push(AssistantMessageEvent::TextDelta {
                            content_index: index,
                            delta: rest.to_string(),
                            partial: None,
                        });
                    }
                    out.push(AssistantMessageEvent::TextEnd {
                        content_index: index,
                        content: text,
                        partial: projection.message.clone(),
                    });
                }
                event => out.extend(project_event(
                    event,
                    &projection.source_to_projected,
                    &projection.message,
                )),
            }
        }
    }

    /// The reply's end: `terminal` is its done or error event, `None` when the events stopped.
    pub(crate) fn end(
        &mut self,
        terminal: Option<AssistantMessageEvent>,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        let pending = self.pending.take();
        let known = pending
            .as_ref()
            .is_some_and(|pending| self.classify(pending, true) != Classification::FalsePositive);
        match terminal {
            Some(AssistantMessageEvent::Done { reason, message }) => {
                self.done(reason, message, pending, known, out);
            }
            Some(AssistantMessageEvent::Error { reason, error }) => {
                let projection = known
                    .then(|| self.scrub(&error, forced_scrub()))
                    .flatten()
                    .or_else(|| self.scrub(&error, ScrubOptions::default()));
                match pending {
                    Some(pending) if known => {
                        let projection = projection.clone().unwrap_or_else(|| identity(&error));
                        self.send_projected(pending.entries, &projection, out);
                    }
                    Some(pending) => {
                        for event in pending.entries {
                            self.release(event, out);
                        }
                    }
                    None => {}
                }
                out.push(AssistantMessageEvent::Error {
                    reason,
                    error: projection.map_or(error, |projection| projection.message),
                });
            }
            _ => {
                if let Some(pending) = pending {
                    if known {
                        // No final message to project onto: only the other blocks go on.
                        out.extend(pending.entries.into_iter().filter(|event| {
                            !matches!(
                                event,
                                AssistantMessageEvent::TextStart { .. }
                                    | AssistantMessageEvent::TextDelta { .. }
                                    | AssistantMessageEvent::TextEnd { .. }
                            )
                        }));
                    } else {
                        for event in pending.entries {
                            self.release(event, out);
                        }
                    }
                }
            }
        }
        self.reset();
    }

    fn scrub(&self, message: &AssistantMessage, options: ScrubOptions) -> Option<Projection> {
        project_scrubbed_plain_text_tool_call_message(
            message,
            &self.names,
            self.protected.as_deref(),
            options,
        )
    }

    fn done(
        &mut self,
        reason: DoneReason,
        message: AssistantMessage,
        pending: Option<Pending>,
        known: bool,
        out: &mut Vec<AssistantMessageEvent>,
    ) {
        // A reply that has shown text is not only calls; JT has recorded that text already.
        let allow_promotion =
            matches!(reason, DoneReason::Stop | DoneReason::ToolUse) && !self.shown_text;
        let normalized = normalize_terminal_message(
            &message,
            allow_promotion,
            &self.names,
            self.protected.as_deref(),
            true,
        )
        .or_else(|| {
            // An unfinished call at the end is removed.
            let candidate = extract_candidate(&message)?;
            find_candidate_call_sequences(&candidate, &self.names, self.protected.as_deref())
                .iter()
                .any(|sequence| sequence.active_start.is_some())
                .then(|| self.scrub(&message, forced_scrub()))
                .flatten()
                .map(Normalization::Scrubbed)
        });
        match normalized {
            Some(Normalization::Promoted(projection)) => {
                if !self.saw_start {
                    out.push(AssistantMessageEvent::Start {
                        partial: projection.message.clone(),
                    });
                }
                let mut events = promoted_tool_call_events(&projection.message);
                if let Some(pending) = pending {
                    events.extend(pending.entries.into_iter().filter_map(|event| {
                        project_event(event, &projection.source_to_projected, &projection.message)
                    }));
                }
                events.sort_by_key(event_index);
                out.extend(events);
                out.push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: projection.message,
                });
            }
            Some(Normalization::Scrubbed(projection)) => {
                if let Some(pending) = pending {
                    self.send_projected(pending.entries, &projection, out);
                }
                out.push(AssistantMessageEvent::Done {
                    reason,
                    message: projection.message,
                });
            }
            None => {
                let mut message = message;
                if let Some(pending) = pending {
                    if known {
                        let projection = self
                            .scrub(&message, forced_scrub())
                            .unwrap_or_else(|| identity(&message));
                        self.send_projected(pending.entries, &projection, out);
                        message = projection.message;
                    } else {
                        for event in pending.entries {
                            self.release(event, out);
                        }
                    }
                }
                out.push(AssistantMessageEvent::Done { reason, message });
            }
        }
    }

    fn reset(&mut self) {
        self.context.clear();
        self.context_overflow = false;
        self.fences = ProtectionScanState::default();
        self.block = None;
        self.shown_text = false;
        self.saw_start = false;
    }
}
