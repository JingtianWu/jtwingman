use crate::config::ManagedFeatures;
use crate::context::ContextualUserFragment;
use crate::context::ImageResizeNotice;
use crate::context::ImageResizeNoticeSource;
use crate::context::ResizedImage;
use crate::original_image_detail::can_request_original_image_detail;
use codex_context_fragments::AnnotatedContent;
use codex_context_fragments::set_annotated_content;
use codex_context_fragments::to_annotated_content;
use codex_features::Feature;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_history::entry::ToolResultEntry;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::ImageDetail;
use codex_protocol::openai_models::ModelInfo;
use codex_utils_image::ImageProcessingError;
use codex_utils_image::PromptImageMode;
use codex_utils_image::load_data_url_for_prompt;
use tracing::warn;

pub(crate) const IMAGE_PROCESSING_ERROR_PLACEHOLDER: &str =
    "image content omitted because it could not be processed";
const IMAGE_TOO_LARGE_PLACEHOLDER: &str =
    "image content omitted because it exceeded the supported size limit; use a smaller image";
const UNSUPPORTED_LOW_DETAIL_PLACEHOLDER: &str = "image content omitted because detail 'low' is not supported; use 'high', 'original', or 'auto'";
const REMOTE_IMAGE_URL_PLACEHOLDER: &str =
    "image content omitted because remote image URLs are not supported";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImagePreparationMode {
    DetailBased,
    UnifiedBudget,
}

pub(crate) fn unified_image_budget_enabled(
    features: &ManagedFeatures,
    model_info: &ModelInfo,
) -> bool {
    features.enabled(Feature::UnifiedImageBudget)
        && (model_info.use_responses_lite || can_request_original_image_detail(model_info))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageResizeNoticeMode {
    Disabled,
    Enabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreparedImageResize {
    source_width: u32,
    source_height: u32,
    prepared_width: u32,
    prepared_height: u32,
}

#[derive(Debug, thiserror::Error)]
enum ImagePreparationError {
    #[error("remote image URLs are not supported")]
    RemoteUrlUnsupported,
    #[error("image detail `low` is not supported")]
    UnsupportedLowDetail,
    #[error(transparent)]
    Processing(#[from] ImageProcessingError),
}

impl ImagePreparationError {
    fn placeholder(&self) -> &'static str {
        match self {
            ImagePreparationError::RemoteUrlUnsupported => REMOTE_IMAGE_URL_PLACEHOLDER,
            ImagePreparationError::UnsupportedLowDetail => UNSUPPORTED_LOW_DETAIL_PLACEHOLDER,
            ImagePreparationError::Processing(ImageProcessingError::ImageTooLarge { .. }) => {
                IMAGE_TOO_LARGE_PLACEHOLDER
            }
            ImagePreparationError::Processing(_) => IMAGE_PROCESSING_ERROR_PLACEHOLDER,
        }
    }
}

/// Prepares the images of entries about to be recorded: message, context and tool-result images
/// are loaded and resized for the prompt, or replaced by a placeholder; a resized image in a user
/// message or tool result is followed by a notice when enabled.
pub(crate) fn prepare_entries(
    entries: &mut Vec<NewEntry>,
    mode: ImagePreparationMode,
    resize_notice_mode: ImageResizeNoticeMode,
) {
    let mut prepared = Vec::with_capacity(entries.len());
    for mut entry in std::mem::take(entries) {
        let resize_notice = match &mut entry.body {
            EntryBody::Message(_) | EntryBody::Context(_) => {
                let user = matches!(
                    &entry.body,
                    EntryBody::Message(MessageEntry {
                        role: MessageRole::User,
                        ..
                    })
                );
                to_annotated_content(&mut entry).and_then(|mut content| {
                    let resized_images = prepare_message_content(
                        &mut content,
                        if user {
                            resize_notice_mode
                        } else {
                            ImageResizeNoticeMode::Disabled
                        },
                        mode,
                    );
                    let _ = set_annotated_content(&mut entry, content);
                    (!resized_images.is_empty()).then(|| {
                        ImageResizeNotice::new(ImageResizeNoticeSource::UserMessage, resized_images)
                    })
                })
            }
            EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function | ToolKind::Freeform,
                output: ToolOutput::Blocks(blocks),
                ..
            }) => {
                let resized_images = prepare_tool_output_content(blocks, resize_notice_mode, mode);
                (!resized_images.is_empty()).then(|| {
                    ImageResizeNotice::new(ImageResizeNoticeSource::ToolOutput, resized_images)
                })
            }
            _ => None,
        };
        prepared.push(entry);
        if let Some(resize_notice) = resize_notice {
            prepared.push(ContextualUserFragment::into(resize_notice));
        }
    }
    *entries = prepared;
}

fn prepare_message_content(
    items: &mut [AnnotatedContent],
    resize_notice_mode: ImageResizeNoticeMode,
    mode: ImagePreparationMode,
) -> Vec<ResizedImage> {
    let image_count = items
        .iter()
        .filter(|item| matches!(item.content(), EntryContent::Image { .. }))
        .count();
    let mut image_number = 0;
    let mut resized_images = Vec::new();
    for item in items {
        if let EntryContent::Image {
            url: image_url,
            detail,
        } = item.content_mut()
        {
            image_number += 1;
            match prepare_image(image_url, detail, mode) {
                Ok(Some(resize)) if resize_notice_mode == ImageResizeNoticeMode::Enabled => {
                    resized_images.push(ResizedImage {
                        image_number,
                        image_count,
                        source_width: resize.source_width,
                        source_height: resize.source_height,
                        prepared_width: resize.prepared_width,
                        prepared_height: resize.prepared_height,
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(%error, "failed to prepare message image");
                    *item = AnnotatedContent::input_text(
                        error.placeholder(),
                        ContentItemKind("images.preparation_error".to_string()),
                    );
                }
            }
        }
    }
    resized_images
}

fn prepare_tool_output_content(
    items: &mut [ToolOutputBlock],
    resize_notice_mode: ImageResizeNoticeMode,
    mode: ImagePreparationMode,
) -> Vec<ResizedImage> {
    let image_count = items
        .iter()
        .filter(|item| matches!(item, ToolOutputBlock::Image { .. }))
        .count();
    let mut image_number = 0;
    let mut resized_images = Vec::new();
    for item in items {
        if let ToolOutputBlock::Image {
            url: image_url,
            detail,
        } = item
        {
            image_number += 1;
            match prepare_image(image_url, detail, mode) {
                Ok(Some(resize)) if resize_notice_mode == ImageResizeNoticeMode::Enabled => {
                    resized_images.push(ResizedImage {
                        image_number,
                        image_count,
                        source_width: resize.source_width,
                        source_height: resize.source_height,
                        prepared_width: resize.prepared_width,
                        prepared_height: resize.prepared_height,
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(%error, "failed to prepare tool output image");
                    *item = ToolOutputBlock::Text {
                        text: error.placeholder().to_string(),
                    };
                }
            }
        }
    }
    resized_images
}

fn is_remote_image_url(image_url: &str) -> bool {
    image_url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

fn is_data_url(image_url: &str) -> bool {
    image_url
        .get(.."data:".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

fn prepare_image(
    image_url: &mut String,
    detail: &mut Option<ImageDetail>,
    mode: ImagePreparationMode,
) -> Result<Option<PreparedImageResize>, ImagePreparationError> {
    if is_remote_image_url(image_url) {
        return Err(ImagePreparationError::RemoteUrlUnsupported);
    }
    if !is_data_url(image_url) {
        return Ok(None);
    }

    let image_mode = match mode {
        ImagePreparationMode::UnifiedBudget => PromptImageMode::ORIGINAL_DETAIL,
        ImagePreparationMode::DetailBased => match detail {
            None | Some(ImageDetail::Auto | ImageDetail::High) => PromptImageMode::HIGH_DETAIL,
            Some(ImageDetail::Original) => PromptImageMode::ORIGINAL_DETAIL,
            Some(ImageDetail::Low) => return Err(ImagePreparationError::UnsupportedLowDetail),
        },
    };
    let image = load_data_url_for_prompt(image_url, image_mode)?;
    let resize = ((image.source_width, image.source_height) != (image.width, image.height))
        .then_some(PreparedImageResize {
            source_width: image.source_width,
            source_height: image.source_height,
            prepared_width: image.width,
            prepared_height: image.height,
        });
    *image_url = image.into_data_url();
    if mode == ImagePreparationMode::UnifiedBudget {
        // Preserve accurate context-window accounting while older transports still require an
        // image detail field. Responses Lite removes this compatibility hint before sending.
        *detail = Some(ImageDetail::Original);
    }
    Ok(resize)
}

#[cfg(test)]
#[path = "image_preparation_tests.rs"]
mod tests;
