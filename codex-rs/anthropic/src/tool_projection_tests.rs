// How JT's tools become Anthropic tool definitions.

use super::*;
use pretty_assertions::assert_eq;

fn tool(name: &str, description: &str, parameters: Value) -> Tool {
    Tool {
        name: name.to_string(),
        description: description.to_string(),
        parameters,
    }
}

fn schema(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn keeps_projected_tools_identical_across_discovery_orders() {
    let tools = vec![
        tool(
            "zulu_lookup",
            "Look up the last value",
            json!({ "type": "object", "properties": { "value": { "type": "string" } } }),
        ),
        tool(
            "alpha_lookup",
            "Look up the first value",
            json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        ),
    ];
    let first = project_tools(&tools);
    let reversed = project_tools(&tools.iter().rev().cloned().collect::<Vec<_>>());

    assert_eq!(
        first
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha_lookup", "zulu_lookup"]
    );
    assert_eq!(reversed.tools, first.tools);
}

#[test]
fn retains_same_name_duplicates_sorted_by_description() {
    let projection = project_tools(&[
        tool(
            "Read",
            "Zulu",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "Read",
            "Alpha",
            json!({ "type": "object", "properties": {} }),
        ),
    ]);

    let expected_schema = schema(json!({ "type": "object", "properties": {}, "required": [] }));
    assert_eq!(
        projection,
        ToolProjection {
            input_tool_count: 2,
            unavailable_names: BTreeSet::new(),
            tools: vec![
                ProjectedTool {
                    name: "Read".to_string(),
                    description: Some("Alpha".to_string()),
                    input_schema: expected_schema.clone(),
                },
                ProjectedTool {
                    name: "Read".to_string(),
                    description: Some("Zulu".to_string()),
                    input_schema: expected_schema,
                },
            ],
        }
    );
}

#[test]
fn preserves_root_constraints_and_tuple_definitions() {
    for (dialect, definitions_key) in [
        (None, "$defs"),
        (
            Some("http://json-schema.org/draft-07/schema#"),
            "definitions",
        ),
    ] {
        let with_dialect = |mut value: Value| {
            if let (Some(dialect), Value::Object(map)) = (dialect, &mut value) {
                map.insert("$schema".to_string(), json!(dialect));
            }
            value
        };
        let mut parameters = with_dialect(json!({
            "type": "object",
            "properties": { "range": { "$ref": format!("#/{definitions_key}/Range") } },
            "required": ["range"],
            "additionalProperties": false,
            "allOf": [{ "propertyNames": { "enum": ["range"] } }],
        }));
        parameters[definitions_key] = json!({
            "Range": with_dialect(json!({
                "type": "array",
                "items": [{ "type": "integer" }, { "type": "integer" }],
                "additionalItems": false,
            })),
            "Trailing": with_dialect(json!({ "type": "array", "items": [] })),
        });
        let original = parameters.clone();

        let projection =
            project_tools(&[tool("select_range", "Select a range", parameters.clone())]);

        let mut expected = json!({
            "type": "object",
            "properties": parameters["properties"],
            "required": ["range"],
            "additionalProperties": false,
            "allOf": parameters["allOf"],
        });
        expected[definitions_key] = json!({
            "Range": {
                "type": "array",
                "prefixItems": [{ "type": "integer" }, { "type": "integer" }],
                "items": false,
            },
            "Trailing": { "type": "array", "prefixItems": [] },
        });
        assert_eq!(
            Value::Object(projection.tools[0].input_schema.clone()),
            expected,
            "{definitions_key}"
        );
        assert_eq!(parameters, original);
    }
}

#[test]
fn converts_draft07_tuple_items_to_prefix_items() {
    let projection = project_tools(&[tool(
        "Edit",
        "Apply an edit",
        json!({
            "type": "object",
            "properties": {
                "ranges": {
                    "type": "array",
                    "items": [
                        { "type": "integer", "minimum": 0 },
                        { "type": "integer", "minimum": 0 },
                    ],
                    "additionalItems": false,
                },
            },
            "required": ["ranges"],
        }),
    )]);

    assert!(projection.unavailable_names.is_empty());
    assert_eq!(projection.tools.len(), 1);
    assert_eq!(
        Value::Object(projection.tools[0].input_schema.clone()),
        json!({
            "type": "object",
            "properties": {
                "ranges": {
                    "type": "array",
                    "prefixItems": [
                        { "type": "integer", "minimum": 0 },
                        { "type": "integer", "minimum": 0 },
                    ],
                    "items": false,
                },
            },
            "required": ["ranges"],
        })
    );
}

#[test]
fn normalizes_nested_tuple_schemas_without_changing_the_tool() {
    let parameters = json!({
        "type": "object",
        "properties": {
            "patch": {
                "type": "object",
                "properties": {
                    "spans": {
                        "type": "array",
                        "items": [{ "type": "string" }],
                        "additionalItems": { "type": "number" },
                    },
                },
            },
        },
    });
    let tools = [tool("Write", "Write a file", parameters.clone())];

    let projection = project_tools(&tools);

    assert_eq!(
        projection.tools[0].input_schema["properties"]["patch"],
        json!({
            "type": "object",
            "properties": {
                "spans": {
                    "type": "array",
                    "prefixItems": [{ "type": "string" }],
                    "items": { "type": "number" },
                },
            },
        })
    );
    assert_eq!(tools[0].parameters, parameters);
}

#[test]
fn does_not_rewrite_instance_data_that_resembles_a_tuple_schema() {
    let tuple_like_value = json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "items": ["first", "second"],
        "additionalItems": false,
    });
    let projection = project_tools(&[tool(
        "Match",
        "Match a literal value",
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "value": { "const": tuple_like_value, "default": tuple_like_value },
            },
        }),
    )]);

    let schema = &projection.tools[0].input_schema;
    assert_eq!(
        schema["properties"]["value"],
        json!({ "const": tuple_like_value, "default": tuple_like_value })
    );
    assert_eq!(
        schema["$schema"],
        json!("https://json-schema.org/draft/2020-12/schema")
    );
}

#[test]
fn leaves_out_tools_whose_schemas_anthropic_cannot_take() {
    // Unreadable tools beside a healthy one.
    let projection = project_tools(&[
        tool(
            "invalid_required_tool",
            "invalid required",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": "query",
            }),
        ),
        tool("array_root", "not an object", json!({ "type": "array" })),
        tool(
            "healthy_tool",
            "healthy schema",
            json!({
                "type": "object",
                "properties": { "query": { "$ref": "#/$defs/Query" } },
                "$defs": { "Query": { "type": "string", "minLength": 1 } },
                "required": ["query"],
                "additionalProperties": false,
            }),
        ),
    ]);

    assert_eq!(
        projection.unavailable_names,
        BTreeSet::from([
            "array_root".to_string(),
            "invalid_required_tool".to_string()
        ])
    );
    assert_eq!(projection.tools.len(), 1);
    assert_eq!(
        Value::Object(projection.tools[0].input_schema.clone()),
        json!({
            "type": "object",
            "properties": { "query": { "$ref": "#/$defs/Query" } },
            "$defs": { "Query": { "type": "string", "minLength": 1 } },
            "required": ["query"],
            "additionalProperties": false,
        })
    );
}

#[test]
fn forced_choices_must_name_a_projected_tool() {
    let projection = project_tools(&[
        tool("unreadable", "bad", json!("not a schema")),
        tool(
            "healthy",
            "good",
            json!({ "type": "object", "properties": {} }),
        ),
    ]);
    assert_eq!(
        reconcile_tool_choice(
            ToolChoice::Tool {
                name: "unreadable".to_string()
            },
            &projection
        ),
        Err(
            "Anthropic tool_choice requested unavailable tool \"unreadable\" after schema conversion"
                .to_string()
        )
    );
    assert_eq!(
        reconcile_tool_choice(
            ToolChoice::Tool {
                name: "healthy".to_string()
            },
            &projection
        ),
        Ok(Some(ToolChoice::Tool {
            name: "healthy".to_string()
        }))
    );

    let none_survived = project_tools(&[tool("unreadable", "bad", json!(null))]);
    assert_eq!(
        reconcile_tool_choice(ToolChoice::Auto, &none_survived),
        Ok(None)
    );
    assert_eq!(
        reconcile_tool_choice(ToolChoice::Any, &none_survived),
        Err(
            "Anthropic tool_choice requires a tool, but no tools survived schema conversion"
                .to_string()
        )
    );
}

#[test]
fn thinking_turns_forced_choices_into_auto() {
    assert_eq!(
        normalize_tool_choice(true, ToolChoice::Any),
        ToolChoice::Auto
    );
    assert_eq!(
        normalize_tool_choice(
            true,
            ToolChoice::Tool {
                name: "lookup".to_string()
            }
        ),
        ToolChoice::Auto
    );
    assert_eq!(
        normalize_tool_choice(false, ToolChoice::Any),
        ToolChoice::Any
    );
    assert_eq!(
        normalize_tool_choice(true, ToolChoice::None),
        ToolChoice::None
    );
}

#[test]
fn tool_call_ids_keep_word_characters_and_dashes() {
    assert_eq!(normalize_tool_call_id("call_1-a"), "call_1-a");
    assert_eq!(normalize_tool_call_id("fc|item.7"), "fc_item_7");
    assert_eq!(normalize_tool_call_id("a\u{1F600}b"), "a__b");
    assert_eq!(normalize_tool_call_id(&"x".repeat(80)).len(), 64);
}
