use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::HostedToolKind;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_history::entry::ToolResultEntry;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItemKind;
use codex_protocol::openai_models::InputModality;
use std::collections::HashSet;
use uuid::Uuid;

use crate::context::ContextualUserFragment;
use crate::context::UnsupportedMedia;
use crate::util::error_or_panic;
use tracing::info;

// Changing this value would change model-visible IDs and invalidate prompt caches.
const SYNTHETIC_OUTPUT_ID_NAMESPACE: Uuid = Uuid::from_u128(0x90d38d3e_6a5b_4d52_bfe2_2f1e634bfac4);

type CallOf = fn(&EntryBody) -> Option<(ToolKind, Option<&str>)>;

fn tool_call(body: &EntryBody) -> Option<(ToolKind, Option<&str>)> {
    match body {
        EntryBody::ToolCall(call) => Some((call.kind, call.call_id.as_deref())),
        _ => None,
    }
}

fn tool_result(body: &EntryBody) -> Option<(ToolKind, Option<&str>)> {
    match body {
        EntryBody::ToolResult(result) => Some((result.kind, result.call_id.as_deref())),
        _ => None,
    }
}

/// The call ids of `items`' calls or results, by kind: functions, searches, freeform.
fn call_ids(items: &[ConversationEntry], wanted: CallOf) -> [HashSet<&str>; 3] {
    let mut functions = HashSet::new();
    let mut searches = HashSet::new();
    let mut freeform = HashSet::new();
    for (kind, call_id) in items.iter().filter_map(|entry| wanted(&entry.body)) {
        let Some(call_id) = call_id else {
            continue;
        };
        match kind {
            ToolKind::Function => functions.insert(call_id),
            ToolKind::Search => searches.insert(call_id),
            ToolKind::Freeform => freeform.insert(call_id),
        };
    }
    [functions, searches, freeform]
}

/// The function and freeform calls in `items` that have no result, in order.
pub(crate) fn calls_without_results(items: &[ConversationEntry]) -> Vec<(ToolKind, String)> {
    let [function_output_ids, _, custom_tool_output_ids] = call_ids(items, tool_result);
    items
        .iter()
        .filter_map(|entry| match &entry.body {
            EntryBody::ToolCall(call) => Some((call.kind, call.call_id.as_deref()?)),
            _ => None,
        })
        .filter(|(kind, call_id)| match kind {
            ToolKind::Function => !function_output_ids.contains(call_id),
            ToolKind::Freeform => !custom_tool_output_ids.contains(call_id),
            ToolKind::Search => false,
        })
        .map(|(kind, call_id)| (kind, call_id.to_string()))
        .collect()
}

pub(crate) fn ensure_call_outputs_present(items: &mut Vec<ConversationEntry>) {
    let [
        function_output_ids,
        tool_search_output_ids,
        custom_tool_output_ids,
    ] = call_ids(items, tool_result);

    // Collect synthetic outputs to insert immediately after their calls.
    // Store the insertion position (index of call) alongside the item so
    // we can insert in reverse order and avoid index shifting.
    let mut missing_outputs_to_insert: Vec<(usize, ConversationEntry)> = Vec::new();

    for (idx, entry) in items.iter().enumerate() {
        let EntryBody::ToolCall(call) = &entry.body else {
            continue;
        };
        let Some(call_id) = call.call_id.as_deref() else {
            continue;
        };
        let (prefix, kind, output) = match call.kind {
            ToolKind::Function if !function_output_ids.contains(call_id) => {
                info!("Function call output is missing for call id: {call_id}");
                ("fco", ToolKind::Function, aborted())
            }
            ToolKind::Search if !tool_search_output_ids.contains(call_id) => {
                info!("Tool search output is missing for call id: {call_id}");
                ("tso", ToolKind::Search, ToolOutput::Text("[]".to_string()))
            }
            ToolKind::Freeform if !custom_tool_output_ids.contains(call_id) => {
                error_or_panic(format!(
                    "Custom tool call output is missing for call id: {call_id}"
                ));
                ("ctco", ToolKind::Freeform, aborted())
            }
            _ => continue,
        };
        missing_outputs_to_insert.push((
            idx,
            ConversationEntry {
                id: synthetic_output_id(prefix, entry.id.as_deref()),
                origin: entry.origin.clone(),
                metadata: None,
                harness: None,
                body: EntryBody::ToolResult(ToolResultEntry {
                    kind,
                    call_id: Some(call_id.to_string()),
                    name: None,
                    namespace: None,
                    output,
                    success: None,
                }),
            },
        ));
    }
    drop((
        function_output_ids,
        tool_search_output_ids,
        custom_tool_output_ids,
    ));

    // Insert synthetic outputs in reverse index order to avoid re-indexing.
    for (idx, output_item) in missing_outputs_to_insert.into_iter().rev() {
        items.insert(idx + 1, output_item);
    }
}

fn aborted() -> ToolOutput {
    ToolOutput::Text("aborted".to_string())
}

/// Derives a stable ID for a prompt-only output from its source call's item ID.
///
/// Prompt normalization can run repeatedly without persisting its synthetic
/// outputs, so the namespace and name format must remain stable across retries
/// and resumes to preserve prompt-cache reuse. Returning `None` when the source
/// call has no ID preserves the legacy behavior for older history items.
fn synthetic_output_id(prefix: &str, item_id: Option<&str>) -> Option<String> {
    let source_id = item_id.filter(|id| !id.is_empty())?;
    let name = format!("{prefix}:{source_id}");
    Some(
        ResponseItemId::with_suffix(
            prefix,
            Uuid::new_v5(&SYNTHETIC_OUTPUT_ID_NAMESPACE, name.as_bytes()),
        )
        .as_str()
        .to_string(),
    )
}

pub(crate) fn remove_orphan_outputs(items: &mut Vec<ConversationEntry>) {
    let [
        function_call_ids,
        tool_search_call_ids,
        custom_tool_call_ids,
    ] = call_ids(items, tool_call);

    let mut orphan_positions = Vec::new();
    for (position, entry) in items.iter().enumerate() {
        let EntryBody::ToolResult(result) = &entry.body else {
            continue;
        };
        let Some(call_id) = result.call_id.as_deref() else {
            continue;
        };
        match result.kind {
            ToolKind::Function if !function_call_ids.contains(call_id) => {
                error_or_panic(format!(
                    "Orphan function call output for call id: {call_id}"
                ));
                orphan_positions.push(position);
            }
            ToolKind::Freeform if !custom_tool_call_ids.contains(call_id) => {
                error_or_panic(format!(
                    "Orphan custom tool call output for call id: {call_id}"
                ));
                orphan_positions.push(position);
            }
            // A search the provider ran itself is a hosted tool, not a result.
            ToolKind::Search if !tool_search_call_ids.contains(call_id) => {
                error_or_panic(format!("Orphan tool search output for call id: {call_id}"));
                orphan_positions.push(position);
            }
            _ => {}
        }
    }

    if !orphan_positions.is_empty() {
        let mut orphan_positions = orphan_positions.into_iter().peekable();
        let mut position = 0;
        items.retain(|_| {
            let retain = orphan_positions.peek() != Some(&position);
            if !retain {
                orphan_positions.next();
            }
            position += 1;
            retain
        });
    }
}

/// Removes the other half of `item`'s tool call: its result, or the call a result answers.
pub(crate) fn remove_corresponding_for(
    items: &mut Vec<ConversationEntry>,
    item: &ConversationEntry,
) {
    match &item.body {
        EntryBody::ToolCall(call) => {
            let Some(call_id) = call.call_id.as_deref() else {
                return;
            };
            let kind = call.kind;
            remove_first_matching(items, |body| {
                matches!(
                    body,
                    EntryBody::ToolResult(result)
                        if result.call_id.as_deref() == Some(call_id) && result.kind == kind
                )
            });
        }
        EntryBody::ToolResult(result) => {
            let Some(call_id) = result.call_id.as_deref() else {
                return;
            };
            let is_call = |kind: ToolKind| {
                move |body: &EntryBody| {
                    matches!(
                        body,
                        EntryBody::ToolCall(call)
                            if call.kind == kind && call.call_id.as_deref() == Some(call_id)
                    )
                }
            };
            remove_first_matching(items, is_call(result.kind));
        }
        _ => {}
    }
}

fn remove_first_matching<F>(items: &mut Vec<ConversationEntry>, predicate: F)
where
    F: Fn(&EntryBody) -> bool,
{
    if let Some(pos) = items.iter().position(|entry| predicate(&entry.body)) {
        items.remove(pos);
    }
}

/// Replaces a message's media blocks of one kind with the unsupported-media notice, keeping
/// the content classifications aligned. Like annotating the content, it classifies every
/// unclassified block as unknown.
fn replace_message_media(
    entry: &mut ConversationEntry,
    is_media: impl Fn(&EntryContent) -> bool,
    media: UnsupportedMedia,
) {
    let content = match &mut entry.body {
        EntryBody::Message(message) => &mut message.content,
        EntryBody::Context(context) => &mut context.content,
        EntryBody::AgentMessage(agent) if agent.carried_as_message.is_some() => {
            classify_content(entry, 1);
            return;
        }
        EntryBody::Provider(record) => {
            // Messages without a neutral form still obey the model's media capabilities.
            let Some((len, replaced)) =
                crate::responses_records::replace_record_message_media(record, media)
            else {
                return;
            };
            let kinds = classify_content(entry, len);
            for index in replaced {
                kinds[index] = media.content_kind();
            }
            return;
        }
        _ => return,
    };
    let mut replaced = Vec::new();
    for (index, block) in content.iter_mut().enumerate() {
        if is_media(block) {
            *block = EntryContent::Text {
                text: media.render(),
            };
            replaced.push(index);
        }
    }
    let len = content.len();
    let kinds = classify_content(entry, len);
    for index in replaced {
        kinds[index] = media.content_kind();
    }
}

/// The entry's content classifications, one per block, unknown where none was recorded.
fn classify_content(entry: &mut ConversationEntry, len: usize) -> &mut Vec<ContentItemKind> {
    let kinds = entry
        .metadata
        .get_or_insert_default()
        .content_item_kinds
        .get_or_insert_default();
    kinds.truncate(len);
    kinds.resize_with(len, || ContentItemKind("unknown".to_string()));
    kinds
}

fn replace_output_media(
    entry: &mut ConversationEntry,
    is_media: impl Fn(&ToolOutputBlock) -> bool,
    media: UnsupportedMedia,
) {
    if let EntryBody::ToolResult(ToolResultEntry {
        kind: ToolKind::Function | ToolKind::Freeform,
        output,
        ..
    }) = &mut entry.body
    {
        replace_blocks(output, is_media, &media.render());
    }
}

/// Replaces an output's blocks of one kind with `text`.
fn replace_blocks(
    output: &mut ToolOutput,
    is_media: impl Fn(&ToolOutputBlock) -> bool,
    text: &str,
) {
    if let ToolOutput::Blocks(blocks) = output {
        for block in blocks.iter_mut().filter(|block| is_media(block)) {
            *block = ToolOutputBlock::Text {
                text: text.to_string(),
            };
        }
    }
}

/// What every stored copy, and history once the turn ends, holds in place of an image that
/// lasts only for its turn.
pub(crate) const TURN_SCOPED_IMAGE_PLACEHOLDER: &str =
    "image content omitted because screenshots are kept only for the turn they were taken in";

/// Whether `entry` is a result or a message whose images last only for its turn.
pub(crate) fn has_turn_scoped_images(entry: &ConversationEntry) -> bool {
    entry
        .harness
        .as_ref()
        .is_some_and(|harness| harness.turn_scoped_images)
}

/// Puts the placeholder in place of the images of a result or a message whose images last only
/// for its turn, such as the displays' screenshots; it keeps its text and no longer counts as
/// turn-scoped. Other entries stay.
pub(crate) fn omit_turn_scoped_images(entry: &mut ConversationEntry) {
    if !has_turn_scoped_images(entry) {
        return;
    }
    match &mut entry.body {
        EntryBody::ToolResult(result) => omit_output_images(&mut result.output),
        EntryBody::Message(message) => {
            for block in message
                .content
                .iter_mut()
                .filter(|block| matches!(block, EntryContent::Image { .. }))
            {
                *block = EntryContent::Text {
                    text: TURN_SCOPED_IMAGE_PLACEHOLDER.to_string(),
                };
            }
        }
        _ => {}
    }
    if let Some(harness) = entry.harness.as_mut() {
        harness.turn_scoped_images = false;
    }
}

/// Puts the placeholder in place of an output's images.
pub(crate) fn omit_output_images(output: &mut ToolOutput) {
    replace_blocks(
        output,
        |block| matches!(block, ToolOutputBlock::Image { .. }),
        TURN_SCOPED_IMAGE_PLACEHOLDER,
    );
}

/// Strip image content from messages and tool outputs when the model does not support images.
/// When `input_modalities` contains `InputModality::Image`, no stripping is performed.
pub(crate) fn strip_images_when_unsupported(
    input_modalities: &[InputModality],
    items: &mut [ConversationEntry],
) {
    if input_modalities.contains(&InputModality::Image) {
        return;
    }

    for entry in items.iter_mut() {
        replace_message_media(
            entry,
            |block| matches!(block, EntryContent::Image { .. }),
            UnsupportedMedia::IMAGE,
        );
        replace_output_media(
            entry,
            |block| matches!(block, ToolOutputBlock::Image { .. }),
            UnsupportedMedia::IMAGE,
        );
        clear_generated_image(entry);
    }
}

/// A generated image's result is dropped; its call stays.
fn clear_generated_image(entry: &mut ConversationEntry) {
    let EntryBody::HostedTool(hosted) = &mut entry.body else {
        return;
    };
    if hosted.kind != HostedToolKind::ImageGeneration {
        return;
    }
    crate::responses_records::clear_generated_image_result(&mut hosted.record);
}

/// Strip audio content from messages and tool outputs when the model does not support audio.
/// When `input_modalities` contains `InputModality::Audio`, no stripping is performed.
pub(crate) fn strip_audio_when_unsupported(
    input_modalities: &[InputModality],
    items: &mut [ConversationEntry],
) {
    if input_modalities.contains(&InputModality::Audio) {
        return;
    }

    for entry in items.iter_mut() {
        replace_message_media(
            entry,
            |block| matches!(block, EntryContent::Audio { .. }),
            UnsupportedMedia::AUDIO,
        );
        replace_output_media(
            entry,
            |block| matches!(block, ToolOutputBlock::Audio { .. }),
            UnsupportedMedia::AUDIO,
        );
    }
}
