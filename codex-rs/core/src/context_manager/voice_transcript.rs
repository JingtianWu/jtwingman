//! What reasoning reads of voice's part of the shared conversation: what was said aloud, one `role:
//! text` line per message in a `<realtime_delegation>` fragment, never as reasoning's own turns.
//! Each run of voice's entries becomes one user message. Voice's tool calls, their results and the
//! instructions voice was given are its own internals. What the user attached stays with the
//! message as its own parts, whole: images, and each document's text in its untrusted-content
//! boundary, never cut into a transcript line (only the voice model reads a shortened version).
//! Voice's own view, and what is stored, are unchanged.

use codex_attachments::ATTACHMENT_CONTENT_KIND;
use codex_context_fragments::AnnotatedContent;
use codex_context_fragments::set_annotated_content;
use codex_context_fragments::to_annotated_content;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_protocol::models::ContentItemKind;

use codex_voice::THINK_DEEPER_TOOL_NAME;

use crate::context::ContextualUserFragment;
use crate::context::RealtimeDelegation;
use crate::realtime_conversation::voice_calls::hand_over_note;

/// How a transcript line names who spoke.
const USER_LABEL: &str = "user";
const JT_LABEL: &str = "JT";

/// What a run of voice's entries has collected so far.
#[derive(Default)]
struct Run {
    lines: Vec<String>,
    /// The latest user turn, kept through JT's reply until handed over or a new turn starts.
    asked: Vec<String>,
    last_speaker: Option<MessageRole>,
    /// What voice's hand-overs in this run passed on, in order.
    handed: Vec<String>,
    /// What JT says of those hand-overs, each once.
    notes: Vec<String>,
    /// What the user attached, in order, with each part's classification.
    attachments: Vec<AnnotatedContent>,
}

impl Run {
    /// Adds a message whose content parts are classified as `kinds`, position by position.
    fn add(&mut self, message: &MessageEntry, kinds: &[ContentItemKind]) {
        let kind_of = |index: usize| {
            kinds
                .get(index)
                .cloned()
                .unwrap_or_else(|| ContentItemKind("unknown".to_string()))
        };
        let attached = |index: usize, content: &EntryContent| {
            message.role == MessageRole::User
                && match content {
                    EntryContent::Image { .. } => true,
                    EntryContent::Text { .. } => kind_of(index).0 == ATTACHMENT_CONTENT_KIND,
                    EntryContent::Audio { .. } => false,
                }
        };
        let text = message
            .content
            .iter()
            .enumerate()
            .filter(|(index, content)| !attached(*index, content))
            .filter_map(|(_, content)| match content {
                EntryContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        let has_text = !text.trim().is_empty();
        // A document still starts a user turn even though it is not transcript text.
        if message.content.iter().any(
            |content| matches!(content, EntryContent::Text { text } if !text.trim().is_empty()),
        ) {
            let label = match message.role {
                MessageRole::User => {
                    if self.last_speaker == Some(MessageRole::Assistant) {
                        self.asked.clear();
                    }
                    if has_text {
                        self.asked.push(text.clone());
                    }
                    USER_LABEL
                }
                MessageRole::Assistant => JT_LABEL,
            };
            self.last_speaker = Some(message.role);
            if has_text {
                self.lines.push(format!("{label}: {text}"));
            }
        }
        self.attachments.extend(
            message
                .content
                .iter()
                .enumerate()
                .filter(|(index, content)| attached(*index, content))
                .map(|(index, content)| AnnotatedContent::new(content.clone(), kind_of(index))),
        );
    }

    /// Voice handed the request over: the latest user turn goes on.
    fn hand_over(&mut self) {
        self.handed.append(&mut self.asked);
    }

    /// The run as one user message: the hand-over fragment, then what the user attached, each
    /// part as it was recorded, with its classification. JT's hand-over carries no request text
    /// of its own, so its input is what the user said just before voice handed over
    /// (`input_transcript`); talk without a hand-over is transcript only.
    fn finish(self, reader: &EntryOrigin) -> Option<ConversationEntry> {
        if self.lines.is_empty() && self.attachments.is_empty() {
            return None;
        }
        let transcript = self.lines.join("\n");
        let input = (!self.handed.is_empty()).then(|| self.handed.join("\n"));
        let delegation =
            RealtimeDelegation::new(input.as_deref(), Some(&transcript)).with_notes(&self.notes);
        let mut entry = ContextualUserFragment::into(delegation).recorded(reader.clone());
        if !self.attachments.is_empty()
            && let Some(mut parts) = to_annotated_content(&mut entry)
        {
            parts.extend(self.attachments);
            let _ = set_annotated_content(&mut entry, parts);
        }
        Some(entry)
    }
}

/// Replaces voice's entries with what reasoning reads of them; other readers get the entries
/// as they are.
pub(super) fn project_voice_for(entries: &mut Vec<ConversationEntry>, reader: &EntryOrigin) {
    if reader.runtime != EntryRuntime::Reasoning
        || !entries
            .iter()
            .any(|entry| entry.origin.runtime == EntryRuntime::Voice)
    {
        return;
    }
    let mut recorded = std::mem::take(entries).into_iter().peekable();
    let mut run: Option<Run> = None;
    while let Some(entry) = recorded.next() {
        if entry.origin.runtime != EntryRuntime::Voice {
            entries.extend(run.take().and_then(|run| run.finish(reader)));
            entries.push(entry);
            continue;
        }
        match &entry.body {
            EntryBody::Message(message) => run.get_or_insert_with(Run::default).add(
                message,
                entry
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.content_item_kinds.as_deref())
                    .unwrap_or_default(),
            ),
            EntryBody::ToolCall(call)
                if call.namespace.is_none() && call.name == THINK_DEEPER_TOOL_NAME =>
            {
                // Delegation records its call and acknowledgement together, even when
                // transcription is still pending and the hand-over was refused.
                if recorded.peek().is_some_and(|next| {
                    matches!(&next.body, EntryBody::ToolResult(result)
                        if result.call_id == call.call_id && result.success == Some(true))
                }) {
                    let run = run.get_or_insert_with(Run::default);
                    run.hand_over();
                    if let Some(note) = hand_over_note(&call.arguments)
                        && !run.notes.contains(&note)
                    {
                        run.notes.push(note);
                    }
                }
            }
            EntryBody::ToolCall(_)
            | EntryBody::ToolResult(_)
            | EntryBody::HostedTool(_)
            | EntryBody::Context(_) => {}
            _ => {
                entries.extend(run.take().and_then(|run| run.finish(reader)));
                entries.push(entry);
            }
        }
    }
    entries.extend(run.take().and_then(|run| run.finish(reader)));
}

#[cfg(test)]
#[path = "voice_transcript_tests.rs"]
mod tests;
