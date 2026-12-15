use super::*;
use pretty_assertions::assert_eq;

#[test]
fn missing_types_are_inferred_and_open_objects_stay_open() {
    assert_eq!(
        normalize_tool_schema(
            &json!({ "properties": {
                "mode": { "enum": ["a", "b"] },
                "count": { "anyOf": [{ "type": "null" }, { "type": "integer" }] },
                "meta": { "type": "object" },
                "free": {},
            }}),
            true,
        ),
        json!({
            "properties": {
                "mode": { "enum": ["a", "b"], "type": "string" },
                "count": { "anyOf": [{ "type": "null" }, { "type": "integer" }], "type": "integer" },
                "meta": { "type": "object" },
                "free": { "type": "string" },
            },
            "type": "object",
        })
    );
    assert_eq!(
        normalize_tool_schema(
            &json!({ "type": "object", "additionalProperties": false }),
            false
        ),
        json!({ "type": "object", "additionalProperties": false, "properties": {} })
    );
    assert_eq!(
        normalize_tool_schema(&json!(null), true),
        json!({ "type": "object", "properties": {} })
    );
}
