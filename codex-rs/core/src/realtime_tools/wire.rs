//! Voice's tools: JT's tool descriptions as the function tools voice takes, and their calls.
use crate::function_tool::FunctionCallError;
use crate::tools::context::ToolPayload;
use crate::tools::router::ToolCall;
use codex_protocol::protocol::RealtimeFunctionCall;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::LoadableToolSpec;
use codex_tools::NamespaceTool;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use codex_tools::code_mode_name_for_tool_name;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct RealtimeTool {
    pub name: ToolName,
    pub definition: FunctionTool,
    pub freeform: bool,
    pub search: bool,
    pub exposure: ToolExposure,
}

pub(super) fn definitions(
    entries: impl Iterator<Item = (ToolName, ToolSpec, ToolExposure)>,
) -> BTreeMap<String, RealtimeTool> {
    entries
        .filter_map(|(name, spec, exposure)| definition(name, spec, exposure))
        .collect()
}

/// A tool as voice offers it: a function under its flat name. A freeform tool takes its raw
/// input in an `input` string; the provider's own web search is not voice's.
fn definition(
    name: ToolName,
    spec: ToolSpec,
    exposure: ToolExposure,
) -> Option<(String, RealtimeTool)> {
    if matches!(exposure, ToolExposure::Hidden | ToolExposure::CodeModeOnly) {
        return None;
    }
    let tool = match spec {
        ToolSpec::Function(tool) => NamespaceTool::Function(tool),
        ToolSpec::Freeform(tool) => NamespaceTool::Freeform(tool),
        ToolSpec::Namespace(namespace) => namespace.tools.into_iter().find(|tool| {
            let (NamespaceTool::Function(FunctionTool { name: tool, .. })
            | NamespaceTool::Freeform(codex_tools::FreeformTool { name: tool, .. })) = tool;
            tool == &name.name
        })?,
        ToolSpec::ToolSearch {
            description,
            parameters,
        } => {
            return Some(realtime_tool(
                name,
                description,
                parameters,
                /*freeform*/ false,
                /*search*/ true,
                exposure,
            ));
        }
        ToolSpec::WebSearch(_) => return None,
    };
    Some(match tool {
        NamespaceTool::Function(tool) => realtime_tool(
            name,
            tool.description,
            tool.parameters,
            /*freeform*/ false,
            /*search*/ false,
            exposure,
        ),
        NamespaceTool::Freeform(tool) => realtime_tool(
            name,
            format!(
                "{}\nFor Realtime, put the raw tool input in the input string.",
                tool.description
            ),
            JsonSchema::object(
                BTreeMap::from([(
                    "input".to_string(),
                    JsonSchema::string(/*description*/ None),
                )]),
                Some(vec!["input".to_string()]),
                /*additional_properties*/ None,
            ),
            /*freeform*/ true,
            /*search*/ false,
            exposure,
        ),
    })
}

fn realtime_tool(
    name: ToolName,
    description: String,
    parameters: JsonSchema,
    freeform: bool,
    search: bool,
    exposure: ToolExposure,
) -> (String, RealtimeTool) {
    let wire_name = code_mode_name_for_tool_name(&name);
    (
        wire_name.clone(),
        RealtimeTool {
            name,
            freeform,
            search,
            exposure,
            definition: FunctionTool {
                name: wire_name,
                description,
                strict: false,
                deferred: false,
                parameters,
                output_schema: None,
            },
        },
    )
}

pub(super) fn tool_call(
    item: &RealtimeFunctionCall,
    tool: &RealtimeTool,
) -> Result<ToolCall, FunctionCallError> {
    let arguments = item.arguments.clone();
    let payload = if tool.freeform {
        let value: Value = serde_json::from_str(&arguments)
            .map_err(|err| FunctionCallError::RespondToModel(err.to_string()))?;
        let input = value["input"].as_str().ok_or_else(|| {
            FunctionCallError::RespondToModel("expected an input string".to_string())
        })?;
        ToolPayload::Freeform {
            input: input.to_string(),
        }
    } else if tool.search {
        ToolPayload::ToolSearch {
            arguments: serde_json::from_str(&arguments)
                .map_err(|err| FunctionCallError::RespondToModel(err.to_string()))?,
        }
    } else {
        ToolPayload::Function { arguments }
    };
    Ok(ToolCall {
        tool_name: tool.name.clone(),
        call_id: item.call_id.clone(),
        payload,
    })
}

/// The tools a search found, as voice offers them.
pub(super) fn search_tools(found: &[LoadableToolSpec]) -> Vec<FunctionTool> {
    found
        .iter()
        .flat_map(|tool| match tool {
            LoadableToolSpec::Function(tool) => vec![(
                ToolName::plain(tool.name.clone()),
                ToolSpec::Function(tool.clone()),
            )],
            LoadableToolSpec::Namespace(namespace) => namespace
                .tools
                .iter()
                .map(|tool| {
                    let (NamespaceTool::Function(FunctionTool { name, .. })
                    | NamespaceTool::Freeform(codex_tools::FreeformTool { name, .. })) = tool;
                    (
                        ToolName::namespaced(namespace.name.clone(), name.clone()),
                        ToolSpec::Namespace(namespace.clone()),
                    )
                })
                .collect(),
        })
        .filter_map(|(name, spec)| definition(name, spec, ToolExposure::DirectModelOnly))
        .map(|(_, tool)| tool.definition)
        .collect()
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
