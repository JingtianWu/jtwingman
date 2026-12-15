use super::TurnInput as PendingTurnInput;
use super::session::Session;
use super::turn_context::TurnContext;
use codex_features::Feature;
use codex_history::entry::EntryBody;
use codex_history::entry::NewEntry;
use codex_protocol::error::Result as CodexResult;

impl Session {
    /// Returns the entries if there is no active turn to inject into.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state updates must remain atomic"
    )]
    pub async fn inject_if_running(&self, entries: Vec<NewEntry>) -> Result<(), Vec<NewEntry>> {
        let mut active = self.active_turn.lock().await;
        match active.as_mut() {
            Some(active_turn) => {
                self.input_queue
                    .extend_pending_input_and_notify(
                        active_turn.turn_state.as_ref(),
                        entries.into_iter().map(PendingTurnInput::Entry).collect(),
                    )
                    .await;
                Ok(())
            }
            None => Err(entries),
        }
    }

    /// Preserves trusted client provenance while items wait for an active turn.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state updates must remain atomic"
    )]
    pub(crate) async fn inject_client_entries(
        &self,
        entries: Vec<NewEntry>,
        turn_context: &TurnContext,
    ) {
        let entries = entries
            .into_iter()
            .map(|entry| self.annotate_client_entry(entry))
            .collect::<Vec<_>>();
        let mut active = self.active_turn.lock().await;
        if let Some(active_turn) = active.as_mut() {
            self.input_queue
                .extend_pending_input_and_notify(
                    active_turn.turn_state.as_ref(),
                    entries.into_iter().map(PendingTurnInput::Entry).collect(),
                )
                .await;
            return;
        }
        drop(active);
        self.record_conversation_items(turn_context, turn_context.model_info(), entries)
            .await;
    }

    /// Marks a client's context entry as client-authored when JT retains those across new
    /// context windows.
    pub(crate) fn annotate_client_entry(&self, mut entry: NewEntry) -> NewEntry {
        if self.enabled(Feature::RetainClientDeveloperMessages)
            && matches!(entry.body, EntryBody::Context(_))
        {
            entry.harness.get_or_insert_default().client_authored = true;
        }
        entry
    }

    /// Injects items into active work, or records them without starting a turn.
    pub(crate) async fn inject_no_new_turn(
        &self,
        entries: Vec<NewEntry>,
        current_turn_context: Option<&TurnContext>,
    ) -> CodexResult<()> {
        let Err(entries) = self.inject_if_running(entries).await else {
            return Ok(());
        };
        let default_turn_context;
        let turn_context = match current_turn_context {
            Some(turn_context) => turn_context,
            None => {
                default_turn_context = self.new_default_turn().await?;
                default_turn_context.as_ref()
            }
        };
        self.record_conversation_items(turn_context, turn_context.model_info(), entries)
            .await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "inject_tests.rs"]
mod tests;
