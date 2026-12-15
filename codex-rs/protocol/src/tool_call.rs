//! JT's form of a tool call and its result: what tools take and give back, and what the
//! conversation stores.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

use crate::models::ImageDetail;

/// Opaque state only the origin's provider can read, such as encrypted reasoning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ProviderState {
    pub kind: String,
    pub data: String,
}

/// What JT's tool search is asked to find.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
pub struct SearchToolCallParams {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<usize>,
}

/// How a tool takes its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// JSON arguments.
    Function,
    /// Free text, such as a patch.
    Freeform,
    /// JT's tool search.
    Search,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ToolCallEntry {
    pub kind: ToolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// The input exactly as the model wrote it: JSON text, or free text for freeform tools.
    pub arguments: String,
    /// Encrypted arguments some models send beside the plain ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted_arguments: Option<ProviderState>,
    /// Opaque reasoning attached to the call, replayed only within its origin's context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<ProviderState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ToolResultEntry {
    pub kind: ToolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub output: ToolOutput,
    /// Whether the tool succeeded, when known; kept in memory only.
    #[serde(skip)]
    pub success: Option<bool>,
}

/// A tool's output: plain text, or blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(untagged)]
pub enum ToolOutput {
    Text(String),
    Blocks(Vec<ToolOutputBlock>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolOutputBlock {
    Text {
        text: String,
    },
    Image {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ImageDetail>,
    },
    Audio {
        url: String,
    },
    ProviderState(ProviderState),
}

impl ToolOutput {
    /// The output's text for readers that take text only: the text itself, or its non-blank text
    /// blocks joined by newlines; `None` when it has no text.
    pub fn to_text(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            Self::Blocks(blocks) => {
                let texts = blocks
                    .iter()
                    .filter_map(|block| match block {
                        ToolOutputBlock::Text { text } if !text.trim().is_empty() => {
                            Some(text.as_str())
                        }
                        ToolOutputBlock::Text { .. }
                        | ToolOutputBlock::Image { .. }
                        | ToolOutputBlock::Audio { .. }
                        | ToolOutputBlock::ProviderState(_) => None,
                    })
                    .collect::<Vec<_>>();
                (!texts.is_empty()).then(|| texts.join("\n"))
            }
        }
    }
}

impl From<crate::dynamic_tools::DynamicToolCallOutputContentItem> for ToolOutputBlock {
    fn from(item: crate::dynamic_tools::DynamicToolCallOutputContentItem) -> Self {
        use crate::dynamic_tools::DynamicToolCallOutputContentItem;
        match item {
            DynamicToolCallOutputContentItem::InputText { text } => Self::Text { text },
            DynamicToolCallOutputContentItem::InputImage { image_url } => Self::Image {
                url: image_url,
                detail: Some(crate::models::DEFAULT_IMAGE_DETAIL),
            },
            DynamicToolCallOutputContentItem::InputAudio { audio_url } => {
                Self::Audio { url: audio_url }
            }
        }
    }
}
