//! JT's stored form of one model-history item.
//!
//! Entries keep the content in provider-neutral blocks. Anything only one provider can read is
//! kept as [`ProviderState`] and belongs to the model named by the entry's [`EntryOrigin`].

use codex_protocol::items::HookPromptItem;
use codex_protocol::items::parse_hook_prompt_fragment;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::ExecutedToolCall;
use codex_protocol::models::ImageDetail;
use codex_protocol::models::MessagePhase;
use codex_protocol::openai_models::ReasoningEffort;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use serde_with::serde_as;
use ts_rs::TS;

use crate::CodexHarnessMetadata;

mod responses;

pub use codex_protocol::conversation::EntryOrigin;
pub use codex_protocol::conversation::EntryRuntime;
pub use codex_protocol::models::RESPONSES_API;
pub use codex_protocol::tool_call::ProviderState;
pub use codex_protocol::tool_call::ToolCallEntry;
pub use codex_protocol::tool_call::ToolKind;
pub use codex_protocol::tool_call::ToolOutput;
pub use codex_protocol::tool_call::ToolOutputBlock;
pub use codex_protocol::tool_call::ToolResultEntry;
pub use responses::EntryConversionError;
pub use responses::tool_call_item;
pub use responses::tool_result_item;

/// One model-history item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ConversationEntry {
    /// The provider's id for the item, unchanged, so ids derived from it stay stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub origin: EntryOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ItemMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<CodexHarnessMetadata>,
    pub body: EntryBody,
}

/// An item to record: an entry before the session stamps the origin it is recorded under.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntry {
    pub id: Option<String>,
    pub metadata: Option<ItemMetadata>,
    pub harness: Option<CodexHarnessMetadata>,
    pub body: EntryBody,
}

impl NewEntry {
    pub fn new(body: EntryBody) -> Self {
        Self {
            id: None,
            metadata: None,
            harness: None,
            body,
        }
    }

    /// The turn the entry was recorded in, when stamped.
    pub fn turn_id(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.turn_id.as_deref())
            .filter(|turn_id| !turn_id.is_empty())
    }

    /// Stamps the turn the entry is recorded in, unless it has one. Requests and settings carry
    /// no turn.
    pub fn set_turn_id_if_missing(&mut self, turn_id: &str) {
        if turn_id.is_empty()
            || self.turn_id().is_some()
            || matches!(self.body, EntryBody::Configuration(_))
        {
            return;
        }
        self.metadata.get_or_insert_default().turn_id = Some(turn_id.to_string());
    }

    /// Stamps when JT created the entry, unless it has a time: user messages, context, agent
    /// messages and tool results.
    pub fn set_create_time_if_missing(&mut self, create_time: serde_json::Number) {
        let stamped = match &self.body {
            EntryBody::Message(MessageEntry { role, .. }) => *role == MessageRole::User,
            EntryBody::AgentMessage(message) => message.carried_as_message.is_none(),
            EntryBody::Context(_) | EntryBody::ToolResult(_) => true,
            _ => false,
        };
        if stamped {
            self.metadata
                .get_or_insert_default()
                .create_time
                .get_or_insert(create_time);
        }
    }

    /// The entry recorded under `origin`.
    pub fn recorded(self, origin: EntryOrigin) -> ConversationEntry {
        let Self {
            id,
            metadata,
            harness,
            body,
        } = self;
        ConversationEntry {
            id,
            origin,
            metadata,
            harness,
            body,
        }
    }
}

impl From<EntryBody> for NewEntry {
    fn from(body: EntryBody) -> Self {
        Self::new(body)
    }
}

impl From<ConversationEntry> for NewEntry {
    fn from(entry: ConversationEntry) -> Self {
        let ConversationEntry {
            id,
            metadata,
            harness,
            body,
            ..
        } = entry;
        Self {
            id,
            metadata,
            harness,
            body,
        }
    }
}

/// An entry's parts that its content and classifications live in.
pub trait EntryParts {
    fn body(&self) -> &EntryBody;
    fn body_and_metadata_mut(&mut self) -> (&mut EntryBody, &mut Option<ItemMetadata>);
}

impl EntryParts for ConversationEntry {
    fn body(&self) -> &EntryBody {
        &self.body
    }

    fn body_and_metadata_mut(&mut self) -> (&mut EntryBody, &mut Option<ItemMetadata>) {
        (&mut self.body, &mut self.metadata)
    }
}

impl EntryParts for NewEntry {
    fn body(&self) -> &EntryBody {
        &self.body
    }

    fn body_and_metadata_mut(&mut self) -> (&mut EntryBody, &mut Option<ItemMetadata>) {
        (&mut self.body, &mut self.metadata)
    }
}

impl ConversationEntry {
    /// The turn the entry was recorded in, when it carries one.
    pub fn turn_id(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.turn_id.as_deref())
            .filter(|turn_id| !turn_id.is_empty())
    }

    /// The hook prompt a user message holds: every block one of a hook's fragments.
    pub fn hook_prompt(&self) -> Option<HookPromptItem> {
        let EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            ..
        }) = &self.body
        else {
            return None;
        };
        let fragments = content
            .iter()
            .map(|block| match block {
                EntryContent::Text { text } => parse_hook_prompt_fragment(text),
                EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
            })
            .collect::<Option<Vec<_>>>()?;
        if fragments.is_empty() {
            return None;
        }
        Some(HookPromptItem::from_fragments(
            self.id.as_deref(),
            fragments,
        ))
    }
}

/// Facts the harness keeps for one item beside its content.
#[serde_as]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ItemMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Creation time in fractional Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub create_time: Option<serde_json::Number>,
    /// Classifications aligned with the item's content blocks.
    #[serde_as(deserialize_as = "serde_with::DefaultOnError")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    #[ts(skip)]
    pub content_item_kinds: Option<Vec<ContentItemKind>>,
    // Recorded but never read back, so stored input cannot fake tool call records.
    /// Code-mode cell shared by its `exec` and later `wait` outputs.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cell_id: Option<String>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executed_tool_calls: Option<Vec<ExecutedToolCall>>,
    /// Whether the cell's call inventory was recorded without losing calls or arguments.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_calls_complete: Option<bool>,
}

/// What an entry holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryBody {
    Message(MessageEntry),
    /// Instructions and context JT gives the model.
    Context(ContextEntry),
    Thinking(ThinkingEntry),
    ToolCall(ToolCallEntry),
    ToolResult(ToolResultEntry),
    AgentMessage(AgentMessageEntry),
    /// A tool the provider ran itself.
    HostedTool(HostedToolEntry),
    Compaction(CompactionEntry),
    Configuration(ConfigurationEntry),
    /// A provider item no neutral body can hold without loss.
    Provider(ProviderState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct MessageEntry {
    pub role: MessageRole,
    pub content: Vec<EntryContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<MessagePhase>,
    /// Opaque provider state for the single text block recorded in this message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub signature: Option<ProviderState>,
}

/// The adapter gives it the role its provider uses for instructions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ContextEntry {
    pub content: Vec<EntryContent>,
}

/// A block of message content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryContent {
    Text {
        text: String,
    },
    /// An image by URL: a data URL or an attachment reference.
    Image {
        url: String,
        /// The resolution the user asked for, as a hint for adapters that support one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ImageDetail>,
    },
    Audio {
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ThinkingEntry {
    /// The model's reasoning in words: its summary, else its reasoning text.
    pub text: String,
    /// The provider's whole reasoning item, to replay it to the model that made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ProviderState>,
    /// The provider withheld the reasoning; only the signature can be replayed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

/// A message between agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct AgentMessageEntry {
    pub author: String,
    pub recipient: String,
    pub content: Vec<AgentContent>,
    /// Set when the communication travelled as an assistant message: its exact text and phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_as_message: Option<CarriedAgentMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentContent {
    Text { text: String },
    ProviderState(ProviderState),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct CarriedAgentMessage {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<MessagePhase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostedToolKind {
    WebSearch,
    ImageGeneration,
    ToolSearch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct HostedToolEntry {
    pub kind: HostedToolKind,
    /// What the tool did, in words, for models that cannot read the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub record: ProviderState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct CompactionEntry {
    /// What the compaction kept, in plain text, for models that cannot read `state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub state: ProviderState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ConfigurationEntry {
    pub reasoning_effort: ReasoningEffort,
}

#[cfg(test)]
#[path = "entry_tests.rs"]
mod tests;
