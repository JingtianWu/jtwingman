use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn unsupported_keywords_go_and_references_are_inlined() {
    let schema = json!({
        "type": "object",
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "additionalProperties": false,
        "properties": {
            "path": { "type": "string", "minLength": 1, "description": "A path" },
            "mode": { "$ref": "#/$defs/mode", "description": "How" },
        },
        "required": ["path", "missing"],
        "$defs": { "mode": { "type": "string", "enum": ["r", "w"] } },
    });
    assert_eq!(
        clean_schema_for_gemini(&schema),
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "A path" },
                "mode": { "type": "string", "enum": ["r", "w"], "description": "How" },
            },
            "required": ["path"],
        })
    );
}

#[test]
fn unions_flatten_for_gemini() {
    // A literal union becomes a string enum of its values.
    assert_eq!(
        clean_schema_for_gemini(&json!({
            "anyOf": [{ "type": "integer", "const": 1 }, { "type": "integer", "const": 2 }],
            "description": "Level",
        })),
        json!({ "type": "integer", "enum": ["1", "2"], "description": "Level" })
    );
    // A nullable value loses its null variant.
    assert_eq!(
        clean_schema_for_gemini(&json!({ "anyOf": [{ "type": "string" }, { "type": "null" }] })),
        json!({ "type": "string" })
    );
    assert_eq!(
        clean_schema_for_gemini(&json!({ "type": ["string", "null"] })),
        json!({ "type": "string" })
    );
    // An unsimplifiable union falls back to a representative type.
    assert_eq!(
        clean_schema_for_gemini(&json!({
            "oneOf": [{ "type": "string" }, { "type": "number" }],
            "title": "Value",
        })),
        json!({ "type": "string", "title": "Value" })
    );
}

#[test]
fn a_reference_cycle_ends_in_an_empty_schema() {
    let schema = json!({
        "$defs": { "node": { "type": "object", "properties": { "next": { "$ref": "#/$defs/node" } } } },
        "$ref": "#/$defs/node",
    });
    assert_eq!(
        clean_schema_for_gemini(&schema),
        json!({ "type": "object", "properties": { "next": {} } })
    );
}
