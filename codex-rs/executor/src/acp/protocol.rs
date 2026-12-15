//! The Agent Client Protocol messages JT sends and reads, as their JSON is defined. Anything an
//! agent sends that JT does not read is kept as JSON rather than refused.

use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

/// The protocol version JT speaks.
pub const PROTOCOL_VERSION: u16 = 1;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const AUTHENTICATE: &str = "authenticate";
pub(crate) const SESSION_NEW: &str = "session/new";
pub(crate) const SESSION_LOAD: &str = "session/load";
pub(crate) const SESSION_RESUME: &str = "session/resume";
pub(crate) const SESSION_PROMPT: &str = "session/prompt";
pub(crate) const SESSION_CANCEL: &str = "session/cancel";
pub(crate) const SESSION_SET_MODE: &str = "session/set_mode";
pub(crate) const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
pub(crate) const SESSION_UPDATE: &str = "session/update";
pub(crate) const SESSION_REQUEST_PERMISSION: &str = "session/request_permission";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Implementation {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InitializeRequest {
    pub(crate) protocol_version: u16,
    pub(crate) client_capabilities: Value,
    pub(crate) client_info: Implementation,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub session_capabilities: SessionCapabilities,
}

/// What the agent can do with sessions beyond starting them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCapabilities {
    /// Present when the agent takes up an earlier session without replaying its history.
    #[serde(default)]
    pub resume: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethod {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResponse {
    #[serde(default)]
    pub protocol_version: Option<u16>,
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
    #[serde(default)]
    pub auth_methods: Vec<AuthMethod>,
    #[serde(default)]
    pub agent_info: Option<Implementation>,
    /// Extensions the agent advertises, such as its goal control.
    #[serde(default, rename = "_meta")]
    pub meta: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewSessionRequest {
    pub(crate) cwd: PathBuf,
    pub(crate) mcp_servers: Vec<Value>,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<Map<String, Value>>,
}

/// Takes up an earlier session: `session/resume`, or `session/load`, which also replays its
/// history.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExistingSessionRequest {
    pub(crate) session_id: SessionId,
    pub(crate) cwd: PathBuf,
    pub(crate) mcp_servers: Vec<Value>,
}

/// A session setting the agent offers.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOption {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub current_value: Option<Value>,
    /// A select's choices, alone or in groups.
    #[serde(default)]
    pub options: Vec<Value>,
}

impl SessionConfigOption {
    /// A select's values with the kind each one's `_meta` names, groups flattened.
    pub fn choices(&self) -> Vec<(String, Option<String>)> {
        fn choice(value: &Value) -> Option<(String, Option<String>)> {
            let kind = value
                .pointer("/_meta/kind")
                .and_then(Value::as_str)
                .map(str::to_string);
            Some((value.get("value")?.as_str()?.to_string(), kind))
        }
        self.options
            .iter()
            .flat_map(
                |entry| match entry.get("options").and_then(Value::as_array) {
                    Some(group) => group.iter().filter_map(choice).collect::<Vec<_>>(),
                    None => choice(entry).into_iter().collect(),
                },
            )
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
    pub session_id: SessionId,
    #[serde(default)]
    pub config_options: Option<Vec<SessionConfigOption>>,
}

/// The reply to `session/resume` or `session/load`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingSessionResponse {
    #[serde(default)]
    pub config_options: Option<Vec<SessionConfigOption>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSessionConfigOptionResponse {
    pub config_options: Vec<SessionConfigOption>,
}

/// A block of prompt content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        data: String,
        mime_type: String,
    },
    ResourceLink {
        name: String,
        uri: String,
    },
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PromptRequest {
    pub(crate) session_id: SessionId,
    pub(crate) prompt: Vec<ContentBlock>,
}

/// Why a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResponse {
    pub stop_reason: StopReason,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionScoped {
    pub(crate) session_id: SessionId,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetSessionModeRequest {
    pub(crate) session_id: SessionId,
    pub(crate) mode_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetSessionConfigOptionRequest {
    pub(crate) session_id: SessionId,
    pub(crate) config_id: String,
    pub(crate) value: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthenticateRequest {
    pub(crate) method_id: String,
}

/// A tool call the agent reports or asks about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub tool_call_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    /// The tool's input as the agent reports it, such as the command it runs.
    #[serde(default)]
    pub raw_input: Option<Value>,
    /// What the call produced, as the agent shows it: text, images and the like.
    #[serde(default)]
    pub content: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub content: String,
    #[serde(default)]
    pub status: Option<String>,
}

/// Something the agent reports about a session.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUpdate {
    /// Text of the agent's reply; `None` for content that is not text.
    AgentMessage(Option<String>),
    AgentThought(Option<String>),
    UserMessage(Option<String>),
    ToolCall(ToolCallInfo),
    ToolCallUpdate(ToolCallInfo),
    Plan(Vec<PlanEntry>),
    SessionInfo {
        title: Option<String>,
        meta: Option<Map<String, Value>>,
    },
    /// Any other report, as sent.
    Other {
        kind: String,
        raw: Value,
    },
}

/// The goal an agent with native goal control reports in a session's metadata (`_meta.goal`);
/// `null` there means it has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalSnapshot {
    pub status: GoalSnapshotStatus,
    #[serde(default)]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub tokens_used: Option<i64>,
    #[serde(default)]
    pub time_used_seconds: Option<i64>,
    /// Unix milliseconds.
    #[serde(default)]
    pub created_at: Option<i64>,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

/// A goal's status as the agent reports it: `limited` stands for running out of either the
/// goal's budget or the agent's usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalSnapshotStatus {
    Active,
    Paused,
    Blocked,
    Limited,
    Complete,
}

fn chunk_text(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    (content.get("type").and_then(Value::as_str) == Some("text"))
        .then(|| {
            content
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .flatten()
}

impl SessionUpdate {
    /// The goal a session report carries; none when it carries no goal, a cleared one, or one JT
    /// cannot read.
    pub fn goal(&self) -> Option<GoalSnapshot> {
        let Self::SessionInfo {
            meta: Some(meta), ..
        } = self
        else {
            return None;
        };
        serde_json::from_value(meta.get("goal")?.clone()).ok()
    }

    pub(crate) fn from_json(update: Value) -> Self {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let parsed = match kind.as_str() {
            "agent_message_chunk" => Some(Self::AgentMessage(chunk_text(&update))),
            "agent_thought_chunk" => Some(Self::AgentThought(chunk_text(&update))),
            "user_message_chunk" => Some(Self::UserMessage(chunk_text(&update))),
            "tool_call" => serde_json::from_value(update.clone())
                .ok()
                .map(Self::ToolCall),
            "tool_call_update" => serde_json::from_value(update.clone())
                .ok()
                .map(Self::ToolCallUpdate),
            "plan" => update
                .get("entries")
                .cloned()
                .and_then(|entries| serde_json::from_value(entries).ok())
                .map(Self::Plan),
            "session_info_update" => Some(Self::SessionInfo {
                title: update
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                meta: update.get("_meta").and_then(Value::as_object).cloned(),
            }),
            _ => None,
        };
        parsed.unwrap_or(Self::Other { kind, raw: update })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionNotification {
    pub session_id: SessionId,
    pub update: SessionUpdate,
    /// The id the agent gave the message a message chunk belongs to, if it gives one: chunks
    /// with the same id are one message.
    pub message_id: Option<String>,
}

impl SessionNotification {
    pub(crate) fn from_json(session_id: SessionId, update: Value) -> Self {
        let message_id = update
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::to_string);
        Self {
            session_id,
            update: SessionUpdate::from_json(update),
            message_id,
        }
    }
}

/// A choice the agent offers for a permission request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionRequest {
    pub session_id: SessionId,
    pub tool_call: ToolCallInfo,
    pub options: Vec<PermissionOption>,
}

/// JT's answer to a permission request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RequestPermissionOutcome {
    #[serde(rename_all = "camelCase")]
    Selected {
        option_id: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestPermissionResponse {
    pub outcome: RequestPermissionOutcome,
}

impl RequestPermissionResponse {
    pub fn selected(option_id: impl Into<String>) -> Self {
        Self {
            outcome: RequestPermissionOutcome::Selected {
                option_id: option_id.into(),
            },
        }
    }

    pub fn cancelled() -> Self {
        Self {
            outcome: RequestPermissionOutcome::Cancelled,
        }
    }
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
