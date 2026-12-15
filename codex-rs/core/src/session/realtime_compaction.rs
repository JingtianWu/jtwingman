use super::Session;
use super::thread_settings;
use crate::compact::realtime::Summary;
use codex_history::RolloutItem;
use codex_history::VoiceCheckpoint;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use std::collections::HashSet;

impl Session {
    /// Install only if the frozen source is still the current prefix. Keep the state lock
    /// through persistence so no later response/transcript can overtake this checkpoint.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "State and RealtimeHistory guards serialize transcript appends with the durable checkpoint; their established lock order is preserved"
    )]
    pub(crate) async fn install_realtime_summary(&self, summary: &Summary) -> CodexResult<bool> {
        let _settings = thread_settings::acquire_persistence_lock(self).await;
        let mut state = self.state.lock().await;
        // Event producers may hold State before entering RealtimeHistory. Keep that
        // order, drain everything already persisted, then hold both guards through
        // the checkpoint so later transcript appends cannot fall before it on disk.
        let mut realtime = match &self.realtime_history {
            Some(history) => Some(history.lock().await),
            None => None,
        };
        if let Some(history) = &mut realtime {
            let pending = history.take_pending_context();
            state.history.record_entries(
                &pending,
                codex_utils_output_truncation::TruncationPolicy::Tokens(
                    crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET,
                ),
            );
        }
        if !state.voice_view().starts_with(&summary.prefix) {
            return Ok(false);
        }
        // The summary covers through the last conversation entry of its prefix; voice's
        // previous summary, which may open the prefix, is not one.
        let recorded = state
            .history
            .entries()
            .iter()
            .filter_map(|entry| entry.id.as_deref())
            .collect::<HashSet<_>>();
        let Some(through) = summary
            .prefix
            .iter()
            .rev()
            .filter_map(|entry| entry.id.as_deref())
            .find(|id| recorded.contains(id))
        else {
            return Ok(false);
        };
        let checkpoint = VoiceCheckpoint {
            summary: summary.entry.clone(),
            through: through.to_string(),
            response_id: Some(summary.response_id.clone()),
        };
        if let Some(thread) = self.live_thread()
            && let Err(err) = thread
                .append_items(&[RolloutItem::VoiceCheckpoint(checkpoint.clone())])
                .await
        {
            return Err(CodexErr::Stream(format!("voice checkpoint failed: {err}")));
        }
        state.voice_checkpoint = Some(checkpoint);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "realtime_compaction_tests.rs"]
mod tests;
