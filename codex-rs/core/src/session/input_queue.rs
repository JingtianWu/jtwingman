use crate::state::ActiveTurn;
use crate::state::TurnState;
use codex_history::entry::EntryBody;
use codex_history::entry::NewEntry;
use codex_history::entry::ToolResultEntry;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::user_input::UserInput;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::watch;

use super::session::Session;
use super::turn_context::TurnContext;
use codex_protocol::items::FunctionCallOutputItem;
use codex_protocol::items::TurnItem;
use codex_thread_store::PersistContext;

/// Record accepted input in the shared conversation before model execution.
pub(crate) async fn record_inputs(
    sess: &Arc<Session>,
    turn_context: &Arc<TurnContext>,
    model_info: &ModelInfo,
    input: &[TurnInput],
    persist_context: PersistContext,
) {
    for item in input {
        record_pending_input(
            sess,
            turn_context,
            model_info,
            item.clone(),
            persist_context,
        )
        .await;
    }
}

async fn record_pending_input(
    sess: &Arc<Session>,
    turn_context: &Arc<TurnContext>,
    model_info: &ModelInfo,
    pending_input: TurnInput,
    persist_context: PersistContext,
) {
    match pending_input {
        TurnInput::UserInput {
            content,
            client_id,
            acceptance_order,
        } => {
            sess.record_user_prompt_and_emit_turn_item(
                turn_context.as_ref(),
                model_info,
                content.as_slice(),
                client_id,
                acceptance_order,
                persist_context,
            )
            .await;
        }
        TurnInput::Entry(entry) => {
            sess.record_conversation_items(turn_context, model_info, vec![entry])
                .await;
        }
        TurnInput::FunctionCallOutput(entry) => {
            sess.record_conversation_items(turn_context, model_info, vec![entry.clone()])
                .await;
            if let NewEntry {
                id: Some(id),
                body:
                    EntryBody::ToolResult(ToolResultEntry {
                        name: Some(name),
                        namespace,
                        output,
                        ..
                    }),
                ..
            } = entry
            {
                let item = TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                    id,
                    name,
                    namespace,
                    output,
                });
                sess.emit_turn_item_started(turn_context, &item).await;
                sess.emit_turn_item_completed(turn_context, item).await;
            }
            sess.ensure_rollout_materialized(persist_context).await;
        }
    }
}

/// Input consumed by a regular turn.
#[derive(Clone, Debug, PartialEq)]
pub enum TurnInput {
    UserInput {
        content: Vec<UserInput>,
        client_id: Option<String>,
        acceptance_order: Option<u64>,
    },
    /// A tool result that answers no call; it is shown as its own turn item.
    FunctionCallOutput(NewEntry),
    Entry(NewEntry),
}

/// Turn-local pending input storage owned by the input queue flow.
#[derive(Default)]
pub(crate) struct TurnInputQueue {
    items: Vec<TurnInput>,
}

/// Pending input storage and activity notifications shared with Realtime.
pub(crate) struct InputQueue {
    activity_tx: watch::Sender<()>,
}

impl InputQueue {
    pub(crate) fn new() -> Self {
        let (activity_tx, _) = watch::channel(());
        Self { activity_tx }
    }

    pub(crate) async fn subscribe_activity(
        &self,
        turn_state: Option<&Mutex<TurnState>>,
    ) -> (watch::Receiver<()>, bool) {
        let activity_rx = self.activity_tx.subscribe();
        let has_pending_steer = if let Some(turn_state) = turn_state {
            turn_state.lock().await.pending_input.has_pending_input()
        } else {
            false
        };
        (activity_rx, has_pending_steer)
    }

    pub(crate) fn notify_realtime_activity(&self) {
        self.activity_tx.send_replace(());
    }

    pub(crate) async fn turn_state_for_sub_id(
        &self,
        active_turn: &Mutex<Option<ActiveTurn>>,
        sub_id: &str,
    ) -> Option<Arc<Mutex<TurnState>>> {
        let active = active_turn.lock().await;
        active.as_ref().and_then(|active_turn| {
            active_turn
                .context_for(sub_id)
                .is_some()
                .then(|| Arc::clone(&active_turn.turn_state))
        })
    }

    /// Clear any pending waiters and input buffered for the current turn.
    pub(crate) async fn clear_pending(&self, active_turn: &ActiveTurn) {
        let mut turn_state = active_turn.turn_state.lock().await;
        turn_state.clear_pending_waiters();
        turn_state.pending_input.items.clear();
    }

    pub(super) async fn extend_pending_input_and_notify(
        &self,
        turn_state: &Mutex<TurnState>,
        input: Vec<TurnInput>,
    ) {
        {
            let mut turn_state = turn_state.lock().await;
            turn_state.pending_input.items.extend(input);
        }
        self.notify_realtime_activity();
    }

    pub(crate) async fn extend_pending_input_for_turn_state(
        &self,
        turn_state: &Mutex<TurnState>,
        input: Vec<TurnInput>,
    ) {
        turn_state.lock().await.pending_input.items.extend(input);
    }

    pub(crate) async fn take_pending_realtime_context(
        &self,
        turn_state: &Mutex<TurnState>,
    ) -> Vec<TurnInput> {
        let mut state = turn_state.lock().await;
        let (context, remaining) = std::mem::take(&mut state.pending_input.items)
            .into_iter()
            .partition(|input| {
                matches!(
                    input,
                    TurnInput::Entry(_) | TurnInput::FunctionCallOutput(_)
                )
            });
        state.pending_input.items = remaining;
        context
    }

    pub(crate) async fn take_pending_input_for_turn_state(
        &self,
        turn_state: &Mutex<TurnState>,
    ) -> Vec<TurnInput> {
        turn_state.lock().await.pending_input.items.split_off(0)
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state updates must remain atomic"
    )]
    pub(crate) async fn get_pending_input(
        &self,
        active_turn: &Mutex<Option<ActiveTurn>>,
    ) -> Vec<TurnInput> {
        let active = active_turn.lock().await;
        match active.as_ref() {
            Some(active_turn) => active_turn
                .turn_state
                .lock()
                .await
                .pending_input
                .items
                .split_off(0),
            None => Vec::new(),
        }
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state reads must remain atomic"
    )]
    pub(crate) async fn has_pending_input(&self, active_turn: &Mutex<Option<ActiveTurn>>) -> bool {
        let active = active_turn.lock().await;
        match active.as_ref() {
            Some(active_turn) => !active_turn
                .turn_state
                .lock()
                .await
                .pending_input
                .items
                .is_empty(),
            None => false,
        }
    }
}

impl TurnInputQueue {
    fn has_pending_input(&self) -> bool {
        self.items.iter().any(|input| {
            matches!(
                input,
                TurnInput::UserInput { .. } | TurnInput::FunctionCallOutput(_)
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_history::entry::ToolKind;
    use codex_history::entry::ToolOutput;
    use codex_protocol::user_input::UserInput;

    #[tokio::test]
    async fn input_queue_notifies_steer_subscribers() {
        let input_queue = InputQueue::new();
        let turn_state = Mutex::new(TurnState::default());
        let (mut activity_rx, pending_activity) =
            input_queue.subscribe_activity(Some(&turn_state)).await;
        assert!(!pending_activity);

        input_queue
            .extend_pending_input_and_notify(
                &turn_state,
                vec![TurnInput::UserInput {
                    acceptance_order: None,
                    content: vec![UserInput::Text {
                        text: "steer".to_string(),
                        text_elements: Vec::new(),
                    }],
                    client_id: None,
                }],
            )
            .await;

        activity_rx.changed().await.expect("steer update");
    }

    #[tokio::test]
    async fn input_queue_reports_already_pending_steer() {
        let input_queue = InputQueue::new();
        let turn_state = Mutex::new(TurnState::default());
        let passive_output =
            TurnInput::Entry(NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: None,
                name: Some("notify".to_string()),
                namespace: None,
                output: ToolOutput::Text("passive".to_string()),
                success: None,
            })));
        input_queue
            .extend_pending_input_for_turn_state(&turn_state, vec![passive_output])
            .await;
        assert!(!input_queue.subscribe_activity(Some(&turn_state)).await.1);
        input_queue
            .extend_pending_input_and_notify(
                &turn_state,
                vec![TurnInput::UserInput {
                    acceptance_order: None,
                    content: vec![UserInput::Text {
                        text: "already pending".to_string(),
                        text_elements: Vec::new(),
                    }],
                    client_id: None,
                }],
            )
            .await;

        let (_activity_rx, pending_activity) =
            input_queue.subscribe_activity(Some(&turn_state)).await;

        assert!(pending_activity);
    }
}
