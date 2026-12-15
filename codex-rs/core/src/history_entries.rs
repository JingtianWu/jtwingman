//! Conversation entries at the store, for core code that still holds Responses items.

use codex_anthropic::model_contract::ANTHROPIC_MESSAGES_API;
use codex_chat_completions::model::OPENAI_COMPLETIONS_API;
use codex_history::ResponseItemEnvelope;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::NewEntry;
use codex_history::entry::RESPONSES_API;
use codex_model_provider_info::WireApi;
use codex_protocol::conversation::replay_context_hash;
use codex_protocol::models::ResponseItem;
use tracing::warn;

use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;

/// The origin of what is recorded in `turn_context`: the voice session's for a voice turn;
/// otherwise the reasoning model's provider, API and model, with the endpoint and session its
/// provider state belongs to.
pub(crate) fn turn_origin(turn_context: &TurnContext) -> EntryOrigin {
    if let Some(voice) = turn_context
        .extension_data
        .get::<crate::realtime_tools::RealtimeRuntime>()
    {
        return voice.origin.clone();
    }
    EntryOrigin {
        runtime: EntryRuntime::Reasoning,
        provider: turn_context.config.model_provider_id.clone(),
        api: wire_api_name(
            turn_context
                .provider
                .info()
                .wire_api_for(turn_context.model_info()),
        )
        .to_string(),
        model: turn_context.model_info().slug.clone(),
        base_url_hash: replay_context_hash(turn_context.provider.info().effective_base_url()),
        session_hash: replay_context_hash(turn_context.turn_metadata_state.session_id()),
    }
}

/// The API family a wire API's entries are labelled with.
pub(crate) fn wire_api_name(wire_api: WireApi) -> &'static str {
    match wire_api {
        WireApi::Responses => RESPONSES_API,
        WireApi::AnthropicMessages => ANTHROPIC_MESSAGES_API,
        WireApi::ChatCompletions => OPENAI_COMPLETIONS_API,
        WireApi::Ollama => codex_ollama::model::OLLAMA_API,
        WireApi::PiMessages => codex_radius::RADIUS_API,
        WireApi::AppleFm => codex_apple_fm::APPLE_FM_API,
        WireApi::GoogleGenerativeAi => codex_google::GOOGLE_GENERATIVE_AI_API,
        WireApi::BedrockConverse => codex_bedrock::BEDROCK_CONVERSE_API,
    }
}

/// The origin of what a step's model reads and writes: its settings' model.
pub(crate) fn step_origin(step_context: &StepContext) -> EntryOrigin {
    let mut origin = turn_origin(&step_context.turn);
    if origin.runtime == EntryRuntime::Reasoning {
        origin.api = wire_api_name(
            step_context
                .turn
                .provider
                .info()
                .wire_api_for(&step_context.settings.model_info),
        )
        .to_string();
    }
    EntryOrigin {
        model: step_context.settings.model_info.slug.clone(),
        ..origin
    }
}

/// The entries of history items recorded under `origin`; an item without content has none.
pub(crate) fn to_entries(
    items: impl IntoIterator<Item = ResponseItemEnvelope>,
    origin: &EntryOrigin,
) -> Vec<ConversationEntry> {
    items
        .into_iter()
        .filter_map(
            |item| match ConversationEntry::from_response_item(item, origin.clone()) {
                Ok(entry) => entry,
                Err(err) => {
                    warn!("a history item has no conversation entry: {err}");
                    None
                }
            },
        )
        .collect()
}

/// The new entries of history items not recorded yet; an item without content has none.
pub(crate) fn new_entries(
    items: impl IntoIterator<Item = impl Into<ResponseItemEnvelope>>,
) -> Vec<NewEntry> {
    items
        .into_iter()
        .filter_map(|item| match NewEntry::from_response_item(item) {
            Ok(entry) => entry,
            Err(err) => {
                warn!("a history item has no conversation entry: {err}");
                None
            }
        })
        .collect()
}

/// Entries for Responses items made from `existing`, keeping each one's origin and compaction
/// summary by its id; a new item belongs to `origin`.
pub(crate) fn entries_from(
    existing: &[ConversationEntry],
    items: Vec<ResponseItemEnvelope>,
    origin: &EntryOrigin,
) -> Vec<ConversationEntry> {
    let existing = existing
        .iter()
        .filter_map(|entry| Some((entry.id.as_deref()?, entry)))
        .collect::<std::collections::HashMap<_, _>>();
    items
        .into_iter()
        .filter_map(|item| {
            let previous = item.id().and_then(|id| existing.get(id.as_str()).copied());
            let origin = previous.map_or(origin, |entry| &entry.origin);
            let mut entry = to_entries([item], origin).pop()?;
            if let EntryBody::Compaction(compaction) = &mut entry.body
                && let Some(ConversationEntry {
                    body: EntryBody::Compaction(previous),
                    ..
                }) = previous
                && compaction.state == previous.state
            {
                compaction.summary.clone_from(&previous.summary);
            }
            Some(entry)
        })
        .collect()
}

/// The replacement entries of a provider's compacted Responses items, with ids, made from the
/// history they replace as [`entries_from`] does.
pub(crate) fn compacted_entries(
    existing: &[ConversationEntry],
    mut items: Vec<ResponseItemEnvelope>,
    origin: &EntryOrigin,
) -> Vec<ConversationEntry> {
    for envelope in &mut items {
        assign_missing_item_id(&mut envelope.item);
    }
    entries_from(existing, items, origin)
}

/// Gives a Responses item an id if it has none, prefixed by its kind.
pub(crate) fn assign_missing_item_id(item: &mut ResponseItem) {
    if item.id().is_some_and(|id| !id.is_empty()) {
        return;
    }
    if let Some(prefix) = item.id_prefix() {
        item.set_id(Some(codex_protocol::ResponseItemId::new(prefix)));
    }
}

/// The Responses item an entry holds.
pub(crate) fn to_envelope(entry: &ConversationEntry) -> Option<ResponseItemEnvelope> {
    entry
        .to_response_item()
        .inspect_err(|err| warn!("a conversation entry has no Responses item: {err}"))
        .ok()
}

/// The entry of a user's input, made as a Responses input item is made from it.
pub(crate) fn user_input_entry(
    input: Vec<codex_protocol::user_input::UserInput>,
) -> Option<NewEntry> {
    new_entries([ResponseItem::from(
        codex_protocol::models::ResponseInputItem::from(input),
    )])
    .pop()
}

/// The user's message made from `input`, its blocks classified as the user's text, images and
/// audio; local images are prepared when it is recorded.
pub(crate) fn user_message_entry(
    input: Vec<codex_protocol::user_input::UserInput>,
) -> Option<NewEntry> {
    use codex_protocol::models::ContentItem;
    use codex_protocol::models::ContentItemKind;
    let mut item = ResponseItem::from(codex_protocol::models::ResponseInputItem::from_user_input(
        input,
        codex_protocol::models::LocalImagePreparation::Defer,
    ));
    if let ResponseItem::Message {
        content,
        internal_chat_message_metadata_passthrough,
        ..
    } = &mut item
    {
        let content_item_kinds = content
            .iter()
            .map(|content| {
                ContentItemKind(
                    match content {
                        ContentItem::InputText { .. } | ContentItem::OutputText { .. } => {
                            "user.text"
                        }
                        ContentItem::InputImage { .. } => "user.image",
                        ContentItem::InputAudio { .. } => "user.audio",
                    }
                    .to_string(),
                )
            })
            .collect();
        *internal_chat_message_metadata_passthrough = Some(
            codex_protocol::models::InternalChatMessageMetadataPassthrough {
                content_item_kinds: Some(content_item_kinds),
                ..Default::default()
            },
        );
    }
    new_entries([item]).pop()
}

/// The Responses item a new entry makes, with the harness's facts beside it.
pub(crate) fn new_entry_envelope(entry: NewEntry) -> Option<ResponseItemEnvelope> {
    to_envelope(&entry.recorded(EntryOrigin::unrecorded_responses()))
}

/// The Responses item a new entry makes, for the request builder.
pub(crate) fn new_entry_item(entry: NewEntry) -> Option<ResponseItem> {
    new_entry_envelope(entry).map(|envelope| envelope.item)
}

/// The Responses item a context fragment makes, for tests written in Responses form.
#[cfg(test)]
pub(crate) fn fragment_item(fragment: impl crate::context::ContextualUserFragment) -> ResponseItem {
    new_entry_item(crate::context::ContextualUserFragment::into(fragment)).expect("fragment item")
}

/// The Responses items the entries hold.
pub(crate) fn to_envelopes<'a>(
    entries: impl IntoIterator<Item = &'a ConversationEntry>,
) -> Vec<ResponseItemEnvelope> {
    entries.into_iter().filter_map(to_envelope).collect()
}

#[cfg(test)]
#[path = "history_entries_tests.rs"]
mod tests;
