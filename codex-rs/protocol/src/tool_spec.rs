//! JT's description of the tools it offers a model.
//!
//! Every tool is described once, here. Each provider adapter projects these descriptions into
//! its own request format and supplies its own fallback for what its provider cannot take.

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::DEFAULT_FUNCTION_NAMESPACE;
use crate::config_types::WebSearchContextSize;
use crate::config_types::WebSearchFilters;
use crate::config_types::WebSearchUserLocation;
use crate::json_schema::JsonSchema;

/// The name JT's tool search is called by.
pub const TOOL_SEARCH_TOOL_NAME: &str = "tool_search";

/// A namespace's description when JT gives it none.
pub fn default_namespace_description(namespace_name: &str) -> String {
    if namespace_name == DEFAULT_FUNCTION_NAMESPACE {
        String::new()
    } else {
        format!("Tools in the {namespace_name} namespace.")
    }
}

/// A tool, or a namespace of tools, that a model may use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolSpec {
    Function(FunctionTool),
    Namespace(ToolNamespace),
    /// JT's tool search, which loads deferred tools.
    ToolSearch {
        description: String,
        parameters: JsonSchema,
    },
    /// A web search the provider runs itself.
    WebSearch(WebSearchTool),
    Freeform(FreeformTool),
}

impl ToolSpec {
    pub fn name(&self) -> &str {
        match self {
            ToolSpec::Function(tool) => tool.name.as_str(),
            ToolSpec::Namespace(namespace) => namespace.name.as_str(),
            ToolSpec::ToolSearch { .. } => TOOL_SEARCH_TOOL_NAME,
            ToolSpec::WebSearch(_) => "web_search",
            ToolSpec::Freeform(tool) => tool.name.as_str(),
        }
    }
}

/// A tool that takes JSON arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionTool {
    pub name: String,
    pub description: String,
    /// The model must follow `parameters` exactly, where the provider can enforce it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// Offered only once a tool search loads it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
    pub parameters: JsonSchema,
    /// The shape of the tool's structured output, for code mode's declarations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

/// A tool that takes free text, such as a patch, written in its grammar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreeformTool {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
    pub grammar: Grammar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grammar {
    /// The grammar's language, such as `lark` or `regex`.
    pub syntax: String,
    pub definition: String,
}

/// Tools grouped under one name, such as an MCP server's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolNamespace {
    pub name: String,
    pub description: String,
    pub tools: Vec<NamespaceTool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum NamespaceTool {
    Function(FunctionTool),
    Freeform(FreeformTool),
}

/// What a tool search can load: a tool, or a namespace of tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum LoadableToolSpec {
    Function(FunctionTool),
    Namespace(ToolNamespace),
}

impl From<LoadableToolSpec> for ToolSpec {
    fn from(value: LoadableToolSpec) -> Self {
        match value {
            LoadableToolSpec::Function(tool) => ToolSpec::Function(tool),
            LoadableToolSpec::Namespace(namespace) => ToolSpec::Namespace(namespace),
        }
    }
}

/// The provider's own web search, with the user's search settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebSearchTool {
    pub access: WebSearchAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<WebSearchFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_location: Option<WebSearchUserLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<WebSearchContextSize>,
    /// Results may include images as well as text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub images: bool,
}

/// How far a web search reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchAccess {
    /// Only the provider's cached results.
    Cached,
    /// Live fetches, limited to indexed pages.
    Indexed,
    /// Live fetches of any page.
    Live,
}
