use codex_history::entry::AgentMessageEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::HostedToolEntry;
use codex_history::entry::HostedToolKind;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ThinkingEntry;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::AgentMessageItem;
use codex_protocol::items::ReasoningItem;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::is_audio_close_tag_text;
use codex_protocol::models::is_audio_open_tag_text;
use codex_protocol::models::is_image_close_tag_text;
use codex_protocol::models::is_image_open_tag_text;
use codex_protocol::models::is_local_audio_close_tag_text;
use codex_protocol::models::is_local_audio_open_tag_text;
use codex_protocol::models::is_local_image_close_tag_text;
use codex_protocol::models::is_local_image_open_tag_text;
use codex_protocol::protocol::APPS_INSTRUCTIONS_OPEN_TAG;
use codex_protocol::protocol::COLLABORATION_MODE_OPEN_TAG;
use codex_protocol::protocol::CONTEXT_WINDOW_GUIDANCE_OPEN_TAG;
use codex_protocol::protocol::CONTEXT_WINDOW_OPEN_TAG;
use codex_protocol::protocol::ENVIRONMENTS_INSTRUCTIONS_OPEN_TAG;
use codex_protocol::protocol::MULTI_AGENT_MODE_OPEN_TAG;
use codex_protocol::protocol::PLUGINS_INSTRUCTIONS_OPEN_TAG;
use codex_protocol::protocol::REALTIME_CONVERSATION_OPEN_TAG;
use codex_protocol::protocol::SKILLS_INSTRUCTIONS_OPEN_TAG;
use codex_protocol::protocol::TOOLS_OPEN_TAG;
use codex_protocol::user_input::UserInput;
use tracing::warn;
use uuid::Uuid;

use crate::context::APPROVED_COMMAND_PREFIX_SAVED_MESSAGE_PREFIX;
use crate::context::is_contextual_user_block;
use crate::context::parse_visible_hook_prompt_blocks;

const CONTEXTUAL_DEVELOPER_PREFIXES: &[&str] = &[
    "<permissions instructions>",
    APPROVED_COMMAND_PREFIX_SAVED_MESSAGE_PREFIX,
    "<model_switch>",
    "<managed_developer_instructions>",
    "<persistent_mode>",
    APPS_INSTRUCTIONS_OPEN_TAG,
    COLLABORATION_MODE_OPEN_TAG,
    "<multi_agent_role>",
    MULTI_AGENT_MODE_OPEN_TAG,
    ENVIRONMENTS_INSTRUCTIONS_OPEN_TAG,
    "<git_attribution>",
    PLUGINS_INSTRUCTIONS_OPEN_TAG,
    REALTIME_CONVERSATION_OPEN_TAG,
    SKILLS_INSTRUCTIONS_OPEN_TAG,
    TOOLS_OPEN_TAG,
    "<personality_spec>",
    // Keep recognizing token-budget wrappers persisted by older versions.
    "<token_budget>",
    CONTEXT_WINDOW_OPEN_TAG,
    CONTEXT_WINDOW_GUIDANCE_OPEN_TAG,
    "<rollout_budget>",
];

/// Returns true when a developer message contains any rollback-trimmable contextual fragment.
///
/// `build_initial_context` can bundle these fragments together with persistent developer text in a
/// single developer message, so callers that care about invalidating a stored reference baseline
/// should pair this with `has_non_contextual_dev_message_content`.
pub(crate) fn is_contextual_dev_message_content(message: &[EntryContent]) -> bool {
    message.iter().any(is_contextual_dev_fragment)
}

/// Returns true when a developer message contains any fragment that is not part of the
/// rollback-trimmable contextual prefix set.
pub(crate) fn has_non_contextual_dev_message_content(message: &[EntryContent]) -> bool {
    message
        .iter()
        .any(|content_item| !is_contextual_dev_fragment(content_item))
}

fn is_contextual_dev_fragment(content_item: &EntryContent) -> bool {
    let EntryContent::Text { text } = content_item else {
        return false;
    };

    let trimmed = text.trim_start();
    CONTEXTUAL_DEVELOPER_PREFIXES.iter().any(|prefix| {
        trimmed
            .get(..prefix.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(prefix))
    })
}

/// The user's message an entry's content holds, unless it is context JT added.
fn parse_user_blocks(message: &[EntryContent]) -> Option<UserMessageItem> {
    if message.iter().any(is_contextual_user_block) {
        return None;
    }

    let mut content: Vec<UserInput> = Vec::new();
    for (idx, block) in message.iter().enumerate() {
        match block {
            EntryContent::Text { text } => {
                let is_image_label = ((is_local_image_open_tag_text(text)
                    || is_image_open_tag_text(text))
                    && matches!(message.get(idx + 1), Some(EntryContent::Image { .. })))
                    || (idx > 0
                        && (is_local_image_close_tag_text(text) || is_image_close_tag_text(text))
                        && matches!(message.get(idx - 1), Some(EntryContent::Image { .. })));
                let is_audio_label = ((is_local_audio_open_tag_text(text)
                    || is_audio_open_tag_text(text))
                    && matches!(message.get(idx + 1), Some(EntryContent::Audio { .. })))
                    || (idx > 0
                        && (is_local_audio_close_tag_text(text) || is_audio_close_tag_text(text))
                        && matches!(message.get(idx - 1), Some(EntryContent::Audio { .. })));
                if is_image_label || is_audio_label {
                    continue;
                }
                content.push(UserInput::Text {
                    text: text.clone(),
                    // Model input content does not carry UI element ranges.
                    text_elements: Vec::new(),
                });
            }
            EntryContent::Image { url, detail } => content.push(UserInput::Image {
                image_url: url.clone(),
                detail: *detail,
            }),
            EntryContent::Audio { url } => content.push(UserInput::Audio {
                audio_url: url.clone(),
            }),
        }
    }

    Some(UserMessageItem::new(&content))
}

fn agent_message_item<'a>(
    id: Option<&str>,
    texts: impl IntoIterator<Item = &'a str>,
    phase: Option<MessagePhase>,
) -> AgentMessageItem {
    AgentMessageItem {
        id: id
            .map(str::to_string)
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        content: texts
            .into_iter()
            .map(|text| AgentMessageContent::Text {
                text: text.to_string(),
            })
            .collect(),
        phase,
        memory_citation: None,
        delivery: None,
        questions: None,
    }
}

/// The turn item a conversation entry shows. A hosted tool's record holds the item its
/// provider made and is read by that provider's records module.
pub fn parse_entry_turn_item(entry: &ConversationEntry) -> Option<TurnItem> {
    parse_body_turn_item(entry.id.as_deref(), &entry.body)
}

/// The turn item a model's streamed entry shows while the turn runs: its message, its
/// reasoning or its web search. Live reasoning shows each summary part and the raw reasoning
/// its provider's record keeps.
pub(crate) fn parse_streamed_turn_item(entry: &NewEntry) -> Option<TurnItem> {
    let id = entry.id.as_deref();
    match &entry.body {
        EntryBody::Thinking(ThinkingEntry {
            signature: Some(record),
            ..
        }) if crate::responses_records::is_responses_record(record) => {
            crate::responses_records::record_turn_item(id, record)
        }
        EntryBody::Message(_)
        | EntryBody::AgentMessage(_)
        | EntryBody::Thinking(_)
        | EntryBody::HostedTool(HostedToolEntry {
            kind: HostedToolKind::WebSearch,
            ..
        }) => parse_body_turn_item(id, &entry.body),
        _ => None,
    }
}

fn parse_body_turn_item(id: Option<&str>, body: &EntryBody) -> Option<TurnItem> {
    match body {
        EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            ..
        }) => parse_visible_hook_prompt_blocks(id, content)
            .map(TurnItem::HookPrompt)
            .or_else(|| parse_user_blocks(content).map(TurnItem::UserMessage)),
        EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content,
            phase,
            ..
        }) => Some(TurnItem::AgentMessage(agent_message_item(
            id,
            content.iter().filter_map(|block| match block {
                EntryContent::Text { text } => Some(text.as_str()),
                EntryContent::Image { .. } | EntryContent::Audio { .. } => {
                    warn!("Unexpected content item in agent message: {:?}", block);
                    None
                }
            }),
            phase.clone(),
        ))),
        // An agent message carried as an assistant message shows as the text it was sent as.
        EntryBody::AgentMessage(AgentMessageEntry {
            carried_as_message: Some(carried),
            ..
        }) => Some(TurnItem::AgentMessage(agent_message_item(
            id,
            [carried.text.as_str()],
            carried.phase.clone(),
        ))),
        EntryBody::Thinking(thinking) => Some(TurnItem::Reasoning(ReasoningItem {
            id: id.unwrap_or_default().to_string(),
            summary_text: (!thinking.text.is_empty())
                .then(|| thinking.text.clone())
                .into_iter()
                .collect(),
            raw_content: Vec::new(),
        })),
        // A provider-run tool's record is its API's item, which the turn item describes.
        EntryBody::HostedTool(HostedToolEntry { record, .. })
            if crate::responses_records::is_responses_record(record) =>
        {
            crate::responses_records::record_turn_item(id, record)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "event_mapping_tests.rs"]
mod tests;
