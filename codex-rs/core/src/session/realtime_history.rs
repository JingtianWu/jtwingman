use super::session::Session;
use crate::realtime_history::RealtimeEventEffects;
use codex_history::RolloutItem;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::realtime::RealtimeItemContent;

impl Session {
    /// The stored lines of assistant items of the last realtime session that ended.
    pub(crate) async fn realtime_reply_segments(&self, item_ids: &[String]) -> Vec<String> {
        match &self.realtime_history {
            Some(history) => history.lock().await.reply_segments(item_ids),
            None => Vec::new(),
        }
    }

    pub(crate) async fn realtime_compaction_items(
        &self,
    ) -> crate::realtime_history::CompactionItems {
        match &self.realtime_history {
            Some(history) => history.lock().await.compaction_items(),
            None => Default::default(),
        }
    }

    /// Waits, at most `limit`, until the user's speech so far has its transcript, then records
    /// what voice transcribed. Returns false while speech is still missing from the context.
    pub(crate) async fn wait_for_user_speech_transcripts(
        &self,
        limit: std::time::Duration,
    ) -> bool {
        const POLL: std::time::Duration = std::time::Duration::from_millis(50);
        let deadline = tokio::time::Instant::now() + limit;
        while self
            .realtime_compaction_items()
            .await
            .pending
            .iter()
            .any(|(_, role)| *role == codex_protocol::realtime::RealtimeTranscriptRole::User)
        {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(POLL).await;
        }
        self.sync_realtime_context().await;
        true
    }

    // Call from Realtime orchestration after event delivery, outside the reducer lock.
    // Other event producers may already hold SessionState or ActiveTurn.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "State precedes RealtimeHistory in event producers; draining and recording must be atomic with checkpoints"
    )]
    pub(crate) async fn sync_realtime_context(&self) {
        let Some(history) = &self.realtime_history else {
            return;
        };
        // Match event producers' State -> RealtimeHistory lock order, and do not
        // leave a gap between draining a persisted transcript and recording it.
        let mut state = self.state.lock().await;
        let mut history = history.lock().await;
        let entries = history.take_pending_context();
        if !entries.is_empty() {
            state.history.record_entries(
                &entries,
                codex_utils_output_truncation::TruncationPolicy::Tokens(
                    crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET,
                ),
            );
        }
    }

    pub(crate) async fn register_realtime_turn(&self, turn_id: &str) {
        if let Some(history) = &self.realtime_history {
            history.lock().await.register_realtime_turn(turn_id);
        }
    }

    pub(super) async fn send_realtime_history_effects(
        &self,
        submission_id: &str,
        effects: RealtimeEventEffects,
    ) -> anyhow::Result<()> {
        let event = |payload| Event {
            id: submission_id.to_string(),
            msg: EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                realtime_session_id: None,
                payload,
            }),
        };
        for item in effects.started_items {
            self.deliver_event_raw(event(RealtimeEvent::HistoryItemStarted(item)))
                .await;
        }
        if let Some(stream) = effects.transcript_stream {
            if let Some(item) = stream.started_item {
                self.deliver_event_raw(event(RealtimeEvent::HistoryItemStarted(item)))
                    .await;
            }
            self.deliver_event_raw(event(RealtimeEvent::HistoryTranscriptDelta {
                item_id: stream.item_id,
                delta: stream.delta,
            }))
            .await;
        }
        if effects.items.is_empty() {
            return Ok(());
        }
        let items = effects
            .items
            .iter()
            .cloned()
            .map(RolloutItem::RealtimeItem)
            .collect::<Vec<_>>();
        if let Some(live_thread) = &self.services.live_thread {
            live_thread.append_items(&items).await?;
        } else {
            self.persist_rollout_items(&items).await;
        }
        for item in effects.items {
            if !matches!(&item.content, RealtimeItemContent::TranscriptSegment { .. }) {
                self.deliver_event_raw(event(RealtimeEvent::HistoryItemStarted(item.clone())))
                    .await;
            }
            self.deliver_event_raw(event(RealtimeEvent::HistoryItemCompleted(item)))
                .await;
        }
        Ok(())
    }
}
