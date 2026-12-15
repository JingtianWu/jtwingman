use crate::FunctionTool;
use crate::parse_tool_input_schema;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;

pub fn parse_dynamic_tool(
    tool: &DynamicToolFunctionSpec,
) -> Result<FunctionTool, serde_json::Error> {
    Ok(FunctionTool {
        name: tool.name.clone(),
        description: tool.description.clone(),
        strict: false,
        deferred: tool.defer_loading,
        parameters: parse_tool_input_schema(&tool.input_schema)?,
        output_schema: None,
    })
}

#[cfg(test)]
#[path = "dynamic_tool_tests.rs"]
mod tests;
