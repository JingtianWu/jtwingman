//! What a brain adapter receives and streams back.

use serde::Deserialize;
use serde::Serialize;

use super::AssistantMessage;
use super::Message;
use super::ToolCall;

/// A tool the model may call, with a JSON Schema for its parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// One request's conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
}

/// Request options every brain adapter accepts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// JSON Schema for the reply. Adapters with constrained decoding apply it; others ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<serde_json::Map<String, serde_json::Value>>,
}

/// How a successful reply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DoneReason {
    Stop,
    Length,
    ToolUse,
}

/// How a failed reply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorReason {
    Aborted,
    Error,
}

/// One event of a streamed reply.
///
/// A stream starts with `Start`, then ends with `Done` carrying the final message, or with
/// `Error` carrying the final message with an error or aborted stop reason and its message.
/// A delta's partial message may be left out; the content so far is then the deltas since the
/// last partial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantMessageEvent {
    Start {
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename_all = "camelCase")]
    TextStart {
        content_index: usize,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename_all = "camelCase")]
    TextDelta {
        content_index: usize,
        delta: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "optional_assistant_role"
        )]
        partial: Option<AssistantMessage>,
    },
    #[serde(rename_all = "camelCase")]
    TextEnd {
        content_index: usize,
        content: String,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename_all = "camelCase")]
    ThinkingStart {
        content_index: usize,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename_all = "camelCase")]
    ThinkingDelta {
        content_index: usize,
        delta: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "optional_assistant_role"
        )]
        partial: Option<AssistantMessage>,
    },
    #[serde(rename_all = "camelCase")]
    ThinkingEnd {
        content_index: usize,
        content: String,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename = "toolcall_start", rename_all = "camelCase")]
    ToolCallStart {
        content_index: usize,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    #[serde(rename = "toolcall_delta", rename_all = "camelCase")]
    ToolCallDelta {
        content_index: usize,
        delta: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "optional_assistant_role"
        )]
        partial: Option<AssistantMessage>,
    },
    #[serde(rename = "toolcall_end", rename_all = "camelCase")]
    ToolCallEnd {
        content_index: usize,
        #[serde(with = "tool_call_block")]
        tool_call: ToolCall,
        #[serde(with = "assistant_role")]
        partial: AssistantMessage,
    },
    Done {
        reason: DoneReason,
        #[serde(with = "assistant_role")]
        message: AssistantMessage,
    },
    Error {
        reason: ErrorReason,
        #[serde(with = "assistant_role")]
        error: AssistantMessage,
    },
}

/// A finished call is sent as a whole `toolCall` block, with its type.
mod tool_call_block {
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;

    use super::ToolCall;

    #[derive(Serialize)]
    #[serde(tag = "type")]
    enum BlockRef<'a> {
        #[serde(rename = "toolCall")]
        ToolCall(&'a ToolCall),
    }

    #[derive(Deserialize)]
    #[serde(tag = "type")]
    enum Block {
        #[serde(rename = "toolCall")]
        ToolCall(ToolCall),
    }

    pub(super) fn serialize<S: Serializer>(
        call: &ToolCall,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        BlockRef::ToolCall(call).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ToolCall, D::Error> {
        let Block::ToolCall(call) = Block::deserialize(deserializer)?;
        Ok(call)
    }
}

/// An assistant message sent on its own carries its `assistant` role.
mod assistant_role {
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;

    use super::AssistantMessage;

    #[derive(Serialize)]
    #[serde(tag = "role")]
    enum MessageRef<'a> {
        #[serde(rename = "assistant")]
        Assistant(&'a AssistantMessage),
    }

    #[derive(Deserialize)]
    #[serde(tag = "role")]
    pub(super) enum Owned {
        #[serde(rename = "assistant")]
        Assistant(AssistantMessage),
    }

    pub(super) fn serialize<S: Serializer>(
        message: &AssistantMessage,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        MessageRef::Assistant(message).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AssistantMessage, D::Error> {
        let Owned::Assistant(message) = Owned::deserialize(deserializer)?;
        Ok(message)
    }
}

mod optional_assistant_role {
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serializer;

    use super::AssistantMessage;
    use super::assistant_role;

    pub(super) fn serialize<S: Serializer>(
        message: &Option<AssistantMessage>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match message {
            Some(message) => assistant_role::serialize(message, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<AssistantMessage>, D::Error> {
        Ok(Option::<assistant_role::Owned>::deserialize(deserializer)?
            .map(|assistant_role::Owned::Assistant(message)| message))
    }
}
