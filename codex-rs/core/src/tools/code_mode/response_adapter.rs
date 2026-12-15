use codex_code_mode::ImageDetail as CodeModeImageDetail;
use codex_protocol::models::DEFAULT_IMAGE_DETAIL;
use codex_protocol::models::ImageDetail;
use codex_protocol::tool_call::ToolOutputBlock;

trait IntoProtocol<T> {
    fn into_protocol(self) -> T;
}

pub(super) fn into_tool_output_blocks(
    items: Vec<codex_code_mode::OutputContentItem>,
) -> Vec<ToolOutputBlock> {
    items.into_iter().map(IntoProtocol::into_protocol).collect()
}

impl IntoProtocol<ImageDetail> for CodeModeImageDetail {
    fn into_protocol(self) -> ImageDetail {
        let value = self;
        match value {
            CodeModeImageDetail::Auto => ImageDetail::Auto,
            CodeModeImageDetail::Low => ImageDetail::Low,
            CodeModeImageDetail::High => ImageDetail::High,
            CodeModeImageDetail::Original => ImageDetail::Original,
        }
    }
}

impl IntoProtocol<ToolOutputBlock> for codex_code_mode::OutputContentItem {
    fn into_protocol(self) -> ToolOutputBlock {
        let value = self;
        match value {
            codex_code_mode::OutputContentItem::Text { text } => ToolOutputBlock::Text { text },
            codex_code_mode::OutputContentItem::Image { image_url, detail } => {
                ToolOutputBlock::Image {
                    url: image_url,
                    detail: detail
                        .map(IntoProtocol::into_protocol)
                        .or(Some(DEFAULT_IMAGE_DETAIL)),
                }
            }
            codex_code_mode::OutputContentItem::Audio { audio_url } => {
                ToolOutputBlock::Audio { url: audio_url }
            }
        }
    }
}
