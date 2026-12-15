//! Helpers for truncating rollouts based on "user turn" boundaries.
//!
//! In core, "user turns" are stored entries that `entry_is_user_turn_boundary` counts.

use crate::context_manager::entry_is_user_turn_boundary;
use codex_history::InitialHistory;
use codex_history::RolloutItem;

pub(crate) fn initial_history_has_prior_user_turns(conversation_history: &InitialHistory) -> bool {
    conversation_history.scan_rollout_items(rollout_item_is_user_turn_boundary)
}

fn rollout_item_is_user_turn_boundary(item: &RolloutItem) -> bool {
    match item {
        RolloutItem::Entry(entry) => entry_is_user_turn_boundary(entry),
        RolloutItem::InterAgentCommunication(_) => true,
        _ => false,
    }
}
