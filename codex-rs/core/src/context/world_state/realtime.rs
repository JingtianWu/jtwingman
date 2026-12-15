//! Tells reasoning when the user starts or stops talking with JT by voice.

use super::PreviousSectionState;
use super::WorldStateSection;
use crate::context::ContextualUserFragment;
use codex_context_fragments::FragmentRole;
use codex_protocol::models::ContentItemKind;
use codex_protocol::protocol::REALTIME_CONVERSATION_CLOSE_TAG;
use codex_protocol::protocol::REALTIME_CONVERSATION_OPEN_TAG;
use serde::Deserialize;
use serde::Serialize;

/// Whether a voice conversation was running when this model request was prepared.
#[derive(Clone, Debug)]
pub(crate) struct RealtimeState {
    snapshot: RealtimeSnapshot,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct RealtimeSnapshot {
    active: bool,
}

impl RealtimeState {
    pub(crate) fn new(active: bool) -> Self {
        Self {
            snapshot: RealtimeSnapshot { active },
        }
    }
}

/// The start or end instructions, recorded where the conversation changed.
struct RealtimeConversationInstructions {
    started: bool,
}

impl ContextualUserFragment for RealtimeConversationInstructions {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind(
            if self.started {
                "realtime_conversation.start_instructions"
            } else {
                "realtime_conversation.end_instructions"
            }
            .to_string(),
        )
    }

    fn role(&self) -> FragmentRole {
        FragmentRole::Context
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        (
            REALTIME_CONVERSATION_OPEN_TAG,
            REALTIME_CONVERSATION_CLOSE_TAG,
        )
    }

    fn body(&self) -> String {
        let instructions = if self.started {
            codex_prompts::REALTIME_START
        } else {
            codex_prompts::REALTIME_END
        };
        format!("\n{}\n", instructions.trim())
    }
}

impl RealtimeConversationInstructions {
    fn is_start(text: &str) -> bool {
        Self::matches_text(text)
            && text.contains(
                codex_prompts::REALTIME_START
                    .lines()
                    .next()
                    .unwrap_or_default(),
            )
    }
}

impl WorldStateSection for RealtimeState {
    const ID: &'static str = "realtime";
    type Snapshot = RealtimeSnapshot;

    fn snapshot(&self) -> Self::Snapshot {
        self.snapshot.clone()
    }

    fn matches_legacy_fragment(role: FragmentRole, text: &str) -> bool {
        role == FragmentRole::Context && RealtimeConversationInstructions::is_start(text)
    }

    // A compaction that drops the start instructions renders them again while voice runs.
    fn has_retained_fragment_matcher() -> bool {
        true
    }

    fn matches_retained_fragment(role: FragmentRole, text: &str) -> bool {
        Self::matches_legacy_fragment(role, text)
    }

    fn render_diff(
        &self,
        previous: PreviousSectionState<'_, Self::Snapshot>,
    ) -> Option<Box<dyn ContextualUserFragment>> {
        let previous_active = match previous {
            PreviousSectionState::Known(previous) => previous.active,
            PreviousSectionState::Absent | PreviousSectionState::Unknown => false,
        };
        (previous_active != self.snapshot.active).then(|| {
            Box::new(RealtimeConversationInstructions {
                started: self.snapshot.active,
            }) as Box<dyn ContextualUserFragment>
        })
    }
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;
