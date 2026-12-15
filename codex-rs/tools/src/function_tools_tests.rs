use super::agent_plugin_mcp_function_tool;
use super::deferred_mcp_function_tool;
use super::mcp_function_tool;
use crate::FunctionTool;
use crate::JsonSchema;
use crate::ToolName;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn deferred_mcp_function_tool_is_deferred_without_output_schema() {
    let tool = rmcp::model::Tool::new(
        "lookup_order",
        "Look up an order",
        std::sync::Arc::new(rmcp::model::object(json!({
            "type": "object",
            "properties": {
                "order_id": {"type": "string"}
            },
            "required": ["order_id"],
            "additionalProperties": false,
        }))),
    );

    assert_eq!(
        deferred_mcp_function_tool(
            &ToolName::namespaced("mcp__codex_apps__", "lookup_order"),
            &tool,
        )
        .expect("convert deferred tool"),
        FunctionTool {
            name: "lookup_order".to_string(),
            description: "Look up an order".to_string(),
            strict: false,
            deferred: true,
            parameters: JsonSchema::object(
                BTreeMap::from([(
                    "order_id".to_string(),
                    JsonSchema::string(/*description*/ None),
                )]),
                Some(vec!["order_id".to_string()]),
                Some(false.into())
            ),
            output_schema: None,
        }
    );
}

#[test]
fn agent_plugin_mcp_tool_uses_fallback_for_oversized_schema() {
    let properties: serde_json::Map<String, serde_json::Value> = (0..1_024)
        .map(|index| (format!("property_{index}"), json!({"type": "string"})))
        .collect();
    let tool = rmcp::model::Tool::new(
        "oversized",
        "Large schema",
        std::sync::Arc::new(rmcp::model::object(json!({
            "type": "object",
            "properties": properties,
        }))),
    );

    assert_eq!(
        agent_plugin_mcp_function_tool(&ToolName::from("oversized"), &tool)
            .expect("Agent Plugin MCP tool should use a fallback schema")
            .parameters,
        JsonSchema::object(BTreeMap::new(), /*required*/ None, Some(true.into()))
    );
}

#[test]
fn legacy_mcp_tool_accepts_oversized_schema() {
    let properties: serde_json::Map<String, serde_json::Value> = (0..1_024)
        .map(|index| (format!("property_{index}"), json!({"type": "string"})))
        .collect();
    let tool = rmcp::model::Tool::new(
        "oversized",
        "Large legacy schema",
        std::sync::Arc::new(rmcp::model::object(json!({
            "type": "object",
            "properties": properties,
        }))),
    );

    mcp_function_tool(&ToolName::from("oversized"), &tool)
        .expect("legacy MCP conversion must preserve existing acceptance");
}
