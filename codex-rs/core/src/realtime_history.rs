//! Records canonical Voice history for every Core host. Presentation rules share
//! transcript boundaries and deduplication state with the history reducer.
//! The reducer selects when its effects are persisted relative to their source event.

mod order;
mod presentation;

use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeItemKind;
use codex_protocol::protocol::RealtimePreviousItem;
use codex_protocol::protocol::RealtimeTranscriptDelta;
use codex_protocol::protocol::RealtimeTranscriptDone;
use codex_protocol::realtime::BemItemPresentation;
use codex_protocol::realtime::RealtimeItem;
use codex_protocol::realtime::RealtimeItemContent;
use codex_protocol::realtime::RealtimeSessionOutcome;
use codex_protocol::realtime::RealtimeTranscriptRole;
use std::collections::HashMap;
use std::collections::HashSet;
use tracing::warn;
use uuid::Uuid;

/// Provider identities ready for compaction and speech still awaiting its transcript.
#[derive(Default)]
pub(crate) struct CompactionItems {
    pub(crate) completed: Vec<(String, Vec<String>)>,
    pub(crate) pending: Vec<(String, RealtimeTranscriptRole)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveSegment {
    session_id: String,
    origin: EntryOrigin,
    id: String,
    created_at_ms: i64,
    role: RealtimeTranscriptRole,
    text: String,
    answer: bool,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Debug, Default)]
struct ActiveTranscriptSegments {
    user: Option<ActiveSegment>,
    assistant: Option<ActiveSegment>,
    first_active_role: Option<RealtimeTranscriptRole>,
}

impl ActiveTranscriptSegments {
    fn slot_mut(&mut self, role: RealtimeTranscriptRole) -> &mut Option<ActiveSegment> {
        match role {
            RealtimeTranscriptRole::User => &mut self.user,
            RealtimeTranscriptRole::Assistant => &mut self.assistant,
        }
    }

    fn take(&mut self, role: RealtimeTranscriptRole) -> Option<ActiveSegment> {
        let segment = self.slot_mut(role).take();
        if self.first_active_role == Some(role) {
            self.first_active_role = self
                .user
                .as_ref()
                .or(self.assistant.as_ref())
                .map(|segment| segment.role);
        }
        segment
    }
}

#[derive(Debug)]
pub(crate) struct RealtimeTranscriptStream {
    pub(crate) started_item: Option<RealtimeItem>,
    pub(crate) item_id: String,
    pub(crate) delta: String,
}

#[derive(Debug, Default)]
pub(crate) struct RealtimeEventEffects {
    pub(crate) order: RealtimeEventOrder,
    /// Lines that took their place in the conversation before any of their text arrived.
    pub(crate) started_items: Vec<RealtimeItem>,
    pub(crate) items: Vec<RealtimeItem>,
    pub(crate) transcript_stream: Option<RealtimeTranscriptStream>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RealtimeEventOrder {
    BeforeEvent,
    #[default]
    AfterEvent,
}

#[derive(Clone, Copy)]
enum Continuation {
    Continue,
    Finish,
}

/// Retains only live session state; durable history is served by the rollout index.
#[derive(Default)]
pub(crate) struct RealtimeHistoryState {
    active_session_id: Option<String>,
    /// The active voice session's provider, adapter and model.
    active_origin: Option<EntryOrigin>,
    active_segments: ActiveTranscriptSegments,
    conversation_order: order::ConversationOrder,
    active_turn_id: Option<String>,
    realtime_session_by_bem_turn: HashMap<String, String>,
    promoted_bem_presentation_keys: HashSet<String>,
    realtime_turn_ids: HashSet<String>,
    failed: bool,
    /// The canonical answer spoken by the response in progress.
    speaking_answer: Option<String>,
    pending_context: Vec<ConversationEntry>,
    /// The stored lines of each assistant item of the last session that ended.
    ended_replies: HashMap<String, Vec<String>>,
}

/// Projects a transcript segment into the entry the model would have seen, under the voice
/// session that produced it. Session boundary items have no conversational content and yield
/// `None`, as does voice speaking reasoning's answer, which the conversation records itself.
pub fn transcript_entry(item: &RealtimeItem) -> Option<ConversationEntry> {
    let RealtimeItemContent::TranscriptSegment {
        role,
        text,
        origin,
        reasoning_answer: false,
    } = &item.content
    else {
        return None;
    };
    Some(ConversationEntry {
        id: Some(item.id.clone()),
        origin: origin.clone(),
        metadata: None,
        harness: None,
        body: EntryBody::Message(MessageEntry {
            role: match role {
                RealtimeTranscriptRole::User => MessageRole::User,
                RealtimeTranscriptRole::Assistant => MessageRole::Assistant,
            },
            content: vec![EntryContent::Text { text: text.clone() }],
            phase: None,
            signature: None,
        }),
    })
}

/// The speaker of a conversation item, or `None` when the item is not speech. A user's
/// speech item holds only audio; an item with text or images came from JT.
/// Speech and the voice model's messages have transcripts; other items do not.
fn spoken_role(kind: RealtimeItemKind) -> Option<RealtimeTranscriptRole> {
    match kind {
        RealtimeItemKind::AssistantMessage => Some(RealtimeTranscriptRole::Assistant),
        RealtimeItemKind::UserSpeech => Some(RealtimeTranscriptRole::User),
        RealtimeItemKind::UserMessage | RealtimeItemKind::Other => None,
    }
}

impl RealtimeHistoryState {
    /// Realtime runs capabilities and typed input under its own turn, which never
    /// emits `TurnStarted`. A turn prepared before the session opens joins it then.
    pub(crate) fn register_realtime_turn(&mut self, turn_id: &str) {
        self.realtime_turn_ids.insert(turn_id.to_string());
        if let Some(session_id) = self.active_session_id.clone() {
            self.realtime_session_by_bem_turn
                .entry(turn_id.to_string())
                .or_insert(session_id);
        }
    }

    pub(crate) fn compaction_items(&self) -> CompactionItems {
        self.conversation_order.compaction_items()
    }

    /// The stored lines of assistant items of the last session that ended.
    pub(crate) fn reply_segments(&self, item_ids: &[String]) -> Vec<String> {
        item_ids
            .iter()
            .filter_map(|item_id| self.ended_replies.get(item_id))
            .flatten()
            .cloned()
            .collect()
    }

    /// What the active voice session's transcripts belong to.
    fn origin(&self) -> EntryOrigin {
        self.active_origin
            .clone()
            .unwrap_or_else(EntryOrigin::unrecorded_voice)
    }

    pub(crate) fn take_pending_context(&mut self) -> Vec<ConversationEntry> {
        std::mem::take(&mut self.pending_context)
    }

    fn should_seal_user_input(&self) -> bool {
        self.active_session_id.is_some()
            && ([&self.active_segments.user, &self.active_segments.assistant]
                .into_iter()
                .flatten()
                .any(|segment| !segment.text.is_empty())
                || self.conversation_order.has_open_text())
    }

    fn seal_user_input(&mut self) -> Vec<RealtimeItem> {
        if !self.should_seal_user_input() {
            return Vec::new();
        }
        let mut items = Vec::new();
        self.seal_segments(&mut items, Continuation::Continue);
        items
    }

    pub(crate) fn should_observe(&self, event: &EventMsg) -> bool {
        matches!(
            event,
            EventMsg::RealtimeConversationStarted(_)
                | EventMsg::TurnStarted(_)
                | EventMsg::TurnComplete(_)
                | EventMsg::TurnAborted(_)
        ) || (self.active_session_id.is_some()
            && matches!(
                event,
                EventMsg::RealtimeConversationRealtime(_)
                    | EventMsg::RealtimeConversationClosed(_)
                    | EventMsg::ItemStarted(_)
                    | EventMsg::ItemCompleted(_)
            ))
    }

    pub(crate) fn observe(&mut self, event: &EventMsg) -> RealtimeEventEffects {
        if !self.should_observe(event) {
            return RealtimeEventEffects::default();
        }
        match event {
            EventMsg::TurnStarted(event) => self.active_turn_id = Some(event.turn_id.clone()),
            EventMsg::TurnComplete(event)
                if self.active_turn_id.as_deref() == Some(event.turn_id.as_str()) =>
            {
                self.active_turn_id = None;
            }
            EventMsg::TurnAborted(event)
                if event.turn_id.is_none() || event.turn_id == self.active_turn_id =>
            {
                self.active_turn_id = None;
            }
            _ => {}
        }
        let mut order = RealtimeEventOrder::AfterEvent;
        let mut items = Vec::new();
        let mut transcript_stream = None;
        match event {
            EventMsg::RealtimeConversationStarted(event) => {
                let session_id = event
                    .realtime_session_id
                    .clone()
                    .unwrap_or_else(|| Uuid::now_v7().to_string());
                // A replacing start keeps the session but may change its model.
                self.active_origin = Some(
                    event
                        .origin
                        .clone()
                        .unwrap_or_else(EntryOrigin::unrecorded_voice),
                );
                if self.active_session_id.as_deref() != Some(session_id.as_str()) {
                    self.seal_segments(&mut items, Continuation::Finish);
                    self.active_session_id = Some(session_id.clone());
                    self.failed = false;
                    items.push(RealtimeItem {
                        id: Uuid::now_v7().to_string(),
                        realtime_session_id: session_id.clone(),
                        created_at_ms: now_ms(),
                        content: RealtimeItemContent::RealtimeSessionStarted,
                    });
                }
                for turn_id in &self.realtime_turn_ids {
                    self.realtime_session_by_bem_turn
                        .entry(turn_id.clone())
                        .or_insert_with(|| session_id.clone());
                }
                if let Some(turn_id) = &self.active_turn_id {
                    self.realtime_session_by_bem_turn
                        .insert(turn_id.to_string(), session_id);
                }
            }
            EventMsg::RealtimeConversationRealtime(event) => match &event.payload {
                RealtimeEvent::InputAudioCommitted {
                    item_id,
                    previous_item_id,
                } => self.reserve(
                    item_id,
                    previous_item_id,
                    Some(RealtimeTranscriptRole::User),
                ),
                RealtimeEvent::ConversationItemAdded {
                    item_id,
                    previous_item_id,
                    kind,
                } => self.reserve(item_id, previous_item_id, spoken_role(*kind)),
                RealtimeEvent::ConversationItemDone { item_id } => self.conversation_order.settle(
                    &mut items,
                    item_id,
                    RealtimeTranscriptRole::Assistant,
                ),
                RealtimeEvent::InputTranscriptFailed { item_id } => self.conversation_order.settle(
                    &mut items,
                    item_id,
                    RealtimeTranscriptRole::User,
                ),
                RealtimeEvent::InputTranscriptDelta(delta) => {
                    transcript_stream = self.add_delta(RealtimeTranscriptRole::User, delta);
                }
                RealtimeEvent::OutputTranscriptDelta(delta) => {
                    transcript_stream = self.add_delta(RealtimeTranscriptRole::Assistant, delta);
                }
                RealtimeEvent::InputTranscriptDone(done) => {
                    transcript_stream =
                        self.finish_segment(&mut items, RealtimeTranscriptRole::User, done);
                }
                RealtimeEvent::OutputTranscriptDone(done) => {
                    transcript_stream =
                        self.finish_segment(&mut items, RealtimeTranscriptRole::Assistant, done);
                }
                RealtimeEvent::FunctionCallRequested(_) => {
                    items.extend(self.seal_user_input());
                }
                RealtimeEvent::ResponseCreated(created) => {
                    self.speaking_answer = created
                        .request_id
                        .as_deref()
                        .and_then(crate::realtime_conversation::spoken_answer)
                        .map(str::to_owned);
                }
                RealtimeEvent::ResponseDone(_) | RealtimeEvent::ResponseCancelled(_) => {
                    self.speaking_answer = None;
                }
                RealtimeEvent::Error(_)
                | RealtimeEvent::PermanentError(_)
                | RealtimeEvent::PlaybackError(_) => self.failed = true,
                _ => {}
            },
            EventMsg::TurnStarted(event) => {
                if let Some(session_id) = self.active_session_id.clone() {
                    self.realtime_session_by_bem_turn
                        .entry(event.turn_id.clone())
                        .or_insert(session_id);
                }
            }
            EventMsg::ItemStarted(event) => {
                if matches!(&event.item, TurnItem::UserMessage(_)) {
                    order = RealtimeEventOrder::BeforeEvent;
                    items.extend(self.seal_user_input());
                }
                self.observe_item(
                    &mut items,
                    &event.turn_id,
                    &event.item,
                    /*completed*/ false,
                );
            }
            EventMsg::ItemCompleted(event) => {
                if matches!(&event.item, TurnItem::UserMessage(_)) {
                    order = RealtimeEventOrder::BeforeEvent;
                    items.extend(self.seal_user_input());
                }
                self.observe_item(
                    &mut items,
                    &event.turn_id,
                    &event.item,
                    /*completed*/ true,
                );
            }
            EventMsg::RealtimeConversationClosed(_) => {
                if let Some(session_id) = self.active_session_id.take() {
                    self.seal_segments(&mut items, Continuation::Finish);
                    items.push(RealtimeItem {
                        id: Uuid::now_v7().to_string(),
                        realtime_session_id: session_id,
                        created_at_ms: now_ms(),
                        content: RealtimeItemContent::RealtimeSessionClosed {
                            outcome: if self.failed {
                                RealtimeSessionOutcome::Failed
                            } else {
                                RealtimeSessionOutcome::Ended
                            },
                        },
                    });
                    self.failed = false;
                }
            }
            _ => {}
        }
        self.pending_context
            .extend(items.iter().filter_map(transcript_entry));
        RealtimeEventEffects {
            order,
            started_items: self.conversation_order.take_started(),
            items,
            transcript_stream,
        }
    }

    fn reserve(
        &mut self,
        item_id: &str,
        previous_item_id: &RealtimePreviousItem,
        role: Option<RealtimeTranscriptRole>,
    ) {
        if let Some(session_id) = &self.active_session_id {
            self.conversation_order.created(
                session_id,
                &self.origin(),
                item_id,
                previous_item_id,
                role,
                self.speaking_answer
                    .as_deref()
                    .filter(|_| role == Some(RealtimeTranscriptRole::Assistant)),
            );
        }
    }

    fn add_promotion(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        turn_id: &str,
        item_id: &str,
        presentation: BemItemPresentation,
    ) {
        let Some(realtime_session_id) = self.realtime_session_by_bem_turn.get(turn_id).cloned()
        else {
            return;
        };
        let presentation_key = match &presentation {
            BemItemPresentation::WholeItem => format!("{item_id}:whole-item"),
            BemItemPresentation::InlineMarkdown => format!("{item_id}:inline-markdown"),
            BemItemPresentation::InlineVisualization { index } => {
                format!("{item_id}:inline-visualization:{index}")
            }
        };
        if !self.promoted_bem_presentation_keys.insert(presentation_key) {
            return;
        }
        self.seal_segments(items, Continuation::Continue);
        items.push(RealtimeItem {
            id: Uuid::now_v7().to_string(),
            realtime_session_id,
            created_at_ms: now_ms(),
            content: RealtimeItemContent::BemItemPromoted {
                turn_id: turn_id.to_string(),
                item_id: item_id.to_string(),
                presentation,
            },
        });
    }

    fn add_delta(
        &mut self,
        role: RealtimeTranscriptRole,
        delta: &RealtimeTranscriptDelta,
    ) -> Option<RealtimeTranscriptStream> {
        let session_id = self.active_session_id.clone()?;
        if let Some(item_id) = &delta.item_id {
            match self
                .conversation_order
                .add_delta(role, item_id, &delta.delta)
            {
                order::Keyed::Handled(stream) => return stream,
                order::Keyed::Unkeyed => {
                    warn!("realtime transcript names an unknown item; using arrival order");
                }
            }
        }
        self.active_segments.first_active_role.get_or_insert(role);
        let origin = self.origin();
        let answer = self.speaking_answer.is_some() && role == RealtimeTranscriptRole::Assistant;
        let segment = self
            .active_segments
            .slot_mut(role)
            .get_or_insert_with(|| ActiveSegment {
                session_id,
                origin,
                id: Uuid::now_v7().to_string(),
                created_at_ms: now_ms(),
                role,
                text: String::new(),
                answer,
            });
        let started_item = segment.text.is_empty().then(|| RealtimeItem {
            id: segment.id.clone(),
            realtime_session_id: segment.session_id.clone(),
            created_at_ms: segment.created_at_ms,
            content: RealtimeItemContent::TranscriptSegment {
                role: segment.role,
                text: String::new(),
                origin: segment.origin.clone(),
                reasoning_answer: segment.answer,
            },
        });
        segment.text.push_str(&delta.delta);
        Some(RealtimeTranscriptStream {
            started_item,
            item_id: segment.id.clone(),
            delta: delta.delta.clone(),
        })
    }

    fn finish_segment(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        role: RealtimeTranscriptRole,
        done: &RealtimeTranscriptDone,
    ) -> Option<RealtimeTranscriptStream> {
        if let Some(item_id) = &done.item_id
            && let order::Keyed::Handled(stream) = self
                .conversation_order
                .finish(items, role, item_id, &done.text)
        {
            return stream;
        }
        let Some(segment) = self.active_segments.take(role) else {
            if done.text.is_empty() {
                return None;
            }
            let stream = self.add_delta(
                role,
                &RealtimeTranscriptDelta {
                    delta: done.text.clone(),
                    item_id: None,
                },
            );
            if let Some(segment) = self.active_segments.take(role) {
                self.seal_active_segment(items, segment, Continuation::Finish);
            }
            return stream;
        };
        // A split leaves an empty continuation; the upstream final may repeat
        // text that was already committed before the split.
        self.seal_active_segment(items, segment, Continuation::Finish);
        None
    }

    fn seal_segments(&mut self, items: &mut Vec<RealtimeItem>, continuation: Continuation) {
        let replies = self.conversation_order.flush(items, continuation);
        if matches!(continuation, Continuation::Finish) {
            self.ended_replies = replies;
        }
        let mut segments = std::mem::take(&mut self.active_segments);
        let roles = match segments.first_active_role {
            Some(RealtimeTranscriptRole::Assistant) => [
                RealtimeTranscriptRole::Assistant,
                RealtimeTranscriptRole::User,
            ],
            Some(RealtimeTranscriptRole::User) | None => [
                RealtimeTranscriptRole::User,
                RealtimeTranscriptRole::Assistant,
            ],
        };
        for role in roles {
            if let Some(segment) = segments.take(role) {
                self.seal_active_segment(items, segment, continuation);
            }
        }
    }

    fn seal_active_segment(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        segment: ActiveSegment,
        continuation: Continuation,
    ) {
        if !segment.text.is_empty() {
            items.push(RealtimeItem {
                id: segment.id,
                realtime_session_id: segment.session_id.clone(),
                created_at_ms: segment.created_at_ms,
                content: RealtimeItemContent::TranscriptSegment {
                    role: segment.role,
                    text: segment.text,
                    origin: segment.origin.clone(),
                    reasoning_answer: segment.answer,
                },
            });
        }
        if matches!(continuation, Continuation::Continue) {
            self.active_segments
                .first_active_role
                .get_or_insert(segment.role);
            *self.active_segments.slot_mut(segment.role) = Some(ActiveSegment {
                session_id: segment.session_id,
                origin: segment.origin,
                id: Uuid::now_v7().to_string(),
                created_at_ms: now_ms(),
                role: segment.role,
                text: String::new(),
                answer: segment.answer,
            });
        }
    }
}

#[cfg(test)]
#[path = "realtime_history_tests.rs"]
mod tests;
