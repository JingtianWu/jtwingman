use codex_history::RetainedContext;
use codex_history::entry::ConversationEntry;

/// Read-only conversation-history snapshot supplied by the extension host.
///
/// Implementations should retain the host's existing snapshot storage rather than
/// copying entries into an extension-owned collection.
pub trait ConversationHistorySnapshot: Send + Sync {
    /// Returns the generation of the history captured by this snapshot.
    fn history_version(&self) -> u64;

    /// Host-owned revision captured with this snapshot. Advances on user messages and
    /// history resets, but stays unchanged for compaction and internal context.
    fn user_message_revision(&self) -> u64;

    /// Returns the snapshot's conversation entries in conversation order.
    fn items(&self) -> Box<dyn Iterator<Item = &ConversationEntry> + Send + '_>;

    /// Host-owned retained facts captured atomically with the parent model window.
    /// Legacy hosts can withhold these facts to preserve their existing reviewer policy.
    fn retained_context(&self) -> Option<&RetainedContext> {
        None
    }
}
