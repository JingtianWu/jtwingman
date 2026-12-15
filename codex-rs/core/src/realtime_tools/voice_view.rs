//! What the voice model gets of a recorded item when the record holds more than it can take.
//!
//! The record keeps every attachment's full text, every page image and every tool result whole,
//! for the reasoning agent. The current voice model reads a preview: attachment text shares a
//! small budget per message, a document's pages reach it as one smaller image, and tool results
//! are cut. Live sends and replays use the same view, so they stay identical.

use codex_attachments::ATTACHMENT_CONTENT_KIND;
use codex_context_fragments::AnnotatedContent;
use codex_context_fragments::set_annotated_content;
use codex_context_fragments::to_annotated_content;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryParts;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_history::entry::ToolResultEntry;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::is_image_close_tag_text;
use codex_protocol::models::is_local_image_open_tag_text;
use codex_protocol::user_input::UserInput;
use codex_utils_image::PROMPT_IMAGE_PATCH_SIZE;
use codex_utils_image::PromptImageMode;
use codex_utils_image::PromptImageResizeLimits;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;

/// Attachment text a message gives the voice model, shared by its attachments.
const ATTACHMENT_TEXT_TOKENS: usize = 500;
/// Text of one tool result the voice model gets.
const TOOL_RESULT_TOKENS: usize = 500;
/// Pixels of the one page image of a document the voice model gets.
const PAGE_IMAGE_PIXELS: u32 = 1_000_000;

/// Marks the recorded text of each attachment so the voice view can find it.
pub(super) fn mark_attachment_texts(item: &mut impl EntryParts, attachments: &[UserInput]) {
    let texts = attachments
        .iter()
        .filter_map(|input| match input {
            UserInput::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    if texts.is_empty() {
        return;
    }
    let Some(mut parts) = to_annotated_content(item) else {
        return;
    };
    for part in &mut parts {
        if let EntryContent::Text { text } = part.content()
            && texts.contains(&text.as_str())
        {
            *part = AnnotatedContent::input_text(
                text.clone(),
                ContentItemKind(ATTACHMENT_CONTENT_KIND.to_string()),
            );
        }
    }
    let _ = set_annotated_content(item, parts);
}

pub(super) fn voice_view<E: EntryParts + Clone>(item: &E) -> E {
    let mut item = item.clone();
    match item.body_and_metadata_mut().0 {
        EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            ..
        }) => preview_attachments(&mut item),
        EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function | ToolKind::Freeform,
            output,
            ..
        }) => cut_tool_output(output),
        // Its sentences follow as JT's answer; the drawing commands are no use to voice.
        EntryBody::ToolCall(call) if call.name == codex_sketch::TOOL_NAME => {
            call.arguments = "{}".to_string();
        }
        _ => {}
    }
    item
}

fn is_attachment_text(part: &AnnotatedContent) -> bool {
    part.kind().0 == ATTACHMENT_CONTENT_KIND && matches!(part.content(), EntryContent::Text { .. })
}

fn text_of(part: &AnnotatedContent) -> Option<&str> {
    match part.content() {
        EntryContent::Text { text } => Some(text),
        _ => None,
    }
}

fn label_path(label: &str) -> Option<PathBuf> {
    if !is_local_image_open_tag_text(label) {
        return None;
    }
    let start = label.find(" path=\"")? + " path=\"".len();
    let end = label.rfind("\">")?;
    (start <= end).then(|| PathBuf::from(&label[start..end]))
}

fn preview_attachments(item: &mut impl EntryParts) {
    let has_attachments = item
        .body_and_metadata_mut()
        .1
        .as_ref()
        .is_some_and(|metadata| {
            metadata
                .content_item_kinds
                .as_ref()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind.0 == ATTACHMENT_CONTENT_KIND))
        });
    if !has_attachments {
        return;
    }
    let Some(mut parts) = to_annotated_content(item) else {
        return;
    };
    let indexes = (0..parts.len())
        .filter(|&index| is_attachment_text(&parts[index]))
        .collect::<Vec<_>>();
    let texts = indexes
        .iter()
        .filter_map(|&index| text_of(&parts[index]))
        .collect::<Vec<_>>();
    let shortened = codex_attachments::shorten_attachment_texts(
        &texts,
        codex_utils_string::approx_bytes_for_tokens(ATTACHMENT_TEXT_TOKENS),
    );
    // Folders of the attachments whose pages were given as images.
    let folders = texts
        .iter()
        .filter_map(|text| {
            codex_attachments::block_path(text)?
                .parent()
                .map(Path::to_path_buf)
        })
        .collect::<Vec<_>>();
    for (&index, text) in indexes.iter().zip(shortened) {
        parts[index] = AnnotatedContent::input_text(
            text,
            ContentItemKind(ATTACHMENT_CONTENT_KIND.to_string()),
        );
    }
    let _ = set_annotated_content(item, keep_first_page_images(parts, &folders));
}

/// Keeps one smaller page image per document and names the pages left out.
fn keep_first_page_images(
    parts: Vec<AnnotatedContent>,
    folders: &[PathBuf],
) -> Vec<AnnotatedContent> {
    let mut kept = Vec::with_capacity(parts.len());
    let mut first_page_end = HashMap::new();
    let mut left_out: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut parts = parts.into_iter().peekable();
    while let Some(part) = parts.next() {
        let page = text_of(&part).and_then(label_path).filter(|path| {
            path.parent()
                .is_some_and(|folder| folders.iter().any(|f| f == folder))
        });
        let Some(path) = page else {
            kept.push(part);
            continue;
        };
        let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let image = parts.next_if(|next| matches!(next.content(), EntryContent::Image { .. }));
        let close = parts.next_if(|next| text_of(next).is_some_and(is_image_close_tag_text));
        if first_page_end.contains_key(&folder) {
            left_out.entry(folder).or_default().push(path);
            continue;
        }
        kept.push(part);
        if let Some(mut image) = image {
            if let EntryContent::Image { url, .. } = image.content_mut() {
                fit_page_image(url);
            }
            kept.push(image);
        }
        kept.extend(close);
        first_page_end.insert(folder, kept.len());
    }
    let mut notes = first_page_end
        .into_iter()
        .filter_map(|(folder, end)| {
            let paths = left_out.remove(&folder)?;
            let paths = paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Some((end, format!("[Page images left out here: {paths}]")))
        })
        .collect::<Vec<_>>();
    notes.sort_by_key(|(end, _)| std::cmp::Reverse(*end));
    for (end, note) in notes {
        kept.insert(
            end,
            AnnotatedContent::input_text(
                note,
                ContentItemKind(ATTACHMENT_CONTENT_KIND.to_string()),
            ),
        );
    }
    kept
}

fn fit_page_image(image_url: &mut String) {
    let patch_pixels = PROMPT_IMAGE_PATCH_SIZE * PROMPT_IMAGE_PATCH_SIZE;
    let mode = PromptImageMode::ResizeWithLimits(PromptImageResizeLimits {
        max_dimension: codex_utils_image::MAX_DIMENSION,
        max_patches: (PAGE_IMAGE_PIXELS / patch_pixels) as usize,
    });
    if let Ok(image) = codex_utils_image::load_data_url_for_prompt(image_url, mode) {
        *image_url = image.into_data_url();
    }
}

fn cut_tool_output(output: &mut ToolOutput) {
    let cut = |text: &str| {
        crate::realtime_context::truncate_realtime_text_to_token_budget(text, TOOL_RESULT_TOKENS)
    };
    match output {
        ToolOutput::Text(text) => *text = cut(text),
        ToolOutput::Blocks(blocks) => {
            // The voice model receives a result's text as one string; cut it as one.
            let text = blocks
                .iter()
                .filter_map(|block| match block {
                    ToolOutputBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut text = Some(cut(&text));
            blocks.retain_mut(|block| match block {
                ToolOutputBlock::Text { text: part } => match text.take() {
                    Some(text) => {
                        *part = text;
                        true
                    }
                    None => false,
                },
                _ => true,
            });
        }
    }
}

#[cfg(test)]
#[path = "voice_view_tests.rs"]
mod tests;
