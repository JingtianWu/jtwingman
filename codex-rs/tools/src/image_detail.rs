use codex_protocol::models::DEFAULT_IMAGE_DETAIL;
use codex_protocol::models::ImageDetail;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::tool_call::ToolOutputBlock;

pub fn can_request_original_image_detail(model_info: &ModelInfo) -> bool {
    model_info.supports_image_detail_original
}

pub fn normalize_output_image_detail(
    model_info: &ModelInfo,
    detail: Option<ImageDetail>,
) -> Option<ImageDetail> {
    match detail {
        Some(ImageDetail::Original) if can_request_original_image_detail(model_info) => {
            Some(ImageDetail::Original)
        }
        Some(ImageDetail::Original) | None => None,
        Some(ImageDetail::Auto | ImageDetail::Low | ImageDetail::High) => detail,
    }
}

pub fn sanitize_original_image_detail(
    can_request_original_image_detail: bool,
    blocks: &mut [ToolOutputBlock],
) {
    if can_request_original_image_detail {
        return;
    }

    for block in blocks {
        if let ToolOutputBlock::Image { detail, .. } = block
            && matches!(detail, Some(ImageDetail::Original))
        {
            *detail = Some(DEFAULT_IMAGE_DETAIL);
        }
    }
}

#[cfg(test)]
#[path = "image_detail_tests.rs"]
mod tests;
