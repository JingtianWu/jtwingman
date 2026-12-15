//! The item the chat shows for a call to one of JT's own tools that reports no item of its own:
//! started when the call is made, before any approval, and completed with how it ended.

use std::time::Instant;

use codex_protocol::items::ToolCallItem;
use codex_protocol::items::ToolCallStatus;
use codex_protocol::items::TurnItem;
use codex_protocol::tool_call::ToolOutput;
use codex_tools::ToolName;
use codex_tools::ToolPayload;

use crate::session::session::Session;
use crate::session::turn_context::TurnContext;

/// One call's item, from its start to its end.
pub(crate) struct ToolCallRecord {
    item: ToolCallItem,
    started: Instant,
}

impl ToolCallRecord {
    pub(crate) fn new(
        call_id: &str,
        tool_name: &ToolName,
        payload: &ToolPayload,
        started: Instant,
    ) -> Self {
        Self {
            item: ToolCallItem {
                id: call_id.to_string(),
                namespace: tool_name.namespace.clone(),
                tool: tool_name.name.clone(),
                arguments: arguments(payload),
                status: ToolCallStatus::InProgress,
                result: None,
                success: None,
                error: None,
                duration: None,
            },
            started,
        }
    }

    pub(crate) async fn start(&self, session: &Session, turn: &TurnContext) {
        session
            .emit_turn_item_started(turn, &TurnItem::ToolCall(self.item.clone()))
            .await;
    }

    /// The call ran, and gave `result` when it has one.
    pub(crate) async fn finish(
        self,
        session: &Session,
        turn: &TurnContext,
        result: Option<ToolOutput>,
        success: Option<bool>,
    ) {
        let status = if success == Some(false) {
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Completed
        };
        self.end(session, turn, status, result, success, None).await;
    }

    /// The call did not run, or ended without a result: refused, failed or cut short.
    pub(crate) async fn fail(self, session: &Session, turn: &TurnContext, error: String) {
        self.end(
            session,
            turn,
            ToolCallStatus::Failed,
            None,
            Some(false),
            Some(error),
        )
        .await;
    }

    async fn end(
        mut self,
        session: &Session,
        turn: &TurnContext,
        status: ToolCallStatus,
        result: Option<ToolOutput>,
        success: Option<bool>,
        error: Option<String>,
    ) {
        self.item.status = status;
        self.item.result = result;
        self.item.success = success;
        self.item.error = error;
        self.item.duration = Some(self.started.elapsed());
        session
            .emit_turn_item_completed(turn, TurnItem::ToolCall(self.item))
            .await;
    }
}

/// The call's input as the chat shows it: JSON arguments as JSON, anything else as its text.
fn arguments(payload: &ToolPayload) -> serde_json::Value {
    match payload {
        ToolPayload::Function { arguments } => serde_json::from_str(arguments)
            .unwrap_or_else(|_| serde_json::Value::String(arguments.clone())),
        ToolPayload::ToolSearch { arguments } => {
            serde_json::to_value(arguments).unwrap_or(serde_json::Value::Null)
        }
        ToolPayload::Freeform { input } => serde_json::Value::String(input.clone()),
    }
}
