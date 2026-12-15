use codex_history::entry::EntryContent;
use codex_protocol::items::HookPromptItem;
use codex_protocol::items::parse_hook_prompt_fragment;

use super::AdditionalContextUserFragment;
use super::ContextualUserFragment;
use super::InternalModelContextFragment;
use super::LegacyApplyPatchExecCommandWarning;
use super::LegacyModelMismatchWarning;
use super::LegacyUnifiedExecProcessLimitWarning;
use super::TurnAborted;
use super::UserInstructions;
use super::world_state::EnvironmentsState;

const CONTEXTUAL_USER_FRAGMENT_MATCHERS: &[fn(&str) -> bool] = &[
    UserInstructions::matches_text,
    EnvironmentsState::matches_text,
    AdditionalContextUserFragment::matches_text,
    codex_skills_extension::is_skill_prompt_fragment,
    |text| {
        codex_context_fragments::matches_marked_text(
            "<user_shell_command>",
            "</user_shell_command>",
            text,
        )
    },
    TurnAborted::matches_text,
    |text| {
        codex_context_fragments::matches_marked_text(
            "<subagent_notification>",
            "</subagent_notification>",
            text,
        )
    },
    InternalModelContextFragment::matches_text,
    // Preserve recognition of recommendations in existing conversation records.
    |text| {
        codex_context_fragments::matches_marked_text(
            "<recommended_plugins>",
            "</recommended_plugins>",
            text,
        )
    },
    LegacyUnifiedExecProcessLimitWarning::matches_text,
    LegacyApplyPatchExecCommandWarning::matches_text,
    LegacyModelMismatchWarning::matches_text,
];

fn is_standard_contextual_user_text(text: &str) -> bool {
    CONTEXTUAL_USER_FRAGMENT_MATCHERS
        .iter()
        .any(|matches_text| matches_text(text))
}

/// Whether a user message's text is context JT added: a hook prompt fragment or a standard
/// contextual fragment.
pub(crate) fn is_contextual_user_text(text: &str) -> bool {
    parse_hook_prompt_fragment(text).is_some() || is_standard_contextual_user_text(text)
}

/// [`is_contextual_user_text`] for a block of an entry's content.
pub(crate) fn is_contextual_user_block(block: &EntryContent) -> bool {
    matches!(block, EntryContent::Text { text } if is_contextual_user_text(text))
}

/// The hook prompt a user message's content holds.
pub(crate) fn parse_visible_hook_prompt_blocks(
    id: Option<&str>,
    content: &[EntryContent],
) -> Option<HookPromptItem> {
    hook_prompt_from_texts(
        id,
        content.iter().map(|block| match block {
            EntryContent::Text { text } => Some(text.as_str()),
            EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
        }),
    )
}

/// A hook prompt from a user message's blocks: all text, each a hook prompt fragment or
/// standard context, with at least one fragment.
pub(crate) fn hook_prompt_from_texts<'a>(
    id: Option<&str>,
    texts: impl Iterator<Item = Option<&'a str>>,
) -> Option<HookPromptItem> {
    let mut fragments = Vec::new();

    for text in texts {
        let text = text?;
        if let Some(fragment) = parse_hook_prompt_fragment(text) {
            fragments.push(fragment);
            continue;
        }
        if is_standard_contextual_user_text(text) {
            continue;
        }
        return None;
    }

    if fragments.is_empty() {
        return None;
    }

    Some(HookPromptItem::from_fragments(id, fragments))
}

#[cfg(test)]
#[path = "contextual_user_message_tests.rs"]
mod tests;
