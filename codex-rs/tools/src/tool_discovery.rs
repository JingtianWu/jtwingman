pub use codex_protocol::tool_spec::TOOL_SEARCH_TOOL_NAME;
pub const TOOL_SEARCH_DEFAULT_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSearchSourceInfo {
    pub name: String,
    pub description: Option<String>,
}
