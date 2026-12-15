//! An explanation JT draws, as the answer that ends a turn of slow thinking.

use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;

use super::session::Session;
use super::step_context::StepContext;
use crate::stream_events_utils::TurnItemContributorPolicy;
use crate::stream_events_utils::handle_non_tool_response_item;

/// Records the words of the explanation the turn's tool call left as JT's answer, shows them in
/// the conversation, and has voice speak them sentence by sentence, each with its drawings.
/// Returns the words; none when the turn left no explanation.
pub(super) async fn give_sketch_answer(
    sess: &Session,
    step_context: &StepContext,
) -> Option<String> {
    let turn = step_context.turn.as_ref();
    let sketch = turn.extension_data.remove::<codex_sketch::Sketch>()?;
    let text = sketch.text();
    let mut entry = NewEntry::new(EntryBody::Message(MessageEntry {
        role: MessageRole::Assistant,
        content: vec![EntryContent::Text { text: text.clone() }],
        phase: None,
        signature: None,
    }));
    entry.assign_missing_id();
    let answer_id = entry.id.clone()?;
    if let Some(item) =
        handle_non_tool_response_item(sess, TurnItemContributorPolicy::Skip, &entry).await
    {
        sess.emit_turn_item_started(turn, &item).await;
        sess.emit_turn_item_completed(turn, item).await;
    }
    sess.record_conversation_items(turn, &step_context.settings.model_info, vec![entry])
        .await;
    let beats = (*sketch).clone().into_spoken(&answer_id);
    if let Err(err) = sess.conversation.speak_sketch(beats, answer_id).await {
        tracing::warn!(%err, "could not speak an explanation");
    }
    Some(text)
}
