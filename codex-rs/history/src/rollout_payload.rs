use std::borrow::Cow;

use super::CompactedItem;
use super::EventMsg;
use super::InterAgentCommunication;
use super::McpResourceOriginCheckpoint;
use super::RealtimeItem;
use super::RolloutItem;
use super::SecurityRiskScore;
use super::SessionMetaLine;
use super::TokenUsageRecord;
use super::TurnContextItem;
use super::WorldStateItem;
use super::entry::ConversationEntry;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;

/// Persisted rollout item used by core history and rollout storage.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum RolloutItemWire<'a> {
    SessionMeta {
        payload: Cow<'a, SessionMetaLine>,
    },
    Entry {
        payload: Cow<'a, ConversationEntry>,
    },
    InterAgentCommunication {
        payload: Cow<'a, InterAgentCommunication>,
    },
    InterAgentCommunicationMetadata {
        payload: InterAgentCommunicationMetadataPayload,
    },
    Compacted {
        payload: Cow<'a, CompactedItem>,
    },
    TurnContext {
        payload: Cow<'a, TurnContextItem>,
    },
    TokenUsageRecord {
        payload: Cow<'a, TokenUsageRecord>,
    },
    WorldState {
        payload: Cow<'a, WorldStateItem>,
    },
    RetainedContext {
        payload: Cow<'a, crate::RetainedContextEvent>,
    },
    SecurityRiskScore {
        payload: Cow<'a, SecurityRiskScore>,
    },
    EventMsg {
        payload: Cow<'a, EventMsg>,
    },
    RealtimeItem {
        payload: Cow<'a, RealtimeItem>,
    },
    VoiceCheckpoint {
        payload: Cow<'a, crate::VoiceCheckpoint>,
    },
}

impl<'a> From<&'a RolloutItem> for RolloutItemWire<'a> {
    fn from(item: &'a RolloutItem) -> Self {
        match item {
            RolloutItem::SessionMeta(payload) => Self::SessionMeta {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::Entry(entry) => Self::Entry {
                payload: Cow::Borrowed(entry),
            },
            RolloutItem::InterAgentCommunication(payload) => Self::InterAgentCommunication {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::InterAgentCommunicationMetadata { trigger_turn } => {
                Self::InterAgentCommunicationMetadata {
                    payload: InterAgentCommunicationMetadataPayload {
                        trigger_turn: *trigger_turn,
                    },
                }
            }
            RolloutItem::Compacted(payload) => Self::Compacted {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::TurnContext(payload) => Self::TurnContext {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::TokenUsageRecord(payload) => Self::TokenUsageRecord {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::WorldState(payload) => Self::WorldState {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::RetainedContext(payload) => Self::RetainedContext {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::SecurityRiskScore(payload) => Self::SecurityRiskScore {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::EventMsg(payload) => Self::EventMsg {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::RealtimeItem(payload) => Self::RealtimeItem {
                payload: Cow::Borrowed(payload),
            },
            RolloutItem::VoiceCheckpoint(payload) => Self::VoiceCheckpoint {
                payload: Cow::Borrowed(payload),
            },
        }
    }
}

impl TryFrom<RolloutItemWire<'_>> for RolloutItem {
    type Error = String;

    fn try_from(item: RolloutItemWire<'_>) -> Result<Self, Self::Error> {
        Ok(match item {
            RolloutItemWire::SessionMeta { payload } => Self::SessionMeta(payload.into_owned()),
            RolloutItemWire::Entry { payload } => Self::Entry(payload.into_owned()),
            RolloutItemWire::InterAgentCommunication { payload } => {
                Self::InterAgentCommunication(payload.into_owned())
            }
            RolloutItemWire::InterAgentCommunicationMetadata { payload } => {
                Self::InterAgentCommunicationMetadata {
                    trigger_turn: payload.trigger_turn,
                }
            }
            RolloutItemWire::Compacted { payload } => Self::Compacted(payload.into_owned()),
            RolloutItemWire::TurnContext { payload } => Self::TurnContext(payload.into_owned()),
            RolloutItemWire::TokenUsageRecord { payload } => {
                Self::TokenUsageRecord(payload.into_owned())
            }
            RolloutItemWire::WorldState { payload } => Self::WorldState(payload.into_owned()),
            RolloutItemWire::RetainedContext { payload } => {
                Self::RetainedContext(payload.into_owned())
            }
            RolloutItemWire::SecurityRiskScore { payload } => {
                Self::SecurityRiskScore(payload.into_owned())
            }
            RolloutItemWire::EventMsg { payload } => Self::EventMsg(payload.into_owned()),
            RolloutItemWire::RealtimeItem { payload } => Self::RealtimeItem(payload.into_owned()),
            RolloutItemWire::VoiceCheckpoint { payload } => {
                Self::VoiceCheckpoint(payload.into_owned())
            }
        })
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(super) struct InterAgentCommunicationMetadataPayload {
    trigger_turn: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(super) struct CompactedItemWire<'a> {
    message: Cow<'a, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacement_entries: Option<Vec<Cow<'a, ConversationEntry>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained_context: Option<Cow<'a, crate::RetainedContext>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_resource_origins: Option<Cow<'a, McpResourceOriginCheckpoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_window_id: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_window_id: Option<Cow<'a, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_id: Option<Cow<'a, str>>,
    #[serde(default)]
    latest_token_usage_record: Option<Cow<'a, TokenUsageRecord>>,
}

impl<'a> From<&'a CompactedItem> for CompactedItemWire<'a> {
    fn from(item: &'a CompactedItem) -> Self {
        Self {
            message: Cow::Borrowed(&item.message),
            replacement_entries: item
                .replacement_history
                .as_ref()
                .map(|entries| entries.iter().map(Cow::Borrowed).collect()),
            retained_context: item.retained_context.as_ref().map(Cow::Borrowed),
            mcp_resource_origins: item.mcp_resource_origins.as_ref().map(Cow::Borrowed),
            window_number: item.window_number,
            first_window_id: item.first_window_id.as_deref().map(Cow::Borrowed),
            previous_window_id: item.previous_window_id.as_deref().map(Cow::Borrowed),
            window_id: item.window_id.as_deref().map(Cow::Borrowed),
            latest_token_usage_record: item.latest_token_usage_record.as_ref().map(Cow::Borrowed),
        }
    }
}

impl TryFrom<CompactedItemWire<'_>> for CompactedItem {
    type Error = String;

    fn try_from(item: CompactedItemWire<'_>) -> Result<Self, Self::Error> {
        let replacement_history = item
            .replacement_entries
            .map(|entries| entries.into_iter().map(Cow::into_owned).collect());

        Ok(Self {
            message: item.message.into_owned(),
            replacement_history,
            retained_context: item.retained_context.map(Cow::into_owned),
            mcp_resource_origins: item.mcp_resource_origins.map(Cow::into_owned),
            window_number: item.window_number,
            first_window_id: item.first_window_id.map(Cow::into_owned),
            previous_window_id: item.previous_window_id.map(Cow::into_owned),
            window_id: item.window_id.map(Cow::into_owned),
            latest_token_usage_record: item.latest_token_usage_record.map(Cow::into_owned),
        })
    }
}
