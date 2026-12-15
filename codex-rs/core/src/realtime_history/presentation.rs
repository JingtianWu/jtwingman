//! Selects backing-agent items for the canonical Voice timeline using shared rules.

use super::RealtimeHistoryState;
use codex_protocol::items::DynamicToolCallStatus;
use codex_protocol::items::ImageViewItem;
use codex_protocol::items::McpToolCallItem;
use codex_protocol::items::ToolCallItem;
use codex_protocol::items::TurnItem;
use codex_protocol::items::WebSearchItem;
use codex_protocol::realtime::BemItemPresentation;
use codex_protocol::realtime::RealtimeItem;

impl RealtimeHistoryState {
    pub(super) fn observe_item(
        &mut self,
        items: &mut Vec<RealtimeItem>,
        turn_id: &str,
        item: &TurnItem,
        completed: bool,
    ) {
        match item {
            TurnItem::DynamicToolCall(call)
                if self.active_session_id.is_some()
                    && completed
                    && call.status == DynamicToolCallStatus::Completed
                    && call.success == Some(true) =>
            {
                self.add_promotion(items, turn_id, &call.id, BemItemPresentation::WholeItem);
            }
            // The tools JT calls show where they are called, from their start, so the chat can
            // show a call running or waiting for approval.
            TurnItem::ToolCall(ToolCallItem { id, .. })
            | TurnItem::McpToolCall(McpToolCallItem { id, .. })
            | TurnItem::WebSearch(WebSearchItem { id, .. })
            | TurnItem::ImageView(ImageViewItem { id, .. })
                if self.active_session_id.is_some() =>
            {
                self.add_promotion(items, turn_id, id, BemItemPresentation::WholeItem);
            }
            TurnItem::Extension(extension) if self.active_session_id.is_some() => {
                self.add_promotion(
                    items,
                    turn_id,
                    extension.id(),
                    BemItemPresentation::WholeItem,
                );
            }
            // Typed Realtime input has no transcript segment; its item is the visible record.
            TurnItem::UserMessage(message)
                if self.active_session_id.is_some()
                    && completed
                    && self.realtime_turn_ids.contains(turn_id) =>
            {
                self.add_promotion(items, turn_id, &message.id, BemItemPresentation::WholeItem);
            }
            _ => {}
        }
    }
}
