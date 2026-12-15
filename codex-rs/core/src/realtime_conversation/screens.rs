//! Screen-aware turns: with screen context on, the reply to the user's own words carries every
//! display's screenshot as one temporary item just before those words, removed once the reply
//! ends. Nothing of it is recorded.

use codex_history::CodexHarnessMetadata;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::VoiceSession;
use tracing::warn;

use super::response_queue::RealtimeResponseCreateQueue;
use super::response_queue::turn_scoped_image_items;
use crate::context::ContextualUserFragment;
use crate::context::RealtimeDelegation;
use crate::tools::step_context::DisplayScreenshot;
use crate::tools::step_context::ScreenContext;

impl RealtimeResponseCreateQueue {
    /// On while the setting is on and the voice takes images and can remove them again.
    pub(super) fn screen_context(&self, voice: &dyn VoiceSession) -> ScreenContext {
        let capabilities = voice.capabilities();
        if self.screen_context
            && capabilities.image_input
            && capabilities.context_editing == ContextEditing::Edit
        {
            ScreenContext::On
        } else {
            ScreenContext::Off
        }
    }

    /// Before the reply to the user's own words, every display's screenshot goes in just before
    /// them; a reply to background news or to a tool's result gets none. Screens given for this
    /// input and not yet replied with stay; those of an earlier input that got no reply go.
    pub(super) async fn give_screens(&mut self, voice: &dyn VoiceSession) {
        let Some(generation) = self.pending_input_create else {
            return;
        };
        if self.recovery.lock().reports(generation)
            || self
                .screens
                .as_ref()
                .is_some_and(|(given, _)| *given == generation)
        {
            return;
        }
        // The user's newest turn: slow thinking never takes over an older turn's screens.
        self.recovery.lock().screens = None;
        let (Some(source), Some(origin)) = (&self.tool_context, &self.origin) else {
            return;
        };
        let Some(user_item) = self
            .user_item
            .clone()
            .filter(|item| voice.context_items().contains(item))
        else {
            return;
        };
        let screenshots = source.0.displays().await;
        let stale = self
            .screens
            .take()
            .map(|(_, items)| items)
            .unwrap_or_default();
        if screenshots.is_empty() && stale.is_empty() {
            return;
        }
        let entry = (!screenshots.is_empty()).then(|| screens_entry(&screenshots, origin));
        let items = entry
            .as_ref()
            .map(|entry| turn_scoped_image_items(voice, entry))
            .unwrap_or_default();
        let kept = entry.clone();
        match voice
            .edit_context(ContextEdit {
                insert_before: entry.map(|entry| (user_item, vec![entry])),
                remove: stale,
                ..ContextEdit::default()
            })
            .await
        {
            Ok(update) => {
                if !update.rejected.is_empty() {
                    warn!(rejected = ?update.rejected, "voice refused screens or kept old ones");
                }
                let placed = items
                    .into_iter()
                    .filter(|item| !update.rejected.contains(item))
                    .collect::<Vec<_>>();
                if !placed.is_empty() {
                    self.screens = Some((generation, placed));
                    // What fast thinking saw, for slow thinking if it takes the turn over.
                    self.recovery.lock().screens = kept;
                }
            }
            Err(err) => warn!("failed to give voice the screens: {err}"),
        }
    }
}

/// Places `screens` in slow thinking's `input` just before the user's words: voice's latest
/// hand-over, which reasoning reads as one delegation fragment (`voice_transcript.rs`), else
/// the latest user message, else the end.
pub(super) fn place_before_the_users_words(
    input: &mut Vec<ConversationEntry>,
    screens: ConversationEntry,
) {
    let delegation = RealtimeDelegation::new(None, None).content_kind();
    let at = input
        .iter()
        .rposition(|entry| {
            entry
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.content_item_kinds.as_ref())
                .is_some_and(|kinds| kinds.contains(&delegation))
        })
        .or_else(|| {
            input.iter().rposition(|entry| {
                matches!(&entry.body, EntryBody::Message(message) if message.role == MessageRole::User)
            })
        })
        .unwrap_or(input.len());
    input.insert(at, screens);
}

/// One user-role item holding each display's label and screenshot. Its images last only for
/// the reply it goes with.
fn screens_entry(screenshots: &[DisplayScreenshot], origin: &EntryOrigin) -> ConversationEntry {
    let content = screenshots
        .iter()
        .flat_map(|screenshot| {
            [
                EntryContent::Text {
                    text: format!(
                        "Current display screenshot monitor={} label={}",
                        screenshot.monitor, screenshot.label
                    ),
                },
                EntryContent::Image {
                    url: screenshot.image_url.clone(),
                    detail: None,
                },
            ]
        })
        .collect();
    let mut entry = NewEntry {
        harness: Some(CodexHarnessMetadata {
            turn_scoped_images: true,
            ..CodexHarnessMetadata::default()
        }),
        ..NewEntry::new(EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            phase: None,
            signature: None,
        }))
    };
    entry.assign_missing_id();
    entry.recorded(origin.clone())
}

#[cfg(test)]
#[path = "screens_tests.rs"]
mod tests;
