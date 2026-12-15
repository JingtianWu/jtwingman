use crate::FunctionTool;
use crate::JsonSchema;
use crate::LoadableToolSpec;
use crate::ToolName;
use crate::parse_agent_plugin_mcp_tool;
use crate::parse_mcp_tool;

const MAX_SERIALIZED_MCP_TOOL_BYTES: usize = 8_000;

/// An MCP tool, under the name the model calls it by.
pub fn mcp_function_tool(
    tool_name: &ToolName,
    tool: &rmcp::model::Tool,
) -> Result<FunctionTool, serde_json::Error> {
    Ok(FunctionTool {
        name: tool_name.name.clone(),
        ..parse_mcp_tool(tool)?
    })
}

/// An agent plugin's MCP tool. A tool whose description outgrows the limit takes any object.
pub fn agent_plugin_mcp_function_tool(
    tool_name: &ToolName,
    tool: &rmcp::model::Tool,
) -> Result<FunctionTool, serde_json::Error> {
    let mut tool = FunctionTool {
        name: tool_name.name.clone(),
        ..parse_agent_plugin_mcp_tool(tool)?
    };
    let offered = FunctionTool {
        output_schema: None,
        ..tool.clone()
    };
    if serde_json::to_vec(&offered)?.len() > MAX_SERIALIZED_MCP_TOOL_BYTES {
        tool.parameters = JsonSchema::object(
            Default::default(),
            /*required*/ None,
            Some(true.into()),
        );
    }
    Ok(tool)
}

/// An MCP tool offered only once a tool search loads it.
pub fn deferred_mcp_function_tool(
    tool_name: &ToolName,
    tool: &rmcp::model::Tool,
) -> Result<FunctionTool, serde_json::Error> {
    Ok(FunctionTool {
        deferred: true,
        output_schema: None,
        ..mcp_function_tool(tool_name, tool)?
    })
}

pub fn coalesce_loadable_tool_specs(
    specs: impl IntoIterator<Item = LoadableToolSpec>,
) -> Vec<LoadableToolSpec> {
    let mut coalesced_specs = Vec::new();
    for spec in specs {
        match spec {
            LoadableToolSpec::Function(tool) => {
                coalesced_specs.push(LoadableToolSpec::Function(tool));
            }
            LoadableToolSpec::Namespace(mut namespace) => {
                if let Some(existing_namespace) =
                    coalesced_specs.iter_mut().find_map(|spec| match spec {
                        LoadableToolSpec::Namespace(existing_namespace)
                            if existing_namespace.name == namespace.name =>
                        {
                            Some(existing_namespace)
                        }
                        LoadableToolSpec::Function(_) | LoadableToolSpec::Namespace(_) => None,
                    })
                {
                    existing_namespace.tools.append(&mut namespace.tools);
                } else {
                    coalesced_specs.push(LoadableToolSpec::Namespace(namespace));
                }
            }
        }
    }
    coalesced_specs
}

#[cfg(test)]
#[path = "function_tools_tests.rs"]
mod tests;
