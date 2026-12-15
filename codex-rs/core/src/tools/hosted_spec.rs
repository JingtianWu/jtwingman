use codex_protocol::config_types::WebSearchConfig;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::openai_models::WebSearchToolType;
use codex_tools::ToolSpec;
use codex_tools::WebSearchAccess;
use codex_tools::WebSearchTool;

pub struct WebSearchToolOptions<'a> {
    pub web_search_mode: Option<WebSearchMode>,
    pub web_search_config: Option<&'a WebSearchConfig>,
    pub web_search_tool_type: WebSearchToolType,
}

pub fn create_web_search_tool(options: WebSearchToolOptions<'_>) -> Option<ToolSpec> {
    let access = match options.web_search_mode {
        Some(WebSearchMode::Cached) => WebSearchAccess::Cached,
        Some(WebSearchMode::Indexed) => WebSearchAccess::Indexed,
        Some(WebSearchMode::Live) => WebSearchAccess::Live,
        Some(WebSearchMode::Disabled) | None => return None,
    };

    Some(ToolSpec::WebSearch(WebSearchTool {
        access,
        filters: options
            .web_search_config
            .and_then(|config| config.filters.clone()),
        user_location: options
            .web_search_config
            .and_then(|config| config.user_location.clone()),
        context_size: options
            .web_search_config
            .and_then(|config| config.search_context_size),
        images: match options.web_search_tool_type {
            WebSearchToolType::Text => false,
            WebSearchToolType::TextAndImage => true,
        },
    }))
}

#[cfg(test)]
#[path = "hosted_spec_tests.rs"]
mod tests;
