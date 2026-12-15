use super::*;
use crate::compat::resolve_compat;
use crate::test_support::model;
use crate::test_support::with_compat;
use pretty_assertions::assert_eq;

fn tool(name: &str, description: &str, parameters: Value) -> Tool {
    Tool {
        name: name.to_string(),
        description: description.to_string(),
        parameters,
    }
}

fn convert(model: &CompletionsModel, tools: &[Tool]) -> Vec<Value> {
    convert_tools(tools, model, &resolve_compat(model))
}

#[test]
fn openais_own_route_sends_strict_schemas_when_every_tool_allows_them() {
    let openai = model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    );
    let tools = [
        tool(
            "write",
            "Writes",
            json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
        ),
        tool("read", "Reads", Value::Null),
    ];
    assert_eq!(
        convert(&openai, &tools),
        vec![
            json!({ "type": "function", "function": {
                "name": "read", "description": "Reads", "strict": true,
                "parameters": { "type": "object", "properties": {}, "required": [], "additionalProperties": false },
            }}),
            json!({ "type": "function", "function": {
                "name": "write", "description": "Writes", "strict": true,
                "parameters": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                    "additionalProperties": false,
                },
            }}),
        ]
    );
    // One optional property makes the whole set non-strict.
    let optional = [tool(
        "find",
        "Finds",
        json!({ "type": "object", "properties": { "q": { "type": "string" } } }),
    )];
    assert_eq!(
        convert(&openai, &optional)[0]["function"]["strict"],
        json!(false)
    );
}

#[test]
fn a_local_server_gets_no_strict_flag_and_loses_keywords_it_rejects() {
    let lmstudio = with_compat(
        model("lmstudio", "qwen3", "http://localhost:1234/v1", "local"),
        json!({ "unsupportedToolSchemaKeywords": ["pattern"], "toolSchemaProfile": "llamacpp" }),
    );
    let tools = [tool(
        "grep",
        "Searches",
        json!({ "type": "object", "properties": {
            "pattern": { "type": "string", "pattern": "^a", "maxLength": 4000 },
            "paths": { "type": "array" },
        }}),
    )];
    assert_eq!(
        convert(&lmstudio, &tools),
        vec![json!({ "type": "function", "function": {
            "name": "grep", "description": "Searches",
            "parameters": { "type": "object", "properties": {
                "pattern": { "type": "string" },
                "paths": { "type": "array", "items": {} },
            }},
        }})]
    );
}

#[test]
fn tools_without_a_name_or_an_object_schema_are_left_out() {
    let local = model("vllm", "m", "http://127.0.0.1:8000/v1", "local");
    let tools = [
        tool("", "Nameless", json!({ "type": "object" })),
        tool("text", "Not an object", json!({ "type": "string" })),
        tool("list", "Not a schema object", json!([])),
        tool(
            "dynamic",
            "Unresolvable",
            json!({ "type": "object", "properties": { "a": { "$dynamicRef": "#x" } } }),
        ),
    ];
    assert_eq!(convert(&local, &tools), Vec::<Value>::new());
}

#[test]
fn a_schema_map_entry_named_like_a_keyword_is_kept() {
    let local = model("vllm", "m", "http://127.0.0.1:8000/v1", "local");
    let tools = [tool(
        "t",
        "T",
        json!({ "type": "object", "properties": { "$dynamicRef": { "type": "string" } } }),
    )];
    assert_eq!(convert(&local, &tools).len(), 1);
}
