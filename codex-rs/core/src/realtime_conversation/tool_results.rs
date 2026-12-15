//! Tool results across a voice session's connections. A call belongs to the epoch it was made
//! in: a stop or the end of the session starts a new one, and a result of an ended epoch
//! restarts no reply. A result that arrives with no connection running waits for the next one.

use std::collections::HashMap;
use std::collections::HashSet;

use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_tools::FunctionTool;
use codex_voice::ToolReply;

/// A tool's result entries and the tools and instructions that go with them, from a call made
/// in `epoch`, and whether the voice model replies to it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ToolResult {
    pub(super) items: Vec<ConversationEntry>,
    pub(super) tools: Vec<FunctionTool>,
    pub(super) instructions: String,
    pub(super) epoch: u64,
    pub(super) reply: ToolReply,
    /// Each result's outcome as a labelled note, by its call: what a connection without the
    /// call gets instead of the result.
    pub(super) notes: Vec<(String, ConversationEntry)>,
}

impl ToolResult {
    /// The calls this result answers.
    pub(super) fn call_ids(&self) -> impl Iterator<Item = &str> {
        self.items.iter().filter_map(|entry| match &entry.body {
            EntryBody::ToolResult(result) => result.call_id.as_deref(),
            _ => None,
        })
    }
}

#[derive(Default)]
pub(super) struct ToolResults {
    epoch: u64,
    /// Calls of the epoch still running: their continuation answers the owed input.
    running: HashSet<String>,
    /// The epoch of each call received and not yet dispatched: the one it arrived in, even
    /// when a stop comes before its dispatch.
    received: HashMap<String, u64>,
    /// Results that arrived with no connection to take them.
    held: Vec<ToolResult>,
}

impl ToolResults {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Calls made so far never restart a reply.
    pub(super) fn end_epoch(&mut self) {
        self.epoch += 1;
        self.running.clear();
        self.held.clear();
    }

    /// A call arrived on the connection: it belongs to the epoch going on now.
    pub(super) fn call_received(&mut self, call_id: &str) {
        self.running.insert(call_id.to_string());
        self.received.insert(call_id.to_string(), self.epoch);
    }

    /// The epoch a call is dispatched in: the one it arrived in.
    pub(super) fn dispatch_epoch(&mut self, call_id: &str) -> u64 {
        self.received.remove(call_id).unwrap_or(self.epoch)
    }

    /// A call's result: false when it belongs to an epoch that has ended, whose results are
    /// context and are never continued.
    pub(super) fn call_finished(&mut self, result: &ToolResult) -> bool {
        if result.epoch != self.epoch {
            return false;
        }
        for call_id in result.call_ids() {
            self.running.remove(call_id);
        }
        true
    }

    /// Keeps a result for the next connection.
    pub(super) fn hold(&mut self, result: ToolResult) {
        self.held.push(result);
    }

    /// The results held for a new connection, as one, so their continuation is asked once.
    pub(super) fn take_held(&mut self) -> Option<ToolResult> {
        let mut held = std::mem::take(&mut self.held).into_iter();
        let mut result = held.next()?;
        for next in held {
            result.items.extend(next.items);
            result.tools = next.tools;
            result.instructions = next.instructions;
            result.notes.extend(next.notes);
            if next.reply == ToolReply::Later {
                result.reply = ToolReply::Later;
            }
        }
        Some(result)
    }

    /// Whether a call of the epoch still runs, so its continuation will answer.
    pub(super) fn running(&self) -> bool {
        !self.running.is_empty()
    }

    /// The calls still running, whose results a new connection waits for before continuing.
    pub(super) fn running_calls(&self) -> HashSet<String> {
        self.running.clone()
    }
}

#[cfg(test)]
#[path = "tool_results_tests.rs"]
mod tests;
