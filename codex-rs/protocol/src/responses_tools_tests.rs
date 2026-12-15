use super::loadable_tools_from_responses;
use super::loadable_tools_to_responses;
use super::responses_lite_tools_json;
use super::responses_tools_json;
use super::responses_tools_raw_json;
use crate::config_types::WebSearchContextSize;
use crate::config_types::WebSearchFilters;
use crate::config_types::WebSearchUserLocation;
use crate::config_types::WebSearchUserLocationType;
use crate::json_schema::AdditionalProperties;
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
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;

fn function(name: &str) -> FunctionTool {
    FunctionTool {
        name: name.to_string(),
        description: format!("{name} tool"),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            BTreeMap::new(),
            /*required*/ None,
            /*additional_properties*/ None,
        ),
        output_schema: None,
    }
}

fn patch_tool() -> FreeformTool {
    FreeformTool {
        name: "apply_patch".to_string(),
        description: "Apply a patch".to_string(),
        deferred: false,
        grammar: Grammar {
            syntax: "lark".to_string(),
            definition: "start: \"patch\"".to_string(),
        },
    }
}

fn web_search(access: WebSearchAccess) -> WebSearchTool {
    WebSearchTool {
        access,
        filters: None,
        user_location: None,
        context_size: None,
        images: false,
    }
}

#[test]
fn function_tool_has_the_responses_shape_without_its_output_schema() {
    assert_eq!(
        responses_tools_json(&[ToolSpec::Function(FunctionTool {
            name: "demo".to_string(),
            description: "A demo tool".to_string(),
            strict: false,
            deferred: false,
            parameters: JsonSchema::object(
                BTreeMap::from([("foo".to_string(), JsonSchema::string(/*description*/ None))]),
                /*required*/ None,
                /*additional_properties*/ None,
            ),
            output_schema: Some(json!({"type": "object"})),
        })])
        .expect("serialize tools"),
        vec![json!({
            "type": "function",
            "name": "demo",
            "description": "A demo tool",
            "strict": false,
            "parameters": {
                "type": "object",
                "properties": {
                    "foo": { "type": "string" }
                },
            },
        })]
    );
}

#[test]
fn deferred_tools_carry_defer_loading() {
    let mut patch = patch_tool();
    patch.deferred = true;
    let mut lookup = function("lookup");
    lookup.deferred = true;

    assert_eq!(
        responses_tools_json(&[ToolSpec::Freeform(patch), ToolSpec::Function(lookup)])
            .expect("serialize tools"),
        vec![
            json!({
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply a patch",
                "defer_loading": true,
                "format": {
                    "type": "grammar",
                    "syntax": "lark",
                    "definition": "start: \"patch\"",
                },
            }),
            json!({
                "type": "function",
                "name": "lookup",
                "description": "lookup tool",
                "strict": false,
                "defer_loading": true,
                "parameters": {
                    "type": "object",
                    "properties": {},
                },
            }),
        ]
    );
}

#[test]
fn namespace_has_the_responses_shape() {
    assert_eq!(
        responses_tools_json(&[ToolSpec::Namespace(ToolNamespace {
            name: "mcp__demo__".to_string(),
            description: "Demo tools".to_string(),
            tools: vec![
                NamespaceTool::Function(FunctionTool {
                    name: "lookup_order".to_string(),
                    description: "Look up an order".to_string(),
                    strict: false,
                    deferred: false,
                    parameters: JsonSchema::object(
                        BTreeMap::from([(
                            "order_id".to_string(),
                            JsonSchema::string(/*description*/ None),
                        )]),
                        /*required*/ None,
                        /*additional_properties*/ None,
                    ),
                    output_schema: None,
                }),
                NamespaceTool::Freeform(patch_tool()),
            ],
        })])
        .expect("serialize namespace tool"),
        vec![json!({
            "type": "namespace",
            "name": "mcp__demo__",
            "description": "Demo tools",
            "tools": [
                {
                    "type": "function",
                    "name": "lookup_order",
                    "description": "Look up an order",
                    "strict": false,
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "order_id": { "type": "string" },
                        },
                    },
                },
                {
                    "type": "custom",
                    "name": "apply_patch",
                    "description": "Apply a patch",
                    "format": {
                        "type": "grammar",
                        "syntax": "lark",
                        "definition": "start: \"patch\"",
                    },
                },
            ],
        })]
    );
}

#[test]
fn web_search_has_the_responses_shape() {
    assert_eq!(
        responses_tools_json(&[ToolSpec::WebSearch(WebSearchTool {
            access: WebSearchAccess::Indexed,
            filters: Some(WebSearchFilters {
                allowed_domains: Some(vec!["example.com".to_string()]),
            }),
            user_location: Some(WebSearchUserLocation {
                r#type: WebSearchUserLocationType::Approximate,
                country: Some("US".to_string()),
                region: Some("California".to_string()),
                city: Some("San Francisco".to_string()),
                timezone: Some("America/Los_Angeles".to_string()),
            }),
            context_size: Some(WebSearchContextSize::High),
            images: true,
        })])
        .expect("serialize web_search"),
        vec![json!({
            "type": "web_search",
            "external_web_access": true,
            "indexed_web_access": true,
            "filters": {
                "allowed_domains": ["example.com"],
            },
            "user_location": {
                "type": "approximate",
                "country": "US",
                "region": "California",
                "city": "San Francisco",
                "timezone": "America/Los_Angeles",
            },
            "search_context_size": "high",
            "search_content_types": ["text", "image"],
        })]
    );
}

#[test]
fn web_search_access_sets_the_responses_access_flags() {
    assert_eq!(
        responses_tools_json(&[
            ToolSpec::WebSearch(web_search(WebSearchAccess::Cached)),
            ToolSpec::WebSearch(web_search(WebSearchAccess::Live)),
        ])
        .expect("serialize web_search"),
        vec![
            json!({"type": "web_search", "external_web_access": false}),
            json!({"type": "web_search", "external_web_access": true}),
        ]
    );
}

#[test]
fn tool_search_runs_on_the_client() {
    assert_eq!(
        responses_tools_json(&[ToolSpec::ToolSearch {
            description: "Search app tools".to_string(),
            parameters: JsonSchema::object(
                BTreeMap::from([(
                    "query".to_string(),
                    JsonSchema::string(Some("Tool search query".to_string())),
                )]),
                Some(vec!["query".to_string()]),
                Some(AdditionalProperties::Boolean(false)),
            ),
        }])
        .expect("serialize tool_search"),
        vec![json!({
            "type": "tool_search",
            "execution": "client",
            "description": "Search app tools",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Tool search query",
                    }
                },
                "required": ["query"],
                "additionalProperties": false,
            },
        })]
    );
}

#[test]
fn responses_lite_groups_default_function_and_custom_tools() {
    let tools = responses_lite_tools_json(&[
        ToolSpec::ToolSearch {
            description: "Search tools".to_string(),
            parameters: JsonSchema::object(
                BTreeMap::new(),
                /*required*/ None,
                /*additional_properties*/ None,
            ),
        },
        ToolSpec::Function(function("lookup_order")),
        ToolSpec::Namespace(ToolNamespace {
            name: "editor".to_string(),
            description: "Editing tools".to_string(),
            tools: vec![NamespaceTool::Function(function("edit"))],
        }),
        ToolSpec::Freeform(FreeformTool {
            name: "exec".to_string(),
            description: "Run code".to_string(),
            deferred: false,
            grammar: Grammar {
                syntax: "lark".to_string(),
                definition: "start: /.+/".to_string(),
            },
        }),
        ToolSpec::Namespace(ToolNamespace {
            name: "functions".to_string(),
            description: "Existing default tools".to_string(),
            tools: vec![NamespaceTool::Function(function("existing"))],
        }),
        ToolSpec::Function(function("last")),
    ])
    .expect("serialize Responses Lite tools");

    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0]["type"], "tool_search");
    assert_eq!(tools[2]["type"], "namespace");
    assert_eq!(tools[2]["name"], "editor");
    assert_eq!(tools[2]["tools"][0]["name"], "edit");
    assert_eq!(tools[1]["type"], "namespace");
    assert_eq!(tools[1]["name"], "functions");
    assert_eq!(tools[1]["description"], "Existing default tools");
    assert_eq!(
        tools[1]["tools"]
            .as_array()
            .expect("functions namespace should contain tools")
            .iter()
            .map(|tool| (tool["type"].as_str(), tool["name"].as_str()))
            .collect::<Vec<_>>(),
        [
            (Some("function"), Some("lookup_order")),
            (Some("custom"), Some("exec")),
            (Some("function"), Some("existing")),
            (Some("function"), Some("last")),
        ]
    );
}

#[test]
fn responses_lite_preserves_empty_functions_namespace_description() {
    let tools = responses_lite_tools_json(&[ToolSpec::Function(function("lookup_order"))])
        .expect("serialize Responses Lite tools");
    assert_eq!(tools[0]["description"], "");
}

#[test]
fn responses_lite_does_not_add_an_empty_functions_namespace() {
    let tools = responses_lite_tools_json(&[ToolSpec::Namespace(ToolNamespace {
        name: "functions".to_string(),
        description: "Empty default tools".to_string(),
        tools: Vec::new(),
    })])
    .expect("serialize Responses Lite tools");
    assert!(tools.is_empty());
}

#[test]
fn raw_tool_json_matches_value_encoding() {
    let specs = vec![
        ToolSpec::Function(function("demo")),
        ToolSpec::Freeform(patch_tool()),
    ];
    let expected = responses_tools_json(&specs).expect("serialize tools");
    let raw = responses_tools_raw_json(&specs).expect("serialize raw tools");

    assert_eq!(
        serde_json::from_str::<Vec<serde_json::Value>>(raw.get()).expect("parse raw tools"),
        expected,
    );
}

#[test]
fn found_tools_read_back_as_they_were_described() {
    let mut lookup = function("lookup");
    lookup.deferred = true;
    let mut patch = patch_tool();
    patch.deferred = true;
    let found = vec![
        LoadableToolSpec::Function(lookup.clone()),
        LoadableToolSpec::Namespace(ToolNamespace {
            name: "mcp__codex_apps__calendar".to_string(),
            description: "Plan events".to_string(),
            tools: vec![
                NamespaceTool::Function(lookup),
                NamespaceTool::Freeform(patch),
            ],
        }),
    ];

    let listed = loadable_tools_to_responses(&found).expect("list found tools");
    assert_eq!(
        listed[1],
        json!({
            "type": "namespace",
            "name": "mcp__codex_apps__calendar",
            "description": "Plan events",
            "tools": [
                {
                    "type": "function",
                    "name": "lookup",
                    "description": "lookup tool",
                    "strict": false,
                    "defer_loading": true,
                    "parameters": {
                        "type": "object",
                        "properties": {}
                    }
                },
                {
                    "type": "custom",
                    "name": "apply_patch",
                    "description": "Apply a patch",
                    "defer_loading": true,
                    "format": {
                        "type": "grammar",
                        "syntax": "lark",
                        "definition": "start: \"patch\"",
                    },
                },
            ]
        })
    );
    assert_eq!(
        loadable_tools_from_responses(&listed).expect("read found tools"),
        found
    );
}
