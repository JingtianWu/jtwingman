use super::*;
use crate::request::RequestOptions;
use crate::request::build_request;
use crate::test_support::model;
use crate::test_support::user;
use codex_protocol::conversation::Context;
use pretty_assertions::assert_eq;

fn normalized(provider: &str, parameters: Value) -> Value {
    let tool = Tool {
        name: "t".to_string(),
        description: String::new(),
        parameters,
    };
    normalize_tool_schemas(
        &model(provider, "m", "https://example.com/v1", "default"),
        &[tool],
    )
    .and_then(|tools| tools.into_iter().next())
    .map(|tool| tool.parameters)
    .unwrap_or_default()
}

#[test]
fn deepseek_unions_become_enums_nullables_and_merged_objects() {
    assert_eq!(
        normalized(
            "deepseek",
            json!({ "type": "object", "properties": {
                "mode": { "anyOf": [{ "const": "a" }, { "const": "b" }, { "type": "null" }], "description": "M" },
                "count": { "oneOf": [{ "type": "integer" }, { "type": "null" }] },
            }}),
        ),
        json!({ "type": "object", "properties": {
            "mode": { "description": "M", "type": "string", "enum": ["a", "b"], "nullable": true },
            "count": { "type": "integer", "nullable": true },
        }})
    );
    assert_eq!(
        normalized(
            "deepseek",
            json!({ "anyOf": [
                { "type": "object", "properties": { "kind": { "enum": ["page"] }, "id": { "type": "string" } }, "required": ["kind", "id"], "additionalProperties": false },
                { "type": "object", "properties": { "kind": { "enum": ["db"] } }, "required": ["kind"], "additionalProperties": false },
            ]}),
        ),
        json!({
            "type": "object",
            "properties": { "kind": { "enum": ["page", "db"] }, "id": { "type": "string" } },
            "required": ["kind"],
        })
    );
}

#[test]
fn grammar_servers_lose_patterns_and_long_length_limits() {
    let schema = json!({ "type": "object", "properties": {
        "pattern": { "type": "string", "pattern": "^a", "maxLength": 5000 },
    }});
    let cleaned = json!({ "type": "object", "properties": { "pattern": { "type": "string" } } });
    for provider in ["llama-cpp", "lmstudio", "ollama"] {
        assert_eq!(normalized(provider, schema.clone()), cleaned, "{provider}");
    }
    assert_eq!(normalized("groq", schema), Value::Null);
}

#[test]
fn deepseek_request_preserves_keys_accepted_by_javascript_patterns() {
    for (pattern, key, accepts) in [
        ("^(?!reserved$).*", "b", true),
        (r"^(b)\1$", "bb", true),
        (r"^\q$", "q", true),
        ("^..$", "😀", true),
        ("^😀$", "😀", true),
        ("^b$", "b", true),
        ("^(?!reserved$).*", "reserved", false),
        ("^.$", "😀", false),
        ("[", "b", false),
    ] {
        let context = Context {
            system_prompt: None,
            messages: vec![user("Use the tool")],
            tools: Some(vec![Tool {
                name: "t".to_string(),
                description: "Patterned alternatives".to_string(),
                parameters: json!({"type": "object", "properties": {
                    "parent": {"anyOf": [
                        {
                            "type": "object",
                            "properties": {"a": {"type": "string"}},
                            "patternProperties": {(pattern): {"type": "object"}},
                            "additionalProperties": false,
                        },
                        {
                            "type": "object",
                            "properties": {(key): {"type": "string", "description": "Alternative"}},
                            "additionalProperties": false,
                        },
                    ]},
                }}),
            }]),
        };
        let original = context.clone();
        let request = build_request(
            &model(
                "deepseek",
                "m",
                "https://api.deepseek.com",
                "deepseek-native",
            ),
            &context,
            &RequestOptions::default(),
        )
        .expect("request builds");
        let property = if accepts {
            json!({"description": "Alternative"})
        } else {
            json!({"type": "string", "description": "Alternative"})
        };
        assert_eq!(
            request.payload["tools"],
            json!([{"type": "function", "function": {
                "name": "t",
                "description": "Patterned alternatives",
                "parameters": {"type": "object", "properties": {
                    "parent": {"type": "object", "properties": {
                        "a": {"type": "string"}, (key): property,
                    }},
                }},
            }}]),
            "pattern {pattern:?}, key {key:?}",
        );
        assert_eq!(context, original);
    }
}
