use codex_protocol::tool_call::ToolOutput as ResultOutput;
use codex_protocol::tool_call::ToolOutputBlock;
use codex_protocol::tool_call::ToolResultEntry;
use serde_json::Value as JsonValue;

use crate::ToolPayload;

/// Model-facing output contract returned by executable tool runtimes.
pub trait ToolOutput: Send {
    /// Returns a deliberately lossy diagnostic representation, before telemetry size limits.
    /// Implementations may summarize results or omit media and encrypted content. This is not
    /// the authoritative tool result; an untruncated log does not imply a complete result.
    /// The logger owns the additional configurable byte limit.
    fn log_output(&self) -> String;

    fn success_for_logging(&self) -> bool;

    /// Whether this output contains external context that should disable memory generation when
    /// `memories.disable_on_external_context` is enabled.
    fn contains_external_context(&self) -> bool {
        false
    }

    /// Overrides history's fallback token limit after tool-specific truncation.
    /// Include any serialization allowance; history uses this limit unchanged.
    fn fallback_token_limit_override(&self) -> Option<usize> {
        None
    }

    /// Whether the output's images last only for the turn of the call, as a screenshot does:
    /// the model sees them until the turn ends, then a placeholder, and nothing stores them.
    fn images_are_turn_scoped(&self) -> bool {
        false
    }

    /// The result the model gets for the call.
    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry;

    fn code_mode_result(&self, payload: &ToolPayload) -> JsonValue {
        tool_result_to_code_mode_result(self.to_result("", payload))
    }

    /// Reports configured source capture only after acceptance; `None` means no capture attempt.
    fn tool_result_sources(&self) -> Option<codex_protocol::models::ToolResultSources> {
        None
    }
}

impl<T> ToolOutput for Box<T>
where
    T: ToolOutput + ?Sized,
{
    fn log_output(&self) -> String {
        (**self).log_output()
    }

    fn success_for_logging(&self) -> bool {
        (**self).success_for_logging()
    }

    fn contains_external_context(&self) -> bool {
        (**self).contains_external_context()
    }

    fn fallback_token_limit_override(&self) -> Option<usize> {
        (**self).fallback_token_limit_override()
    }

    fn images_are_turn_scoped(&self) -> bool {
        (**self).images_are_turn_scoped()
    }

    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry {
        (**self).to_result(call_id, payload)
    }

    fn code_mode_result(&self, payload: &ToolPayload) -> JsonValue {
        (**self).code_mode_result(payload)
    }

    fn tool_result_sources(&self) -> Option<codex_protocol::models::ToolResultSources> {
        (**self).tool_result_sources()
    }
}

/// The result of the call `call_id`, of the kind its payload is.
pub fn tool_result(
    call_id: &str,
    payload: &ToolPayload,
    output: ResultOutput,
    success: Option<bool>,
) -> ToolResultEntry {
    ToolResultEntry {
        kind: payload.kind(),
        call_id: Some(call_id.to_string()),
        name: None,
        namespace: None,
        output,
        success,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JsonToolOutput {
    value: JsonValue,
    success: Option<bool>,
}

impl JsonToolOutput {
    pub fn new(value: JsonValue) -> Self {
        Self {
            value,
            success: Some(true),
        }
    }

    pub fn with_success(value: JsonValue, success: Option<bool>) -> Self {
        Self { value, success }
    }
}

impl ToolOutput for JsonToolOutput {
    fn log_output(&self) -> String {
        self.value.to_string()
    }

    fn success_for_logging(&self) -> bool {
        self.success.unwrap_or(true)
    }

    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry {
        tool_result(
            call_id,
            payload,
            ResultOutput::Text(self.value.to_string()),
            self.success,
        )
    }

    fn code_mode_result(&self, _payload: &ToolPayload) -> JsonValue {
        self.value.clone()
    }
}

impl ToolOutput for codex_protocol::mcp::CallToolResult {
    fn log_output(&self) -> String {
        // Do not fall back to serializing media or encrypted content into logs.
        self.tool_output().to_text().unwrap_or_default()
    }

    fn success_for_logging(&self) -> bool {
        self.success()
    }

    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry {
        tool_result(call_id, payload, self.tool_output(), Some(self.success()))
    }

    fn code_mode_result(&self, _payload: &ToolPayload) -> JsonValue {
        let mut result = serde_json::to_value(self).unwrap_or_else(|err| {
            JsonValue::String(format!("failed to serialize mcp result: {err}"))
        });
        // MCP result metadata is private to clients and must not reach Code Mode.
        if let JsonValue::Object(fields) = &mut result {
            fields.remove("_meta");
        }
        result
    }
}

/// What code mode gets back from a tool: a search's found tools as JSON, otherwise the output's
/// text, or its blocks' text and media URLs joined by newlines.
fn tool_result_to_code_mode_result(result: ToolResultEntry) -> JsonValue {
    match result.output {
        ResultOutput::Text(text) if result.kind == codex_protocol::tool_call::ToolKind::Search => {
            serde_json::from_str(&text).unwrap_or(JsonValue::String(text))
        }
        ResultOutput::Text(text) => JsonValue::String(text),
        ResultOutput::Blocks(blocks) => JsonValue::String(
            blocks
                .iter()
                .filter_map(|block| match block {
                    ToolOutputBlock::Text { text } if !text.trim().is_empty() => Some(text.clone()),
                    ToolOutputBlock::Image { url, .. } | ToolOutputBlock::Audio { url }
                        if !url.trim().is_empty() =>
                    {
                        Some(url.clone())
                    }
                    ToolOutputBlock::Text { .. }
                    | ToolOutputBlock::Image { .. }
                    | ToolOutputBlock::Audio { .. }
                    | ToolOutputBlock::ProviderState(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}
