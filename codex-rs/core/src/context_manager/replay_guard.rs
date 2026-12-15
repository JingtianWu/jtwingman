//! Which provider state a prompt may carry.
//!
//! Provider state reaches only the provider, API, model, endpoint and session that made it. Any
//! other reader gets what JT can read in its place: reasoning for the same model without its
//! encrypted content, and for another model its text; a compaction's plain summary; calls, results
//! and agent messages without their encrypted parts. A provider-run tool's record is its API's
//! item, which any model of that provider and API reads. What has no readable form is left out.

use codex_history::entry::AgentContent;
use codex_history::entry::AgentMessageEntry;
use codex_history::entry::CompactionEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;

use super::history::entry_is_model_generated;

/// What a tool result left without blocks reads.
const NO_OUTPUT: &str = "(no output)";

/// Keeps only the provider state `reader` may read, replacing or leaving out the rest.
pub(super) fn replay_provider_state_for(
    entries: &mut Vec<ConversationEntry>,
    reader: &EntryOrigin,
) {
    let mut stripped_reasoning = Vec::new();
    let recorded = std::mem::take(entries);
    for entry in recorded {
        if entry.origin.replays_to(reader) {
            entries.push(entry);
            continue;
        }
        if let Some((entry, stripped)) = readable(entry, reader) {
            if stripped {
                stripped_reasoning.push(entries.len());
            }
            entries.push(entry);
        }
    }
    // Reasoning without its encrypted content needs more of its response after it; a bare one
    // at the end of a response is left out.
    for index in stripped_reasoning.into_iter().rev() {
        let followed = entries.get(index + 1).is_some_and(entry_is_model_generated);
        if !followed {
            entries.remove(index);
        }
    }
}

/// The form of `entry` that a reader outside its replay context may have, and whether it is
/// reasoning that lost its encrypted content.
fn readable(
    mut entry: ConversationEntry,
    reader: &EntryOrigin,
) -> Option<(ConversationEntry, bool)> {
    let same_model = entry.origin.same_model(reader);
    let same_api = entry.origin.provider == reader.provider && entry.origin.api == reader.api;
    match &mut entry.body {
        EntryBody::Message(message) => message.signature = None,
        EntryBody::Thinking(thinking) if thinking.redacted => return None,
        EntryBody::Thinking(thinking) if same_model => {
            let thinking = thinking.without_encrypted_content()?;
            entry.body = EntryBody::Thinking(thinking);
            return Some((entry, true));
        }
        EntryBody::Thinking(thinking) => {
            if thinking.text.is_empty() {
                return None;
            }
            entry.body = EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                content: vec![EntryContent::Text {
                    text: std::mem::take(&mut thinking.text),
                }],
                phase: None,
                signature: None,
            });
            entry.id = None;
        }
        EntryBody::ToolCall(call) => {
            call.encrypted_arguments = None;
            call.thought_signature = None;
        }
        EntryBody::ToolResult(result) => {
            if let ToolOutput::Blocks(blocks) = &mut result.output {
                blocks.retain(|block| !matches!(block, ToolOutputBlock::ProviderState(_)));
                if blocks.is_empty() {
                    result.output = ToolOutput::Text(NO_OUTPUT.to_string());
                }
            }
        }
        EntryBody::AgentMessage(AgentMessageEntry {
            content,
            carried_as_message,
            ..
        }) => {
            content.retain(|part| !matches!(part, AgentContent::ProviderState(_)));
            if let Some(carried) = carried_as_message {
                *carried = carried.without_encrypted_content();
            } else if content.is_empty() {
                return None;
            }
        }
        EntryBody::HostedTool(_) if !same_api => return None,
        EntryBody::Compaction(CompactionEntry { summary, .. }) => {
            let summary = summary.take()?;
            entry.body = EntryBody::Message(MessageEntry {
                role: MessageRole::User,
                content: vec![EntryContent::Text {
                    text: format!("{}\n{summary}", crate::compact::SUMMARY_PREFIX),
                }],
                phase: None,
                signature: None,
            });
        }
        EntryBody::HostedTool(_)
        | EntryBody::Context(_)
        | EntryBody::Configuration(_)
        | EntryBody::Provider(_) => {}
    }
    Some((entry, false))
}
