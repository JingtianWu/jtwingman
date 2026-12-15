//! Provider-neutral conversation messages and the brain contract.
//!
//! The JSON shapes are the brain helper's wire shapes, so field names follow its camelCase form.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

mod brain;
mod json_integers;
mod transform;

pub use brain::AssistantMessageEvent;
pub use brain::Context;
pub use brain::DoneReason;
pub use brain::ErrorReason;
pub use brain::StreamOptions;
pub use brain::Tool;
pub use json_integers::quote_unsafe_integer_literals;
pub use transform::FAILED_ASSISTANT_REPLAY_TEXT;
pub use transform::ModelRef;
pub use transform::NormalizeToolCallIdFn;
pub use transform::STREAM_ERROR_FALLBACK_TEXT;
pub use transform::ThinkingReplayMode;
pub use transform::ThinkingReplayModeFn;
pub use transform::TransformHooks;
pub use transform::transform_messages;

/// Plain user or assistant text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextContent {
    pub text: String,
    /// Provider message metadata needed to replay this text, such as its item id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_signature: Option<String>,
}

/// Provider reasoning, with the opaque signature the provider needs to replay it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingContent {
    pub thinking: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
    /// The provider withheld the reasoning text; only the signature can be replayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
}

/// Base64 image data with its MIME type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
}

/// How a tool call may run relative to the other calls of its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionMode {
    Sequential,
    Parallel,
}

/// A tool call made by the assistant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    /// The provider completed this call and lets generation continue without its result.
    #[serde(default, rename = "async", skip_serializing_if = "std::ops::Not::not")]
    pub is_async: bool,
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Map<String, serde_json::Value>,
    /// Opaque signature some providers attach to a call to replay the reasoning behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<ExecutionMode>,
}

/// Which of JT's runtimes recorded an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum EntryRuntime {
    Reasoning,
    Voice,
}

/// The runtime, adapter and model in effect when an entry was recorded, with the endpoint and
/// session it was made in: the replay context its provider state belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct EntryOrigin {
    pub runtime: EntryRuntime,
    pub provider: String,
    /// The adapter's API family, such as `openai-responses`.
    pub api: String,
    pub model: String,
    /// The provider endpoint's hash (`replay_context_hash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url_hash: Option<String>,
    /// The session's hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_hash: Option<String>,
}

impl EntryOrigin {
    /// Whether provider state recorded under this origin may be sent to `reader`: the same
    /// provider, API, model, endpoint and session. A part one of them lacks matches only a
    /// reader that lacks it too.
    pub fn replays_to(&self, reader: &EntryOrigin) -> bool {
        self.same_model(reader)
            && self.base_url_hash == reader.base_url_hash
            && self.session_hash == reader.session_hash
    }

    /// Whether `reader` is the same provider, API and model.
    pub fn same_model(&self, reader: &EntryOrigin) -> bool {
        self.provider == reader.provider && self.api == reader.api && self.model == reader.model
    }
}

impl EntryOrigin {
    /// The origin of a voice transcript whose session did not name one: voice's, with provider,
    /// API and model not recorded.
    pub fn unrecorded_voice() -> Self {
        Self {
            runtime: EntryRuntime::Voice,
            provider: String::new(),
            api: String::new(),
            model: String::new(),
            base_url_hash: None,
            session_hash: None,
        }
    }
}

/// Opaque provider-owned state that must survive replay without being shown.
///
/// It is labelled with the provider, API and model that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderReplayState {
    pub v: u32,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_index: Option<u64>,
    pub provider: String,
    pub api: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_profile_hash: Option<String>,
}

/// The label form of one part of a replay context (an endpoint, a session): a short hash of the
/// trimmed value, absent when it is empty, so the value itself is never stored.
pub fn replay_context_hash(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| short_hash(value))
}

/// A fast deterministic hash over UTF-16 code units, in base 36.
pub fn short_hash(value: &str) -> String {
    let mut h1: u32 = 0xdead_beef;
    let mut h2: u32 = 0x41c6_ce57;
    for unit in value.encode_utf16() {
        let unit = u32::from(unit);
        h1 = (h1 ^ unit).wrapping_mul(2_654_435_761);
        h2 = (h2 ^ unit).wrapping_mul(1_597_334_677);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
    h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507)
        ^ (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
    format!("{}{}", base36(h2), base36(h1))
}

fn base36(mut value: u32) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(value % 36, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

/// Whether the provider reported how many tokens were read from and written to its cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum CacheTelemetry {
    Available,
    Unavailable,
}

/// The exact context size of the final provider iteration, when reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ContextUsage {
    #[serde(rename_all = "camelCase")]
    Available {
        prompt_tokens: u64,
        total_tokens: u64,
    },
    Unavailable,
}

/// Where a recorded total cost came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostOrigin {
    /// The provider billed this amount; it is authoritative.
    #[serde(rename = "provider-billed")]
    ProviderBilled,
}

/// Cost of one provider response, per token bucket.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_origin: Option<CostOrigin>,
}

/// Token and cost accounting for one provider response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_telemetry: Option<CacheTelemetry>,
    /// The part of `cache_write` kept for one hour, when reported.
    #[serde(
        default,
        rename = "cacheWrite1h",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_write_1h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    pub total_tokens: u64,
    pub cost: UsageCost,
}

/// Why an assistant reply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Stop,
    Length,
    ToolUse,
    Error,
    Aborted,
}

/// A block of user or tool-result content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InputBlock {
    Text(TextContent),
    Image(ImageContent),
}

/// A block of assistant content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AssistantBlock {
    Text(TextContent),
    Thinking(ThinkingContent),
    ToolCall(ToolCall),
}

/// User content: a plain string or blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UserContent {
    Text(String),
    Blocks(Vec<InputBlock>),
}

/// A user turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    pub content: UserContent,
    /// Unix time in milliseconds.
    pub timestamp: i64,
    /// The message carries runtime context rather than something the user wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_context_carrier: Option<bool>,
    /// Whether that context is kept in later requests; absent leaves it to the provider's policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_context_carrier_retained: Option<bool>,
}

/// An assistant turn, with the provider that produced it and how it ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    pub content: Vec<AssistantBlock>,
    pub api: String,
    pub provider: String,
    pub model: String,
    /// The model that actually answered, when it differs from the requested one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_replay: Option<ProviderReplayState>,
    /// A stable turn id when the provider has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Redacted provider and runtime diagnostics, kept as the helper reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Vec<serde_json::Value>>,
    pub usage: Usage,
    pub stop_reason: StopReason,
    /// `false` asks for another inference after a completed reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_turn: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_body: Option<String>,
    /// Unix time in milliseconds.
    pub timestamp: i64,
}

/// The result of an assistant tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: Vec<InputBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
    pub is_error: bool,
    /// Unix time in milliseconds.
    pub timestamp: i64,
}

/// Any conversation message.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase")]
pub enum Message {
    User(UserMessage),
    Assistant(AssistantMessage),
    ToolResult(ToolResultMessage),
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
