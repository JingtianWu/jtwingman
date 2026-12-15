//! Keeps spoken lines in the provider's conversation order. The provider answers while it is
//! still transcribing the user, so text arrives out of order; every conversation item names the
//! item it follows, and a line takes its place as soon as its item exists.

use super::CompactionItems;
use super::Continuation;
use super::RealtimeTranscriptStream;
use codex_history::entry::EntryOrigin;
use codex_protocol::protocol::RealtimePreviousItem;
use codex_protocol::realtime::RealtimeItem;
use codex_protocol::realtime::RealtimeItemContent;
use codex_protocol::realtime::RealtimeTranscriptRole;
use std::collections::HashMap;
use uuid::Uuid;

// Exact identities are kept for the whole session: evicting one could admit a late duplicate.
const MAX_ITEM_IDENTITIES: usize = 1_024;
const MAX_ITEM_ID_CHARS: usize = 1_024;

struct Reservation {
    item_id: String,
    previous_item_id: Option<String>,
    /// `None` for an item that is not speech; it keeps the chain but gets no line.
    role: Option<RealtimeTranscriptRole>,
    order: Option<u64>,
    settled: bool,
    written: bool,
    session_id: String,
    origin: EntryOrigin,
    segment_id: String,
    stored_segments: Vec<String>,
    created_at_ms: i64,
    text: String,
    started: bool,
    /// Text before a split is already stored, so the provider's final text no longer applies.
    split: bool,
    /// The canonical answer spoken by this item, if any.
    answer_id: Option<String>,
}

/// What became of a transcript event that names its item.
#[allow(clippy::large_enum_variant)]
pub(super) enum Keyed {
    Handled(Option<RealtimeTranscriptStream>),
    /// The item is unknown or changed speaker; the caller falls back to arrival order.
    Unkeyed,
}

#[derive(Default)]
pub(super) struct ConversationOrder {
    reservations: Vec<Reservation>,
    index: HashMap<String, usize>,
    last_item_id: Option<String>,
    sequence: u64,
    started: Vec<RealtimeItem>,
}

impl ConversationOrder {
    pub(super) fn compaction_items(&self) -> CompactionItems {
        let completed = self
            .reservations
            .iter()
            .filter(|r| r.settled && r.written && !r.stored_segments.is_empty())
            .map(|r| {
                let covered = match &r.answer_id {
                    Some(id) => vec![id.clone()],
                    None => r.stored_segments.clone(),
                };
                (r.item_id.clone(), covered)
            })
            .collect();
        let pending = self
            .reservations
            .iter()
            .filter(|r| !r.settled)
            .filter_map(|r| r.role.map(|role| (r.item_id.clone(), role)))
            .collect();
        CompactionItems { completed, pending }
    }

    /// Lines that took their place since the last call, in order, to be shown before their text.
    pub(super) fn take_started(&mut self) -> Vec<RealtimeItem> {
        std::mem::take(&mut self.started)
    }

    /// Reserves the item's place.
    pub(super) fn created(
        &mut self,
        session_id: &str,
        origin: &EntryOrigin,
        item_id: &str,
        previous_item_id: &RealtimePreviousItem,
        role: Option<RealtimeTranscriptRole>,
        answer_id: Option<&str>,
    ) {
        if self.index.contains_key(item_id)
            || self.reservations.len() >= MAX_ITEM_IDENTITIES
            || item_id.len() > MAX_ITEM_ID_CHARS
        {
            return;
        }
        let previous_item_id = match previous_item_id {
            RealtimePreviousItem::Unknown => self.last_item_id.clone(),
            RealtimePreviousItem::First => None,
            RealtimePreviousItem::Item(previous) => Some(previous.clone()),
        };
        self.index
            .insert(item_id.to_string(), self.reservations.len());
        self.reservations.push(Reservation {
            item_id: item_id.to_string(),
            previous_item_id,
            role,
            order: None,
            settled: role.is_none(),
            written: false,
            session_id: session_id.to_string(),
            origin: origin.clone(),
            segment_id: Uuid::now_v7().to_string(),
            stored_segments: Vec::new(),
            created_at_ms: chrono::Utc::now().timestamp_millis(),
            text: String::new(),
            started: false,
            split: false,
            answer_id: answer_id.map(str::to_owned),
        });
        self.assign_orders(/*closing*/ false);
    }

    pub(super) fn add_delta(
        &mut self,
        role: RealtimeTranscriptRole,
        item_id: &str,
        delta: &str,
    ) -> Keyed {
        let Some(index) = self.speech_item(role, item_id) else {
            return Keyed::Unkeyed;
        };
        if self.reservations[index].settled {
            return Keyed::Handled(None);
        }
        self.place_now(index);
        let reservation = &mut self.reservations[index];
        let started_item = (!reservation.started).then(|| reservation.item());
        reservation.started = true;
        reservation.text.push_str(delta);
        Keyed::Handled(Some(RealtimeTranscriptStream {
            started_item,
            item_id: reservation.segment_id.clone(),
            delta: delta.to_string(),
        }))
    }

    pub(super) fn finish(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        role: RealtimeTranscriptRole,
        item_id: &str,
        text: &str,
    ) -> Keyed {
        let Some(index) = self.speech_item(role, item_id) else {
            return Keyed::Unkeyed;
        };
        if self.reservations[index].settled {
            return Keyed::Handled(None);
        }
        // Streamed text stands; the final text only fills a line that never streamed.
        let reservation = &self.reservations[index];
        let never_streamed = reservation.text.is_empty() && !reservation.split;
        let stream = if never_streamed && !text.is_empty() {
            match self.add_delta(role, item_id, text) {
                Keyed::Handled(stream) => stream,
                Keyed::Unkeyed => None,
            }
        } else {
            None
        };
        self.reservations[index].settled = true;
        self.write_through(items, /*force*/ None);
        Keyed::Handled(stream)
    }

    /// The item will get no more text: an assistant item is done, or transcription failed.
    pub(super) fn settle(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        item_id: &str,
        role: RealtimeTranscriptRole,
    ) {
        if let Some(&index) = self.index.get(item_id)
            && self.reservations[index].role == Some(role)
            && !self.reservations[index].settled
        {
            self.reservations[index].settled = true;
            self.write_through(items, /*force*/ None);
        }
    }

    pub(super) fn has_open_text(&self) -> bool {
        self.reservations
            .iter()
            .any(|reservation| !reservation.written && !reservation.text.is_empty())
    }

    /// Stores every known line now, in order, without waiting for lines that have no text yet.
    /// Finishing returns the stored lines of each assistant item.
    pub(super) fn flush(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        continuation: Continuation,
    ) -> HashMap<String, Vec<String>> {
        if matches!(continuation, Continuation::Finish) {
            self.assign_orders(/*closing*/ true);
        }
        self.write_through(items, Some(continuation));
        if matches!(continuation, Continuation::Continue) {
            return HashMap::new();
        }
        std::mem::take(self)
            .reservations
            .into_iter()
            .filter(|reservation| reservation.role == Some(RealtimeTranscriptRole::Assistant))
            .map(|reservation| (reservation.item_id, reservation.stored_segments))
            .collect()
    }

    fn speech_item(&self, role: RealtimeTranscriptRole, item_id: &str) -> Option<usize> {
        let index = *self.index.get(item_id)?;
        (self.reservations[index].role == Some(role)).then_some(index)
    }

    /// A line whose text arrives before its place is known takes the next place.
    fn place_now(&mut self, index: usize) {
        if self.reservations[index].order.is_none() {
            self.place(index, /*closing*/ false);
            self.assign_orders(/*closing*/ false);
        }
    }

    fn place(&mut self, index: usize, closing: bool) {
        let reservation = &mut self.reservations[index];
        if reservation.role.is_some() {
            self.sequence += 1;
        }
        reservation.order = Some(self.sequence);
        self.last_item_id = Some(reservation.item_id.clone());
        if reservation.role.is_some() && !reservation.started && !closing {
            reservation.started = true;
            self.started.push(reservation.item());
        }
    }

    fn assign_orders(&mut self, closing: bool) {
        loop {
            let pending = || {
                self.reservations
                    .iter()
                    .enumerate()
                    .filter(|(_, reservation)| reservation.order.is_none())
            };
            let next = pending()
                .find(|(_, reservation)| reservation.previous_item_id == self.last_item_id)
                .or_else(|| {
                    closing
                        .then(|| {
                            pending()
                                .find(|(_, reservation)| {
                                    reservation
                                        .previous_item_id
                                        .as_ref()
                                        .is_none_or(|previous| {
                                            self.index.get(previous).is_none_or(|&index| {
                                                self.reservations[index].order.is_some()
                                            })
                                        })
                                })
                                .or_else(|| pending().next())
                        })
                        .flatten()
                })
                .map(|(index, _)| index);
            let Some(index) = next else {
                break;
            };
            self.place(index, closing);
        }
    }

    /// Stores the lines that are settled, in order, stopping at the first that is not. With a
    /// continuation every line is stored as it stands: a split keeps its line open for more text.
    fn write_through(&mut self, items: &mut Vec<RealtimeItem>, force: Option<Continuation>) {
        let mut ordered = self
            .reservations
            .iter()
            .enumerate()
            .filter(|(_, reservation)| !reservation.written)
            .filter_map(|(index, reservation)| reservation.order.map(|order| (order, index)))
            .collect::<Vec<_>>();
        ordered.sort_unstable();
        for (_, index) in ordered {
            let reservation = &mut self.reservations[index];
            if reservation.role.is_none() {
                reservation.written = true;
            } else if reservation.settled || matches!(force, Some(Continuation::Finish)) {
                if !reservation.text.is_empty() {
                    items.push(reservation.item());
                    reservation
                        .stored_segments
                        .push(reservation.segment_id.clone());
                }
                reservation.settled = true;
                reservation.written = true;
            } else if force.is_some() {
                if !reservation.text.is_empty() {
                    items.push(reservation.item());
                    reservation
                        .stored_segments
                        .push(reservation.segment_id.clone());
                    reservation.segment_id = Uuid::now_v7().to_string();
                    reservation.created_at_ms = chrono::Utc::now().timestamp_millis();
                    reservation.text.clear();
                    reservation.started = false;
                    reservation.split = true;
                }
            } else {
                break;
            }
        }
    }
}

impl Reservation {
    fn item(&self) -> RealtimeItem {
        RealtimeItem {
            id: self.segment_id.clone(),
            realtime_session_id: self.session_id.clone(),
            created_at_ms: self.created_at_ms,
            content: RealtimeItemContent::TranscriptSegment {
                role: self.role.unwrap_or(RealtimeTranscriptRole::Assistant),
                text: self.text.clone(),
                origin: self.origin.clone(),
                reasoning_answer: self.answer_id.is_some(),
            },
        }
    }
}
