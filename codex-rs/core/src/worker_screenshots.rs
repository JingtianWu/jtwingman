//! A background agent's task sees only its latest screenshots: older images in its tool results are
//! left out of each request, so a long task's context stays bounded while its history keeps them.

use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;

/// How many of a task's latest screenshots each request carries.
pub(crate) const KEPT_SCREENSHOTS: usize = 3;

/// What stands in for a screenshot left out.
const LEFT_OUT: &str = "(an earlier screenshot, left out: a task sees its latest three)";

/// Leaves all but the last `KEPT_SCREENSHOTS` tool-result images out of `entries`.
pub(crate) fn keep_latest(entries: &mut [ConversationEntry]) {
    let mut seen = 0;
    for entry in entries.iter_mut().rev() {
        let EntryBody::ToolResult(result) = &mut entry.body else {
            continue;
        };
        let ToolOutput::Blocks(blocks) = &mut result.output else {
            continue;
        };
        for block in blocks.iter_mut().rev() {
            if matches!(block, ToolOutputBlock::Image { .. }) {
                seen += 1;
                if seen > KEPT_SCREENSHOTS {
                    *block = ToolOutputBlock::Text {
                        text: LEFT_OUT.to_string(),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "worker_screenshots_tests.rs"]
mod tests;
