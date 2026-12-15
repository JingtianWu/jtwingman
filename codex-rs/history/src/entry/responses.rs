//! The mapping between entries and OpenAI Responses items.
//!
//! It is lossless except for two Responses labels JT does not keep: tool-call statuses (stored
//! calls are finished, so they go back as `completed`) and a message's text kind (a user or
//! assistant message's text goes back in its role's kind).

use codex_protocol::models::ENCRYPTED_CONTENT_STATE;
use codex_protocol::responses_tools::loadable_tools_from_responses;
use codex_protocol::responses_tools::loadable_tools_to_responses;
use codex_protocol::tool_spec::LoadableToolSpec;
use std::fmt;

use codex_protocol::ResponseItemId;
use codex_protocol::models::AgentMessageInputContent;
use codex_protocol::models::ConfigurationReasoning;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::web_search_action_detail;
use codex_protocol::protocol::InterAgentCommunication;

use super::AgentContent;
use super::AgentMessageEntry;
use super::CarriedAgentMessage;
use super::CompactionEntry;
use super::ConfigurationEntry;
use super::ContextEntry;
use super::ConversationEntry;
use super::EntryBody;
use super::EntryContent;
use super::EntryOrigin;
use super::HostedToolEntry;
use super::HostedToolKind;
use super::ItemMetadata;
use super::MessageEntry;
use super::MessageRole;
use super::ProviderState;
use super::ThinkingEntry;
use super::ToolCallEntry;
use super::ToolKind;
use super::ToolOutput;
use super::ToolResultEntry;
use crate::ResponseItemEnvelope;

/// A whole Responses item, without its id and metadata, which the entry holds.
const RESPONSE_ITEM: &str = "response_item";
const ENCRYPTED_FUNCTION_ARGUMENTS: &str = "encrypted_function_arguments";
const TOOL_SEARCH_TOOL: &str = "tool_search";
/// The status a stored, finished tool call goes back with.
const COMPLETED: &str = "completed";
const CLIENT_EXECUTION: &str = "client";

/// A stored entry that does not describe a valid Responses item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryConversionError(String);

impl fmt::Display for EntryConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for EntryConversionError {}

fn json_error(error: serde_json::Error) -> EntryConversionError {
    EntryConversionError(error.to_string())
}

impl From<InternalChatMessageMetadataPassthrough> for ItemMetadata {
    fn from(metadata: InternalChatMessageMetadataPassthrough) -> Self {
        let InternalChatMessageMetadataPassthrough {
            turn_id,
            create_time,
            content_item_kinds,
            cell_id,
            executed_tool_calls,
            tool_calls_complete,
        } = metadata;
        Self {
            turn_id,
            create_time,
            content_item_kinds,
            cell_id,
            executed_tool_calls,
            tool_calls_complete,
        }
    }
}

impl From<ItemMetadata> for InternalChatMessageMetadataPassthrough {
    fn from(metadata: ItemMetadata) -> Self {
        let ItemMetadata {
            turn_id,
            create_time,
            content_item_kinds,
            cell_id,
            executed_tool_calls,
            tool_calls_complete,
        } = metadata;
        Self {
            turn_id,
            create_time,
            content_item_kinds,
            cell_id,
            executed_tool_calls,
            tool_calls_complete,
        }
    }
}

fn record(item: &ResponseItem) -> Result<ProviderState, EntryConversionError> {
    Ok(ProviderState {
        kind: RESPONSE_ITEM.to_string(),
        data: serde_json::to_string(item).map_err(json_error)?,
    })
}

fn item_from_record(state: &ProviderState) -> Result<ResponseItem, EntryConversionError> {
    if state.kind != RESPONSE_ITEM {
        return Err(EntryConversionError(format!(
            "provider state `{}` is not a Responses item",
            state.kind
        )));
    }
    serde_json::from_str(&state.data).map_err(json_error)
}

fn encrypted(data: String) -> ProviderState {
    ProviderState {
        kind: ENCRYPTED_CONTENT_STATE.to_string(),
        data,
    }
}

fn data_of_kind(state: ProviderState, kind: &str) -> Result<String, EntryConversionError> {
    if state.kind == kind {
        Ok(state.data)
    } else {
        Err(EntryConversionError(format!(
            "expected provider state `{kind}`, found `{}`",
            state.kind
        )))
    }
}

fn input_content(content: &[ContentItem]) -> Option<Vec<EntryContent>> {
    content
        .iter()
        .map(|item| match item {
            ContentItem::InputText { text } => Some(EntryContent::Text { text: text.clone() }),
            ContentItem::InputImage { image_url, detail } => Some(EntryContent::Image {
                url: image_url.clone(),
                detail: *detail,
            }),
            ContentItem::InputAudio { audio_url } => Some(EntryContent::Audio {
                url: audio_url.clone(),
            }),
            ContentItem::OutputText { .. } => None,
        })
        .collect()
}

/// A user or assistant message's blocks: its text whatever its Responses kind, images, audio.
fn message_content(content: &[ContentItem]) -> Vec<EntryContent> {
    content
        .iter()
        .map(|item| match item {
            ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                EntryContent::Text { text: text.clone() }
            }
            ContentItem::InputImage { image_url, detail } => EntryContent::Image {
                url: image_url.clone(),
                detail: *detail,
            },
            ContentItem::InputAudio { audio_url } => EntryContent::Audio {
                url: audio_url.clone(),
            },
        })
        .collect()
}

fn content_items(content: Vec<EntryContent>, output: bool) -> Vec<ContentItem> {
    content
        .into_iter()
        .map(|block| match block {
            EntryContent::Text { text } if output => ContentItem::OutputText { text },
            EntryContent::Text { text } => ContentItem::InputText { text },
            EntryContent::Image { url, detail } => ContentItem::InputImage {
                image_url: url,
                detail,
            },
            EntryContent::Audio { url } => ContentItem::InputAudio { audio_url: url },
        })
        .collect()
}

/// A message's body, or `None` when its role has no neutral form.
fn message_body(
    role: &str,
    content: &[ContentItem],
    phase: &Option<codex_protocol::models::MessagePhase>,
) -> Option<EntryBody> {
    match role {
        "assistant" => {
            if let Some(communication) = InterAgentCommunication::from_message_content(content)
                && let [ContentItem::OutputText { text } | ContentItem::InputText { text }] =
                    content
            {
                return Some(EntryBody::AgentMessage(AgentMessageEntry {
                    author: communication.author.to_string(),
                    recipient: communication.recipient.to_string(),
                    content: vec![match communication.encrypted_content {
                        Some(data) => AgentContent::ProviderState(encrypted(data)),
                        None => AgentContent::Text {
                            text: communication.content,
                        },
                    }],
                    carried_as_message: Some(CarriedAgentMessage {
                        text: text.clone(),
                        phase: phase.clone(),
                    }),
                }));
            }
            Some(EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                content: message_content(content),
                phase: phase.clone(),
                signature: None,
            }))
        }
        "user" => Some(EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content: message_content(content),
            phase: phase.clone(),
            signature: None,
        })),
        "developer" if phase.is_none() => Some(EntryBody::Context(ContextEntry {
            content: input_content(content)?,
        })),
        _ => None,
    }
}

fn tool_output(payload: FunctionCallOutputPayload) -> ToolOutput {
    payload.body.into()
}

fn output_payload(
    output: ToolOutput,
    success: Option<bool>,
) -> Result<FunctionCallOutputPayload, EntryConversionError> {
    Ok(FunctionCallOutputPayload {
        body: output.try_into().map_err(EntryConversionError)?,
        success,
    })
}

/// A hosted tool's body; the item must already be without its id and metadata.
fn hosted_tool(
    kind: HostedToolKind,
    summary: Option<String>,
    item: &ResponseItem,
) -> Result<EntryBody, EntryConversionError> {
    Ok(EntryBody::HostedTool(HostedToolEntry {
        kind,
        summary,
        record: record(item)?,
    }))
}

impl ConversationEntry {
    /// Whether the entry holds a Responses request's tool set, which belongs to one request.
    pub fn is_responses_tool_set(&self) -> bool {
        matches!(
            &self.body,
            EntryBody::Provider(record)
                if matches!(item_from_record(record), Ok(ResponseItem::AdditionalTools { .. }))
        )
    }

    /// A Responses item recorded without an origin; an item without content has none.
    pub fn from_unrecorded_response_item(
        item: impl Into<ResponseItemEnvelope>,
    ) -> Result<Self, String> {
        Self::from_response_item(item.into(), EntryOrigin::unrecorded_responses())
            .map_err(|err| err.to_string())?
            .ok_or_else(|| "a stored Responses item without content has no entry".to_string())
    }

    /// The Responses item this entry holds, for code that still reads Responses items.
    pub fn to_response_item(&self) -> Result<ResponseItemEnvelope, EntryConversionError> {
        self.clone().into_response_item()
    }

    /// Converts a Responses item recorded under `origin`. `Other`, which carries nothing, and the
    /// compaction trigger, a request control, have no entry.
    pub fn from_response_item(
        envelope: ResponseItemEnvelope,
        origin: EntryOrigin,
    ) -> Result<Option<Self>, EntryConversionError> {
        let ResponseItemEnvelope {
            mut item,
            metadata: harness,
        } = envelope;
        let id = item.id().map(|id| id.as_str().to_string());
        item.set_id(None);
        let metadata = take_passthrough(&mut item).map(ItemMetadata::from);
        let body = match item {
            // `Other` carries nothing, and the compaction trigger is a request control.
            ResponseItem::Other | ResponseItem::CompactionTrigger {} => return Ok(None),
            ResponseItem::Message {
                ref role,
                ref content,
                ref phase,
                ..
            } => match message_body(role, content, phase) {
                Some(body) => body,
                None => EntryBody::Provider(record(&item)?),
            },
            ResponseItem::AgentMessage {
                author,
                recipient,
                content,
                ..
            } => EntryBody::AgentMessage(AgentMessageEntry {
                author,
                recipient,
                content: content
                    .into_iter()
                    .map(|part| match part {
                        AgentMessageInputContent::InputText { text } => AgentContent::Text { text },
                        AgentMessageInputContent::EncryptedContent { encrypted_content } => {
                            AgentContent::ProviderState(encrypted(encrypted_content))
                        }
                    })
                    .collect(),
                carried_as_message: None,
            }),
            ResponseItem::Reasoning { .. } => EntryBody::Thinking(thinking(&item)?),
            // JT offers no local shell tool.
            ResponseItem::LocalShellCall { .. } => EntryBody::Provider(record(&item)?),
            ResponseItem::FunctionCall {
                name,
                namespace,
                arguments,
                encrypted_function_args,
                call_id,
                ..
            } => EntryBody::ToolCall(ToolCallEntry {
                kind: ToolKind::Function,
                call_id: Some(call_id),
                name,
                namespace,
                arguments,
                thought_signature: None,
                encrypted_arguments: encrypted_function_args
                    .map(|args| {
                        serde_json::to_string(&args).map(|data| ProviderState {
                            kind: ENCRYPTED_FUNCTION_ARGUMENTS.to_string(),
                            data,
                        })
                    })
                    .transpose()
                    .map_err(json_error)?,
            }),
            ResponseItem::ToolSearchCall { ref execution, .. } if execution != CLIENT_EXECUTION => {
                hosted_tool(HostedToolKind::ToolSearch, None, &item)?
            }
            ResponseItem::ToolSearchCall {
                call_id, arguments, ..
            } => EntryBody::ToolCall(ToolCallEntry {
                kind: ToolKind::Search,
                call_id,
                name: TOOL_SEARCH_TOOL.to_string(),
                namespace: None,
                arguments: serde_json::to_string(&arguments).map_err(json_error)?,
                encrypted_arguments: None,
                thought_signature: None,
            }),
            ResponseItem::FunctionCallOutput {
                call_id,
                name,
                namespace,
                output,
                ..
            } => EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id,
                name,
                namespace,
                success: output.success,
                output: tool_output(output),
            }),
            ResponseItem::CustomToolCall {
                call_id,
                name,
                namespace,
                input,
                ..
            } => EntryBody::ToolCall(ToolCallEntry {
                kind: ToolKind::Freeform,
                call_id: Some(call_id),
                name,
                namespace,
                arguments: input,
                encrypted_arguments: None,
                thought_signature: None,
            }),
            ResponseItem::CustomToolCallOutput {
                call_id,
                name,
                output,
                ..
            } => EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Freeform,
                call_id: Some(call_id),
                name,
                namespace: None,
                success: output.success,
                output: tool_output(output),
            }),
            ResponseItem::ToolSearchOutput { ref execution, .. }
                if execution != CLIENT_EXECUTION =>
            {
                hosted_tool(HostedToolKind::ToolSearch, None, &item)?
            }
            ResponseItem::ToolSearchOutput { call_id, tools, .. } => {
                EntryBody::ToolResult(ToolResultEntry {
                    kind: ToolKind::Search,
                    call_id,
                    name: None,
                    namespace: None,
                    // The tools it found, in JT's descriptions.
                    output: ToolOutput::Text(
                        serde_json::to_string(
                            &loadable_tools_from_responses(&tools).map_err(json_error)?,
                        )
                        .map_err(json_error)?,
                    ),
                    success: None,
                })
            }
            ResponseItem::WebSearchCall { ref action, .. } => {
                let summary = action
                    .as_ref()
                    .map(web_search_action_detail)
                    .filter(|detail| !detail.is_empty());
                hosted_tool(HostedToolKind::WebSearch, summary, &item)?
            }
            ResponseItem::ImageGenerationCall {
                ref revised_prompt, ..
            } => {
                let summary = revised_prompt.clone().filter(|prompt| !prompt.is_empty());
                hosted_tool(HostedToolKind::ImageGeneration, summary, &item)?
            }
            ResponseItem::Compaction { .. } | ResponseItem::ContextCompaction { .. } => {
                EntryBody::Compaction(CompactionEntry {
                    summary: None,
                    state: record(&item)?,
                })
            }
            ResponseItem::ConfigurationUpdate { reasoning } => {
                EntryBody::Configuration(ConfigurationEntry {
                    reasoning_effort: reasoning.effort,
                })
            }
            // A Responses request's tool set: no neutral body describes it.
            ResponseItem::AdditionalTools { .. } => EntryBody::Provider(record(&item)?),
        };
        Ok(Some(Self {
            id,
            origin,
            metadata,
            harness,
            body,
        }))
    }

    /// Converts the entry back to the Responses item it holds.
    pub fn into_response_item(self) -> Result<ResponseItemEnvelope, EntryConversionError> {
        let Self {
            id,
            origin: _,
            metadata,
            harness,
            body,
        } = self;
        let passthrough = metadata.map(InternalChatMessageMetadataPassthrough::from);
        let mut item = match body {
            EntryBody::Message(MessageEntry {
                role,
                content,
                phase,
                ..
            }) => ResponseItem::Message {
                id: None,
                role: match role {
                    MessageRole::User => "user",
                    MessageRole::Assistant => "assistant",
                }
                .to_string(),
                content: content_items(content, role == MessageRole::Assistant),
                phase,
                internal_chat_message_metadata_passthrough: None,
            },
            EntryBody::Context(ContextEntry { content }) => ResponseItem::Message {
                id: None,
                role: "developer".to_string(),
                content: content_items(content, /*output*/ false),
                phase: None,
                internal_chat_message_metadata_passthrough: None,
            },
            EntryBody::AgentMessage(AgentMessageEntry {
                carried_as_message: Some(CarriedAgentMessage { text, phase }),
                ..
            }) => ResponseItem::Message {
                id: None,
                role: "assistant".to_string(),
                content: vec![ContentItem::OutputText { text }],
                phase,
                internal_chat_message_metadata_passthrough: None,
            },
            EntryBody::AgentMessage(AgentMessageEntry {
                author,
                recipient,
                content,
                carried_as_message: None,
            }) => ResponseItem::AgentMessage {
                id: None,
                author,
                recipient,
                content: content
                    .into_iter()
                    .map(|part| {
                        Ok(match part {
                            AgentContent::Text { text } => {
                                AgentMessageInputContent::InputText { text }
                            }
                            AgentContent::ProviderState(state) => {
                                AgentMessageInputContent::EncryptedContent {
                                    encrypted_content: data_of_kind(
                                        state,
                                        ENCRYPTED_CONTENT_STATE,
                                    )?,
                                }
                            }
                        })
                    })
                    .collect::<Result<_, EntryConversionError>>()?,
                internal_chat_message_metadata_passthrough: None,
            },
            EntryBody::Thinking(ThinkingEntry { signature, .. }) => {
                let item = signature.as_ref().map(item_from_record).transpose()?;
                let Some(item @ ResponseItem::Reasoning { .. }) = item else {
                    return Err(EntryConversionError(
                        "thinking without a Responses reasoning item".to_string(),
                    ));
                };
                item
            }
            EntryBody::ToolCall(call) => tool_call_item(call)?,
            EntryBody::ToolResult(result) => tool_result_item(result)?,
            EntryBody::HostedTool(HostedToolEntry { record, .. })
            | EntryBody::Compaction(CompactionEntry { state: record, .. })
            | EntryBody::Provider(record) => item_from_record(&record)?,
            EntryBody::Configuration(ConfigurationEntry { reasoning_effort }) => {
                ResponseItem::ConfigurationUpdate {
                    reasoning: ConfigurationReasoning {
                        effort: reasoning_effort,
                    },
                }
            }
        };
        item.set_id(id.map(ResponseItemId::from_server));
        if let Some(slot) = passthrough_slot(&mut item) {
            *slot = passthrough;
        }
        Ok(ResponseItemEnvelope {
            item,
            metadata: harness,
        })
    }
}

impl super::NewEntry {
    /// Whether history retains the entry. Settings require harness provenance, and legacy raw
    /// system messages remain excluded on replay.
    pub fn is_recordable(&self) -> bool {
        match &self.body {
            EntryBody::Configuration(_) => self
                .harness
                .as_ref()
                .is_some_and(|harness| harness.harness_authored_configuration),
            EntryBody::Provider(record) => !matches!(
                item_from_record(record),
                Ok(ResponseItem::Message { role, .. }) if role == "system"
            ),
            _ => true,
        }
    }

    /// Converts a Responses item that is not recorded yet. `Other`, which carries nothing, has
    /// no entry.
    pub fn from_response_item(
        item: impl Into<ResponseItemEnvelope>,
    ) -> Result<Option<Self>, EntryConversionError> {
        Ok(
            ConversationEntry::from_response_item(
                item.into(),
                EntryOrigin::unrecorded_responses(),
            )?
            .map(Self::from),
        )
    }

    /// Gives the entry an id if it has none, prefixed by the kind of Responses item it is, as
    /// stored ids always were.
    pub fn assign_missing_id(&mut self) {
        if self.id.as_deref().is_some_and(|id| !id.is_empty()) {
            return;
        }
        let entry = self.clone().recorded(EntryOrigin::unrecorded_responses());
        self.id = new_id(entry);
    }
}

impl ConversationEntry {
    /// [`super::NewEntry::assign_missing_id`] for a stored entry.
    pub fn assign_missing_id(&mut self) {
        if self.id.as_deref().is_some_and(|id| !id.is_empty()) {
            return;
        }
        self.id = new_id(self.clone());
    }
}

/// A new id for `entry`, prefixed by its kind as the Responses item of that kind is. An entry
/// whose body is a provider's record takes its record's prefix.
fn new_id(entry: ConversationEntry) -> Option<String> {
    let prefix = match &entry.body {
        EntryBody::Message(_)
        | EntryBody::Context(_)
        | EntryBody::AgentMessage(AgentMessageEntry {
            carried_as_message: Some(_),
            ..
        }) => "msg",
        EntryBody::AgentMessage(AgentMessageEntry {
            carried_as_message: None,
            ..
        }) => "amsg",
        EntryBody::Thinking(_) => "rs",
        EntryBody::ToolCall(ToolCallEntry { kind, .. }) => match kind {
            ToolKind::Function => "fc",
            ToolKind::Freeform => "ctc",
            ToolKind::Search => "tsc",
        },
        EntryBody::ToolResult(ToolResultEntry { kind, .. }) => match kind {
            ToolKind::Function => "fco",
            ToolKind::Freeform => "ctco",
            ToolKind::Search => "tso",
        },
        EntryBody::Compaction(_) => "cmp",
        EntryBody::Configuration(_) => return None,
        EntryBody::HostedTool(HostedToolEntry { record, .. }) | EntryBody::Provider(record) => {
            item_from_record(record).ok()?.id_prefix()?
        }
    };
    Some(ResponseItemId::new(prefix).as_str().to_string())
}

/// A tool call as the Responses item that makes it.
pub fn tool_call_item(call: ToolCallEntry) -> Result<ResponseItem, EntryConversionError> {
    let ToolCallEntry {
        kind,
        call_id,
        name,
        namespace,
        arguments,
        encrypted_arguments,
        ..
    } = call;
    Ok(match kind {
        ToolKind::Function => ResponseItem::FunctionCall {
            id: None,
            name,
            namespace,
            arguments,
            encrypted_function_args: encrypted_arguments
                .map(|state| {
                    serde_json::from_str(&data_of_kind(state, ENCRYPTED_FUNCTION_ARGUMENTS)?)
                        .map_err(json_error)
                })
                .transpose()?,
            call_id: call_id.unwrap_or_default(),
            internal_chat_message_metadata_passthrough: None,
        },
        ToolKind::Freeform => ResponseItem::CustomToolCall {
            id: None,
            status: Some(COMPLETED.to_string()),
            call_id: call_id.unwrap_or_default(),
            name,
            namespace,
            input: arguments,
            internal_chat_message_metadata_passthrough: None,
        },
        ToolKind::Search => ResponseItem::ToolSearchCall {
            id: None,
            call_id,
            status: Some(COMPLETED.to_string()),
            execution: CLIENT_EXECUTION.to_string(),
            arguments: serde_json::from_str(&arguments).map_err(json_error)?,
            internal_chat_message_metadata_passthrough: None,
        },
    })
}

/// A tool's result as the Responses item that answers its call.
pub fn tool_result_item(result: ToolResultEntry) -> Result<ResponseItem, EntryConversionError> {
    let ToolResultEntry {
        kind,
        call_id,
        name,
        namespace,
        output,
        success,
    } = result;
    Ok(match kind {
        ToolKind::Function => ResponseItem::FunctionCallOutput {
            id: None,
            call_id,
            name,
            namespace,
            output: output_payload(output, success)?,
            internal_chat_message_metadata_passthrough: None,
        },
        ToolKind::Freeform => ResponseItem::CustomToolCallOutput {
            id: None,
            call_id: call_id.unwrap_or_default(),
            name,
            output: output_payload(output, success)?,
            internal_chat_message_metadata_passthrough: None,
        },
        ToolKind::Search => {
            let ToolOutput::Text(tools) = output else {
                return Err(EntryConversionError(
                    "a tool search result must be its tools as JSON text".to_string(),
                ));
            };
            ResponseItem::ToolSearchOutput {
                id: None,
                call_id,
                status: COMPLETED.to_string(),
                execution: CLIENT_EXECUTION.to_string(),
                tools: loadable_tools_to_responses(
                    &serde_json::from_str::<Vec<LoadableToolSpec>>(&tools).map_err(json_error)?,
                )
                .map_err(json_error)?,
                internal_chat_message_metadata_passthrough: None,
            }
        }
    })
}

/// A reasoning item, already without its id and metadata, as thinking: its summary, else its
/// reasoning text, each joined by blank lines, with the whole item as the signature.
fn thinking(item: &ResponseItem) -> Result<ThinkingEntry, EntryConversionError> {
    let ResponseItem::Reasoning {
        summary, content, ..
    } = item
    else {
        return Err(EntryConversionError("not a reasoning item".to_string()));
    };
    let summary = summary
        .iter()
        .map(|ReasoningItemReasoningSummary::SummaryText { text }| text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let text = if summary.is_empty() {
        content
            .iter()
            .flatten()
            .map(|part| match part {
                ReasoningItemContent::ReasoningText { text }
                | ReasoningItemContent::Text { text } => text.as_str(),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        summary
    };
    Ok(ThinkingEntry {
        text,
        signature: Some(record(item)?),
        redacted: false,
    })
}

impl ThinkingEntry {
    /// This reasoning without the provider's encrypted content, for its own model in another
    /// endpoint or session; `None` when its signature holds no Responses reasoning item.
    pub fn without_encrypted_content(&self) -> Option<Self> {
        let mut item = item_from_record(self.signature.as_ref()?).ok()?;
        let ResponseItem::Reasoning {
            encrypted_content, ..
        } = &mut item
        else {
            return None;
        };
        *encrypted_content = None;
        Some(Self {
            signature: Some(record(&item).ok()?),
            ..self.clone()
        })
    }
}

impl CarriedAgentMessage {
    /// The carried communication without its encrypted content.
    pub fn without_encrypted_content(&self) -> Self {
        let content = [ContentItem::OutputText {
            text: self.text.clone(),
        }];
        let text = InterAgentCommunication::from_message_content(&content)
            .and_then(|mut communication| {
                communication.encrypted_content = None;
                serde_json::to_string(&communication).ok()
            })
            .unwrap_or_else(|| self.text.clone());
        Self {
            text,
            phase: self.phase.clone(),
        }
    }
}

fn passthrough_slot(
    item: &mut ResponseItem,
) -> Option<&mut Option<InternalChatMessageMetadataPassthrough>> {
    match item {
        ResponseItem::Message {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::AgentMessage {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::Reasoning {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::LocalShellCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::FunctionCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::ToolSearchCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::FunctionCallOutput {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::CustomToolCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::CustomToolCallOutput {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::ToolSearchOutput {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::WebSearchCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::ImageGenerationCall {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::Compaction {
            internal_chat_message_metadata_passthrough,
            ..
        }
        | ResponseItem::ContextCompaction {
            internal_chat_message_metadata_passthrough,
            ..
        } => Some(internal_chat_message_metadata_passthrough),
        ResponseItem::AdditionalTools { .. }
        | ResponseItem::ConfigurationUpdate { .. }
        | ResponseItem::CompactionTrigger {}
        | ResponseItem::Other => None,
    }
}

fn take_passthrough(item: &mut ResponseItem) -> Option<InternalChatMessageMetadataPassthrough> {
    passthrough_slot(item).and_then(Option::take)
}

#[cfg(test)]
#[path = "responses_tests.rs"]
mod tests;
