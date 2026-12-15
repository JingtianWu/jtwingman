use codex_extension_api::ToolOutput;
use codex_extension_api::ToolPayload;
use codex_protocol::tool_call::ToolOutput as ResultOutput;
use codex_protocol::tool_call::ToolOutputBlock;
use codex_protocol::tool_call::ToolResultEntry;

pub(crate) struct SearchOutput {
    output: String,
}

impl SearchOutput {
    pub(crate) fn new(output: String) -> Self {
        Self { output }
    }
}

impl ToolOutput for SearchOutput {
    fn log_output(&self) -> String {
        "[standalone web search output]".to_string()
    }

    fn success_for_logging(&self) -> bool {
        true
    }

    fn contains_external_context(&self) -> bool {
        true
    }

    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry {
        codex_tools::tool_result(
            call_id,
            payload,
            ResultOutput::Blocks(vec![ToolOutputBlock::Text {
                text: self.output.clone(),
            }]),
            /*success*/ None,
        )
    }
}

#[cfg(test)]
mod tests {
    use codex_extension_api::ToolPayload;
    use codex_protocol::tool_call::ToolKind;
    use codex_protocol::tool_call::ToolOutput as ResultOutput;
    use codex_protocol::tool_call::ToolOutputBlock;
    use codex_protocol::tool_call::ToolResultEntry;
    use pretty_assertions::assert_eq;

    use super::SearchOutput;
    use super::ToolOutput;

    #[test]
    fn emits_plaintext_function_call_output() {
        let output = SearchOutput::new("search output".to_string());

        assert_eq!(
            output.to_result(
                "call-1",
                &ToolPayload::Function {
                    arguments: "{}".to_string(),
                },
            ),
            ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some("call-1".to_string()),
                name: None,
                namespace: None,
                output: ResultOutput::Blocks(vec![ToolOutputBlock::Text {
                    text: "search output".to_string(),
                }]),
                success: None,
            }
        );
    }
}
