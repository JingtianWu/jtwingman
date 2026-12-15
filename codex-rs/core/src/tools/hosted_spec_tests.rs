use super::*;
use codex_protocol::config_types::WebSearchContextSize;
use codex_protocol::config_types::WebSearchFilters;
use codex_protocol::config_types::WebSearchUserLocation;
use codex_protocol::config_types::WebSearchUserLocationType;
use pretty_assertions::assert_eq;

#[test]
fn web_search_tool_preserves_configured_options() {
    assert_eq!(
        create_web_search_tool(WebSearchToolOptions {
            web_search_mode: Some(WebSearchMode::Live),
            web_search_config: Some(&WebSearchConfig {
                filters: Some(WebSearchFilters {
                    allowed_domains: Some(vec!["example.com".to_string()]),
                }),
                user_location: Some(WebSearchUserLocation {
                    r#type: WebSearchUserLocationType::Approximate,
                    country: Some("US".to_string()),
                    region: None,
                    city: None,
                    timezone: Some("America/Los_Angeles".to_string()),
                }),
                search_context_size: Some(WebSearchContextSize::Low),
            }),
            web_search_tool_type: WebSearchToolType::TextAndImage,
        }),
        Some(ToolSpec::WebSearch(WebSearchTool {
            access: WebSearchAccess::Live,
            filters: Some(WebSearchFilters {
                allowed_domains: Some(vec!["example.com".to_string()]),
            }),
            user_location: Some(WebSearchUserLocation {
                r#type: WebSearchUserLocationType::Approximate,
                country: Some("US".to_string()),
                region: None,
                city: None,
                timezone: Some("America/Los_Angeles".to_string()),
            }),
            context_size: Some(WebSearchContextSize::Low),
            images: true,
        }))
    );
}

#[test]
fn web_search_tool_is_absent_when_disabled() {
    assert_eq!(
        create_web_search_tool(WebSearchToolOptions {
            web_search_mode: Some(WebSearchMode::Disabled),
            web_search_config: None,
            web_search_tool_type: WebSearchToolType::Text,
        }),
        None
    );
}
