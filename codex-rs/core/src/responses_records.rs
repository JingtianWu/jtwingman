//! The OpenAI adapter's Responses items and the provider records history keeps (a record holds
//! the whole Responses item it was made from): their token estimates, the turn items they show,
//! and the edits history makes to them.

use crate::context::ContextualUserFragment;
use crate::context::UnsupportedMedia;
use crate::context::hook_prompt_from_texts;
use crate::context::is_contextual_user_text;
use crate::context_manager::RESIZED_IMAGE_BYTES_ESTIMATE;
use crate::context_manager::estimate_audio_bytes;
use crate::context_manager::estimate_encrypted_function_output_length;
use crate::context_manager::estimate_image_bytes;
use crate::context_manager::estimate_reasoning_length;
use crate::context_manager::json_content_bytes;
use crate::context_manager::text_bytes;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::ProviderState;
use codex_history::entry::ThinkingEntry;
use codex_protocol::DEFAULT_FUNCTION_NAMESPACE;
use codex_protocol::ResponseItemId;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::AgentMessageItem;
use codex_protocol::items::HookPromptItem;
use codex_protocol::items::ReasoningItem;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::items::WebSearchItem;
use codex_protocol::models::AgentMessageInputContent;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::WebSearchAction;
use codex_protocol::models::is_audio_close_tag_text;
use codex_protocol::models::is_audio_open_tag_text;
use codex_protocol::models::is_image_close_tag_text;
use codex_protocol::models::is_image_open_tag_text;
use codex_protocol::models::is_local_audio_close_tag_text;
use codex_protocol::models::is_local_audio_open_tag_text;
use codex_protocol::models::is_local_image_close_tag_text;
use codex_protocol::models::is_local_image_open_tag_text;
use codex_protocol::models::web_search_action_detail;
use codex_protocol::user_input::UserInput;
use codex_utils_output_truncation::approx_tokens_from_byte_count_i64;
use tracing::warn;
use uuid::Uuid;

/// Returns the same coarse, model-visible token estimate used for full history estimates.
///
/// Counts content directly, excluding transport IDs, metadata, and outer JSON escaping.
pub(crate) fn estimate_item_token_count(item: &ResponseItem) -> i64 {
    let model_visible_bytes = estimate_response_item_model_visible_bytes(item);
    approx_tokens_from_byte_count_i64(model_visible_bytes)
}

/// The model-visible bytes of the Responses item an entry's record holds.
pub(crate) fn record_model_visible_bytes(entry: &ConversationEntry) -> i64 {
    record_item(entry)
        .as_ref()
        .map_or(0, estimate_response_item_model_visible_bytes)
}

/// Whether the model made the Responses item an entry's record holds.
pub(crate) fn record_is_model_generated(entry: &ConversationEntry) -> bool {
    record_item(entry).is_some_and(|item| is_model_generated_item(&item))
}

/// The Responses item a thinking signature, or a hosted tool's, compaction's or provider's
/// record, holds.
fn record_item(entry: &ConversationEntry) -> Option<ResponseItem> {
    let record = match &entry.body {
        EntryBody::Thinking(ThinkingEntry {
            signature: Some(signature),
            ..
        }) => signature,
        EntryBody::HostedTool(hosted) => &hosted.record,
        EntryBody::Compaction(compaction) => &compaction.state,
        EntryBody::Provider(record) => record,
        _ => return None,
    };
    if record.kind != RESPONSE_ITEM_RECORD {
        return None;
    }
    serde_json::from_str(&record.data).ok()
}

/// The kind of a record that holds a whole Responses item.
const RESPONSE_ITEM_RECORD: &str = "response_item";

pub(crate) fn estimate_response_item_model_visible_bytes(item: &ResponseItem) -> i64 {
    match item {
        ResponseItem::Message { content, .. } => content
            .iter()
            .map(|part| match part {
                ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                    text_bytes(text)
                }
                ContentItem::InputImage { image_url, detail } => {
                    estimate_image_bytes(image_url, *detail)
                }
                ContentItem::InputAudio { audio_url } => estimate_audio_bytes(audio_url),
            })
            .fold(0i64, i64::saturating_add),
        ResponseItem::AgentMessage {
            author,
            recipient,
            content,
            ..
        } => content
            .iter()
            .map(|part| match part {
                AgentMessageInputContent::InputText { text } => text_bytes(text),
                AgentMessageInputContent::EncryptedContent { encrypted_content } => i64::try_from(
                    estimate_encrypted_function_output_length(encrypted_content.len()),
                )
                .unwrap_or(i64::MAX),
            })
            .fold(
                text_bytes(author).saturating_add(text_bytes(recipient)),
                i64::saturating_add,
            ),
        ResponseItem::Reasoning {
            encrypted_content: Some(content),
            ..
        }
        | ResponseItem::Compaction {
            encrypted_content: content,
            ..
        }
        | ResponseItem::ContextCompaction {
            encrypted_content: Some(content),
            ..
        } => i64::try_from(estimate_reasoning_length(content.len())).unwrap_or(i64::MAX),
        ResponseItem::FunctionCall {
            name,
            namespace,
            arguments: input,
            ..
        }
        | ResponseItem::CustomToolCall {
            name,
            namespace,
            input,
            ..
        } => text_bytes(name)
            .saturating_add(text_bytes(
                namespace.as_deref().unwrap_or(DEFAULT_FUNCTION_NAMESPACE),
            ))
            .saturating_add(text_bytes(input)),
        ResponseItem::FunctionCallOutput {
            call_id,
            name,
            namespace,
            output,
            ..
        } => estimate_function_output_bytes(&output.body)
            .saturating_add(text_bytes(call_id.as_deref().unwrap_or_default()))
            .saturating_add(text_bytes(name.as_deref().unwrap_or_default()))
            .saturating_add(text_bytes(namespace.as_deref().unwrap_or_default())),
        ResponseItem::CustomToolCallOutput {
            call_id,
            name,
            output,
            ..
        } => estimate_function_output_bytes(&output.body)
            .saturating_add(text_bytes(call_id))
            .saturating_add(text_bytes(name.as_deref().unwrap_or_default())),
        // These payloads are themselves JSON arguments, rather than transport envelopes
        // around text. Keep their JSON syntax in the estimate.
        ResponseItem::AdditionalTools { tools, .. } => json_content_bytes(tools),
        ResponseItem::ToolSearchCall { arguments, .. } => json_content_bytes(arguments),
        ResponseItem::ToolSearchOutput { tools, .. } => json_content_bytes(tools),
        ResponseItem::LocalShellCall { action, .. } => json_content_bytes(action),
        ResponseItem::WebSearchCall { action, .. } => {
            action.as_ref().map(json_content_bytes).unwrap_or_default()
        }
        ResponseItem::ImageGenerationCall {
            revised_prompt,
            result,
            ..
        } => text_bytes(revised_prompt.as_deref().unwrap_or_default()).saturating_add(
            if result.is_empty() {
                0
            } else {
                RESIZED_IMAGE_BYTES_ESTIMATE
            },
        ),
        ResponseItem::ContextCompaction {
            encrypted_content: None,
            ..
        } => 0,
        // Plaintext reasoning is excluded from replay accounting.
        ResponseItem::Reasoning {
            encrypted_content: None,
            ..
        } => 0,
        ResponseItem::ConfigurationUpdate { .. }
        | ResponseItem::CompactionTrigger { .. }
        | ResponseItem::Other => 0,
    }
}

fn estimate_function_output_bytes(output: &FunctionCallOutputBody) -> i64 {
    match output {
        FunctionCallOutputBody::Text(text) => text_bytes(text),
        FunctionCallOutputBody::ContentItems(items) => items
            .iter()
            .map(|part| match part {
                FunctionCallOutputContentItem::InputText { text } => text_bytes(text),
                FunctionCallOutputContentItem::InputImage { image_url, detail } => {
                    estimate_image_bytes(image_url, *detail)
                }
                FunctionCallOutputContentItem::InputAudio { audio_url } => {
                    estimate_audio_bytes(audio_url)
                }
                FunctionCallOutputContentItem::EncryptedContent { encrypted_content } => {
                    i64::try_from(estimate_encrypted_function_output_length(
                        encrypted_content.len(),
                    ))
                    .unwrap_or(i64::MAX)
                }
            })
            .fold(0i64, i64::saturating_add),
    }
}

pub(crate) fn is_model_generated_item(item: &ResponseItem) -> bool {
    match item {
        ResponseItem::Message { role, .. } => role == "assistant",
        ResponseItem::Reasoning { .. }
        | ResponseItem::FunctionCall { .. }
        | ResponseItem::ToolSearchCall { .. }
        | ResponseItem::WebSearchCall { .. }
        | ResponseItem::ImageGenerationCall { .. }
        | ResponseItem::CustomToolCall { .. }
        | ResponseItem::LocalShellCall { .. }
        | ResponseItem::Compaction { .. }
        | ResponseItem::ContextCompaction { .. } => true,
        ResponseItem::ConfigurationUpdate { .. } | ResponseItem::CompactionTrigger { .. } => false,
        ResponseItem::AdditionalTools { .. }
        | ResponseItem::FunctionCallOutput { .. }
        | ResponseItem::ToolSearchOutput { .. }
        | ResponseItem::CustomToolCallOutput { .. }
        | ResponseItem::AgentMessage { .. }
        | ResponseItem::Other => false,
    }
}

/// Whether a provider record holds a whole Responses item.
pub(crate) fn is_responses_record(record: &ProviderState) -> bool {
    record.kind == RESPONSE_ITEM_RECORD
}

/// The turn item of a record that holds the whole Responses item `id` was made from.
pub(crate) fn record_turn_item(id: Option<&str>, record: &ProviderState) -> Option<TurnItem> {
    let mut item = serde_json::from_str::<ResponseItem>(&record.data).ok()?;
    // Records are stored without the item's id, which the entry keeps.
    item.set_id(id.map(|id| ResponseItemId::from_server(id.to_string())));
    parse_turn_item(&item)
}

/// Whether a Responses content item is context JT added to a user message.
pub(crate) fn is_contextual_user_fragment(content_item: &ContentItem) -> bool {
    matches!(content_item, ContentItem::InputText { text } if is_contextual_user_text(text))
}

/// The hook prompt a Responses user message holds.
pub(crate) fn parse_visible_hook_prompt_message(
    id: Option<&str>,
    content: &[ContentItem],
) -> Option<HookPromptItem> {
    hook_prompt_from_texts(
        id,
        content.iter().map(|content_item| match content_item {
            ContentItem::InputText { text } => Some(text.as_str()),
            _ => None,
        }),
    )
}

pub(crate) fn is_contextual_user_message_content(message: &[ContentItem]) -> bool {
    message.iter().any(is_contextual_user_fragment)
}

fn parse_user_message(message: &[ContentItem]) -> Option<UserMessageItem> {
    if is_contextual_user_message_content(message) {
        return None;
    }

    let mut content: Vec<UserInput> = Vec::new();

    for (idx, content_item) in message.iter().enumerate() {
        match content_item {
            ContentItem::InputText { text } => {
                let is_image_label = ((is_local_image_open_tag_text(text)
                    || is_image_open_tag_text(text))
                    && matches!(message.get(idx + 1), Some(ContentItem::InputImage { .. })))
                    || (idx > 0
                        && (is_local_image_close_tag_text(text) || is_image_close_tag_text(text))
                        && matches!(message.get(idx - 1), Some(ContentItem::InputImage { .. })));
                let is_audio_label = ((is_local_audio_open_tag_text(text)
                    || is_audio_open_tag_text(text))
                    && matches!(message.get(idx + 1), Some(ContentItem::InputAudio { .. })))
                    || (idx > 0
                        && (is_local_audio_close_tag_text(text) || is_audio_close_tag_text(text))
                        && matches!(message.get(idx - 1), Some(ContentItem::InputAudio { .. })));
                if is_image_label || is_audio_label {
                    continue;
                }
                content.push(UserInput::Text {
                    text: text.clone(),
                    // Model input content does not carry UI element ranges.
                    text_elements: Vec::new(),
                });
            }
            ContentItem::InputImage { image_url, detail } => {
                content.push(UserInput::Image {
                    image_url: image_url.clone(),
                    detail: *detail,
                });
            }
            ContentItem::InputAudio { audio_url } => {
                content.push(UserInput::Audio {
                    audio_url: audio_url.clone(),
                });
            }
            ContentItem::OutputText { text } => {
                warn!("Output text in user message: {}", text);
            }
        }
    }

    Some(UserMessageItem::new(&content))
}

fn parse_agent_message(
    id: Option<&str>,
    message: &[ContentItem],
    phase: Option<MessagePhase>,
) -> AgentMessageItem {
    let mut content: Vec<AgentMessageContent> = Vec::new();
    for content_item in message.iter() {
        match content_item {
            ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                content.push(AgentMessageContent::Text { text: text.clone() });
            }
            _ => {
                warn!(
                    "Unexpected content item in agent message: {:?}",
                    content_item
                );
            }
        }
    }
    let id = id
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    AgentMessageItem {
        id,
        content,
        phase,
        memory_citation: None,
        delivery: None,
        questions: None,
    }
}

pub fn parse_turn_item(item: &ResponseItem) -> Option<TurnItem> {
    match item {
        ResponseItem::Message {
            role,
            content,
            id,
            phase,
            ..
        } => match role.as_str() {
            "user" => parse_visible_hook_prompt_message(id.as_deref(), content)
                .map(TurnItem::HookPrompt)
                .or_else(|| parse_user_message(content).map(TurnItem::UserMessage)),
            "assistant" => Some(TurnItem::AgentMessage(parse_agent_message(
                id.as_deref(),
                content,
                phase.clone(),
            ))),
            "system" => None,
            _ => None,
        },
        ResponseItem::Reasoning {
            id,
            summary,
            content,
            ..
        } => {
            let summary_text = summary
                .iter()
                .map(|entry| match entry {
                    ReasoningItemReasoningSummary::SummaryText { text } => text.clone(),
                })
                .collect();
            let raw_content = content
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|entry| match entry {
                    ReasoningItemContent::ReasoningText { text }
                    | ReasoningItemContent::Text { text } => text,
                })
                .collect();
            Some(TurnItem::Reasoning(ReasoningItem {
                id: id.as_deref().unwrap_or_default().to_string(),
                summary_text,
                raw_content,
            }))
        }
        ResponseItem::WebSearchCall { id, action, .. } => {
            let (action, query) = match action {
                Some(action) => (action.clone(), web_search_action_detail(action)),
                None => (WebSearchAction::Other, String::new()),
            };
            Some(TurnItem::WebSearch(WebSearchItem {
                id: id.as_deref().unwrap_or_default().to_string(),
                query,
                action,
                results: None,
            }))
        }
        ResponseItem::ImageGenerationCall {
            id,
            status,
            revised_prompt,
            result,
            ..
        } => Some(TurnItem::ImageGeneration(
            codex_protocol::items::ImageGenerationItem {
                id: id.as_deref()?.to_string(),
                status: status.clone(),
                revised_prompt: revised_prompt.clone(),
                result: result.clone(),
                saved_path: None,
            },
        )),
        _ => None,
    }
}

/// Replaces a message record's media of one kind with the unsupported-media notice. Returns the
/// message's content length and the replaced positions, or `None` when the record holds no
/// message.
pub(crate) fn replace_record_message_media(
    record: &mut ProviderState,
    media: UnsupportedMedia,
) -> Option<(usize, Vec<usize>)> {
    let mut item = serde_json::from_str::<ResponseItem>(&record.data).ok()?;
    let ResponseItem::Message { content, .. } = &mut item else {
        return None;
    };
    let mut replaced = Vec::new();
    for (index, block) in content.iter_mut().enumerate() {
        if matches!(block, ContentItem::InputImage { .. }) && media == UnsupportedMedia::IMAGE
            || matches!(block, ContentItem::InputAudio { .. }) && media == UnsupportedMedia::AUDIO
        {
            *block = ContentItem::InputText {
                text: media.render(),
            };
            replaced.push(index);
        }
    }
    let len = content.len();
    record.data = serde_json::to_string(&item).ok()?;
    Some((len, replaced))
}

/// Drops a generated image's result from its record; the call stays.
pub(crate) fn clear_generated_image_result(record: &mut ProviderState) {
    let Ok(mut item) = serde_json::from_str::<ResponseItem>(&record.data) else {
        return;
    };
    if let ResponseItem::ImageGenerationCall { result, .. } = &mut item {
        result.clear();
        if let Ok(data) = serde_json::to_string(&item) {
            record.data = data;
        }
    }
}

/// The tools a provider's tool search found, from its record.
pub(crate) fn searched_tools(record: &ProviderState) -> Option<Vec<codex_tools::LoadableToolSpec>> {
    match serde_json::from_str::<ResponseItem>(&record.data) {
        Ok(ResponseItem::ToolSearchOutput { tools, .. }) => {
            codex_protocol::responses_tools::loadable_tools_from_responses(&tools).ok()
        }
        _ => None,
    }
}
