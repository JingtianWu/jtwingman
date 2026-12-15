//! JT's tool descriptions in the OpenAI Responses API's tool format, beside the Responses items
//! in [`crate::models`].

use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::DEFAULT_FUNCTION_NAMESPACE;
use crate::config_types::WebSearchContextSize;
use crate::config_types::WebSearchUserLocationType;
use crate::json_schema::JsonSchema;
use crate::tool_spec::FreeformTool;
use crate::tool_spec::FunctionTool;
use crate::tool_spec::Grammar;
use crate::tool_spec::LoadableToolSpec;
use crate::tool_spec::NamespaceTool;
use crate::tool_spec::ToolNamespace;
use crate::tool_spec::ToolSpec;
use crate::tool_spec::WebSearchAccess;
use crate::tool_spec::WebSearchTool;
use crate::tool_spec::default_namespace_description;

/// The request's `tools`, one Responses tool per description.
pub fn responses_tools_json(tools: &[ToolSpec]) -> Result<Vec<Value>, serde_json::Error> {
    tools
        .iter()
        .map(|tool| serde_json::to_value(ResponsesTool::from(tool)))
        .collect()
}

/// The request's `tools` for Responses Lite: function and freeform tools outside a namespace go
/// into the default `functions` namespace, placed where the first of them was.
pub fn responses_lite_tools_json(tools: &[ToolSpec]) -> Result<Vec<Value>, serde_json::Error> {
    let mut functions = ResponsesNamespace {
        name: DEFAULT_FUNCTION_NAMESPACE.to_string(),
        description: default_namespace_description(DEFAULT_FUNCTION_NAMESPACE),
        tools: Vec::new(),
    };
    let mut functions_index = None;
    let mut tools_json = Vec::new();

    for tool in tools {
        match tool {
            ToolSpec::Function(tool) => {
                functions
                    .tools
                    .push(ResponsesNamespaceTool::Function(tool.into()));
            }
            ToolSpec::Freeform(tool) => {
                functions
                    .tools
                    .push(ResponsesNamespaceTool::Custom(tool.into()));
            }
            ToolSpec::Namespace(namespace) if namespace.name == DEFAULT_FUNCTION_NAMESPACE => {
                if !namespace.description.trim().is_empty() {
                    functions.description = namespace.description.clone();
                }
                functions
                    .tools
                    .extend(namespace.tools.iter().map(ResponsesNamespaceTool::from));
            }
            tool => {
                tools_json.push(serde_json::to_value(ResponsesTool::from(tool))?);
                continue;
            }
        }
        functions_index.get_or_insert(tools_json.len());
    }

    if let Some(functions_index) = functions_index
        && !functions.tools.is_empty()
    {
        tools_json.insert(
            functions_index,
            serde_json::to_value(ResponsesTool::Namespace(functions))?,
        );
    }

    Ok(tools_json)
}

/// The request's `tools` as raw JSON, to embed in a request unchanged.
pub fn responses_tools_raw_json(tools: &[ToolSpec]) -> Result<Arc<RawValue>, serde_json::Error> {
    let tools = tools.iter().map(ResponsesTool::from).collect::<Vec<_>>();
    serde_json::value::to_raw_value(&tools).map(Arc::from)
}

/// The tools a tool search found, as a `tool_search_output` item lists them.
pub fn loadable_tools_to_responses(
    tools: &[LoadableToolSpec],
) -> Result<Vec<Value>, serde_json::Error> {
    tools
        .iter()
        .map(|tool| match tool {
            LoadableToolSpec::Function(tool) => {
                serde_json::to_value(ResponsesTool::Function(tool.into()))
            }
            LoadableToolSpec::Namespace(namespace) => {
                serde_json::to_value(ResponsesTool::Namespace(namespace.into()))
            }
        })
        .collect()
}

/// The tools a `tool_search_output` item lists, read back into JT's descriptions.
pub fn loadable_tools_from_responses(
    tools: &[Value],
) -> Result<Vec<LoadableToolSpec>, serde_json::Error> {
    tools
        .iter()
        .map(|tool| {
            Ok(
                match serde_json::from_value::<ResponsesLoadableTool>(tool.clone())? {
                    ResponsesLoadableTool::Function(tool) => {
                        LoadableToolSpec::Function(tool.into())
                    }
                    ResponsesLoadableTool::Namespace(namespace) => {
                        LoadableToolSpec::Namespace(namespace.into())
                    }
                },
            )
        })
        .collect()
}

/// A Responses API tool.
#[derive(Serialize)]
#[serde(tag = "type")]
enum ResponsesTool {
    #[serde(rename = "function")]
    Function(ResponsesFunctionTool),
    #[serde(rename = "namespace")]
    Namespace(ResponsesNamespace),
    #[serde(rename = "tool_search")]
    ToolSearch {
        execution: &'static str,
        description: String,
        parameters: JsonSchema,
    },
    // `external_web_access` distinguishes cached from live-capable search, while
    // `indexed_web_access` restricts live fetches to indexed URLs.
    // https://platform.openai.com/docs/guides/tools-web-search#live-internet-access
    #[serde(rename = "web_search")]
    WebSearch {
        #[serde(skip_serializing_if = "Option::is_none")]
        external_web_access: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        indexed_web_access: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        filters: Option<ResponsesWebSearchFilters>,
        #[serde(skip_serializing_if = "Option::is_none")]
        user_location: Option<ResponsesWebSearchUserLocation>,
        #[serde(skip_serializing_if = "Option::is_none")]
        search_context_size: Option<WebSearchContextSize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        search_content_types: Option<Vec<&'static str>>,
    },
    #[serde(rename = "custom")]
    Custom(ResponsesCustomTool),
}

/// What a `tool_search_output` item can list.
#[derive(Deserialize)]
#[serde(tag = "type")]
#[allow(clippy::large_enum_variant)]
enum ResponsesLoadableTool {
    #[serde(rename = "function")]
    Function(ResponsesFunctionTool),
    #[serde(rename = "namespace")]
    Namespace(ResponsesNamespace),
}

#[derive(Serialize, Deserialize)]
struct ResponsesFunctionTool {
    name: String,
    description: String,
    strict: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    defer_loading: Option<bool>,
    parameters: JsonSchema,
}

#[derive(Serialize, Deserialize)]
struct ResponsesCustomTool {
    name: String,
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    defer_loading: Option<bool>,
    format: ResponsesCustomToolFormat,
}

#[derive(Serialize, Deserialize)]
struct ResponsesCustomToolFormat {
    r#type: String,
    syntax: String,
    definition: String,
}

#[derive(Serialize, Deserialize)]
struct ResponsesNamespace {
    name: String,
    description: String,
    tools: Vec<ResponsesNamespaceTool>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
#[allow(clippy::large_enum_variant)]
enum ResponsesNamespaceTool {
    #[serde(rename = "function")]
    Function(ResponsesFunctionTool),
    #[serde(rename = "custom")]
    Custom(ResponsesCustomTool),
}

#[derive(Serialize)]
struct ResponsesWebSearchFilters {
    #[serde(skip_serializing_if = "Option::is_none")]
    allowed_domains: Option<Vec<String>>,
}

#[derive(Serialize)]
struct ResponsesWebSearchUserLocation {
    r#type: WebSearchUserLocationType,
    #[serde(skip_serializing_if = "Option::is_none")]
    country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
}

impl From<&ToolSpec> for ResponsesTool {
    fn from(tool: &ToolSpec) -> Self {
        match tool {
            ToolSpec::Function(tool) => ResponsesTool::Function(tool.into()),
            ToolSpec::Namespace(namespace) => ResponsesTool::Namespace(namespace.into()),
            ToolSpec::ToolSearch {
                description,
                parameters,
            } => ResponsesTool::ToolSearch {
                execution: "client",
                description: description.clone(),
                parameters: parameters.clone(),
            },
            ToolSpec::WebSearch(search) => search.into(),
            ToolSpec::Freeform(tool) => ResponsesTool::Custom(tool.into()),
        }
    }
}

impl From<&WebSearchTool> for ResponsesTool {
    fn from(search: &WebSearchTool) -> Self {
        let (external_web_access, indexed_web_access) = match search.access {
            WebSearchAccess::Cached => (false, None),
            WebSearchAccess::Indexed => (true, Some(true)),
            WebSearchAccess::Live => (true, None),
        };
        ResponsesTool::WebSearch {
            external_web_access: Some(external_web_access),
            indexed_web_access,
            filters: search
                .filters
                .clone()
                .map(|filters| ResponsesWebSearchFilters {
                    allowed_domains: filters.allowed_domains,
                }),
            user_location: search.user_location.clone().map(|location| {
                ResponsesWebSearchUserLocation {
                    r#type: location.r#type,
                    country: location.country,
                    region: location.region,
                    city: location.city,
                    timezone: location.timezone,
                }
            }),
            search_context_size: search.context_size,
            search_content_types: search.images.then(|| vec!["text", "image"]),
        }
    }
}

impl From<&FunctionTool> for ResponsesFunctionTool {
    fn from(tool: &FunctionTool) -> Self {
        Self {
            name: tool.name.clone(),
            description: tool.description.clone(),
            strict: tool.strict,
            defer_loading: tool.deferred.then_some(true),
            parameters: tool.parameters.clone(),
        }
    }
}

impl From<ResponsesFunctionTool> for FunctionTool {
    fn from(tool: ResponsesFunctionTool) -> Self {
        Self {
            name: tool.name,
            description: tool.description,
            strict: tool.strict,
            deferred: tool.defer_loading.unwrap_or(false),
            parameters: tool.parameters,
            output_schema: None,
        }
    }
}

impl From<&FreeformTool> for ResponsesCustomTool {
    fn from(tool: &FreeformTool) -> Self {
        Self {
            name: tool.name.clone(),
            description: tool.description.clone(),
            defer_loading: tool.deferred.then_some(true),
            format: ResponsesCustomToolFormat {
                r#type: "grammar".to_string(),
                syntax: tool.grammar.syntax.clone(),
                definition: tool.grammar.definition.clone(),
            },
        }
    }
}

impl From<ResponsesCustomTool> for FreeformTool {
    fn from(tool: ResponsesCustomTool) -> Self {
        Self {
            name: tool.name,
            description: tool.description,
            deferred: tool.defer_loading.unwrap_or(false),
            grammar: Grammar {
                syntax: tool.format.syntax,
                definition: tool.format.definition,
            },
        }
    }
}

impl From<&ToolNamespace> for ResponsesNamespace {
    fn from(namespace: &ToolNamespace) -> Self {
        Self {
            name: namespace.name.clone(),
            description: namespace.description.clone(),
            tools: namespace
                .tools
                .iter()
                .map(ResponsesNamespaceTool::from)
                .collect(),
        }
    }
}

impl From<ResponsesNamespace> for ToolNamespace {
    fn from(namespace: ResponsesNamespace) -> Self {
        Self {
            name: namespace.name,
            description: namespace.description,
            tools: namespace
                .tools
                .into_iter()
                .map(|tool| match tool {
                    ResponsesNamespaceTool::Function(tool) => NamespaceTool::Function(tool.into()),
                    ResponsesNamespaceTool::Custom(tool) => NamespaceTool::Freeform(tool.into()),
                })
                .collect(),
        }
    }
}

impl From<&NamespaceTool> for ResponsesNamespaceTool {
    fn from(tool: &NamespaceTool) -> Self {
        match tool {
            NamespaceTool::Function(tool) => ResponsesNamespaceTool::Function(tool.into()),
            NamespaceTool::Freeform(tool) => ResponsesNamespaceTool::Custom(tool.into()),
        }
    }
}

#[cfg(test)]
#[path = "responses_tools_tests.rs"]
mod tests;
