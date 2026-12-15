use super::*;
use pretty_assertions::assert_eq;

fn normalize(schema: Value) -> Value {
    normalize_tool_parameter_schema(&schema, &ToolSchemaCompat::default())
}

#[test]
fn local_refs_are_inlined_and_definitions_dropped() {
    assert_eq!(
        normalize(json!({
            "type": "object",
            "properties": { "item": { "$ref": "#/$defs/Item", "description": "The item" } },
            "$defs": { "Item": { "type": "object", "properties": { "id": { "type": "string" } } } },
        })),
        json!({
            "type": "object",
            "properties": { "item": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "description": "The item",
            }},
        })
    );
    // A cycle stops at an empty schema.
    assert_eq!(
        normalize(json!({
            "type": "object",
            "properties": { "n": { "$ref": "#/$defs/Node" } },
            "$defs": { "Node": { "type": "object", "properties": { "next": { "$ref": "#/$defs/Node" } } } },
        }))["properties"]["n"]["properties"]["next"],
        json!({})
    );
}

#[test]
fn openapi_nullable_becomes_a_null_type() {
    assert_eq!(
        normalize(json!({ "type": "object", "properties": {
            "a": { "type": "string", "nullable": true, "example": "x" },
            "b": { "enum": ["x"], "nullable": true },
            "c": { "anyOf": [{ "type": "string" }], "nullable": true, "description": "C" },
        }})),
        json!({ "type": "object", "properties": {
            "a": { "type": ["string", "null"] },
            "b": { "enum": ["x", null] },
            "c": { "anyOf": [{ "anyOf": [{ "type": "string" }], "description": "C" }, { "type": "null" }], "description": "C" },
        }})
    );
}

#[test]
fn a_root_union_flattens_into_one_object() {
    assert_eq!(
        normalize(json!({ "anyOf": [
            { "properties": { "kind": { "const": "a" }, "x": { "type": "string" } }, "required": ["kind", "x"] },
            { "properties": { "kind": { "const": "b" } }, "required": ["kind"] },
        ]})),
        json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["a", "b"] },
                "x": { "type": "string" },
            },
            "required": ["kind"],
            "additionalProperties": true,
        })
    );
}

#[test]
fn an_empty_schema_or_bare_properties_get_an_object_root() {
    assert_eq!(
        normalize(json!({})),
        json!({ "type": "object", "properties": {} })
    );
    assert_eq!(
        normalize(json!({ "required": ["a"] })),
        json!({ "type": "object", "properties": {}, "required": ["a"] })
    );
}

#[test]
fn empty_array_items_are_omitted_for_models_that_reject_them() {
    let compat = ToolSchemaCompat {
        omit_empty_array_items: true,
        ..ToolSchemaCompat::default()
    };
    assert_eq!(
        normalize_tool_parameter_schema(
            &json!({ "type": "object", "properties": { "a": { "type": "array", "items": {} } } }),
            &compat,
        ),
        json!({ "type": "object", "properties": { "a": { "type": "array" } } })
    );
}

#[test]
fn strict_compatibility_needs_every_property_required() {
    assert!(is_strict_schema_compatible(
        &json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"] })
    ));
    assert!(!is_strict_schema_compatible(
        &json!({ "type": "object", "properties": { "a": { "type": "string" } } })
    ));
    assert!(!is_strict_schema_compatible(
        &json!({ "type": "object", "properties": { "a": { "type": ["string", "null"] } }, "required": ["a"] })
    ));
}
