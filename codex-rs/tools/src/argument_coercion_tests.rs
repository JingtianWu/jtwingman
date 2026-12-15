use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn coerced(schema: Value, arguments: Value) -> Value {
    coerce_tool_arguments(&schema, &arguments.to_string())
        .map(|text| serde_json::from_str(&text).expect("json"))
        .unwrap_or(arguments)
}

#[test]
fn a_list_or_number_sent_as_a_string_takes_the_schemas_type() {
    let schema = json!({
        "type": "object",
        "properties": {
            "paths": { "type": "array", "items": { "type": "string" } },
            "limit": { "type": "integer" },
            "ratio": { "type": "number" },
            "recursive": { "type": "boolean" },
            "options": { "type": "object", "properties": { "depth": { "type": "integer" } } },
            "name": { "type": "string" }
        }
    });
    assert_eq!(
        coerced(
            schema,
            json!({
                "paths": "[\"a.txt\", \"b.txt\"]",
                "limit": "10",
                "ratio": " 0.5 ",
                "recursive": "true",
                "options": "{\"depth\": \"2\"}",
                "name": 7
            })
        ),
        json!({
            "paths": ["a.txt", "b.txt"],
            "limit": 10,
            "ratio": 0.5,
            "recursive": true,
            "options": { "depth": 2 },
            "name": "7"
        })
    );
}

#[test]
fn values_that_cannot_be_fitted_stay_for_the_tool_to_refuse() {
    let schema = json!({
        "type": "object",
        "properties": {
            "paths": { "type": "array" },
            "limit": { "type": "integer" },
            "flag": { "type": "boolean" }
        }
    });
    let arguments = json!({ "paths": "not json", "limit": "1.5", "flag": "yes" });
    assert_eq!(coerce_tool_arguments(&schema, &arguments.to_string()), None);
    // A JSON string of the wrong shape is not taken either.
    assert_eq!(
        coerce_tool_arguments(&schema, &json!({ "paths": "{\"a\": 1}" }).to_string()),
        None
    );
    // Text that is not JSON at all is left to the tool.
    assert_eq!(coerce_tool_arguments(&schema, "{not json"), None);
}

#[test]
fn unions_take_the_first_member_the_value_fits_and_keep_null_where_allowed() {
    let schema = json!({
        "type": "object",
        "properties": {
            "count": { "anyOf": [{ "type": "integer" }, { "type": "string" }] },
            "note": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
            "items": { "type": ["array", "null"], "items": { "type": "number" } }
        }
    });
    assert_eq!(
        coerced(
            schema,
            json!({ "count": "3", "note": null, "items": "[\"1\", 2]" })
        ),
        json!({ "count": 3, "note": null, "items": [1, 2] })
    );
}

#[test]
fn references_to_definitions_are_followed() {
    let schema = json!({
        "type": "object",
        "$defs": { "Point": { "type": "object", "properties": { "x": { "type": "number" } } } },
        "properties": {
            "points": { "type": "array", "items": { "$ref": "#/$defs/Point" } }
        }
    });
    assert_eq!(
        coerced(schema, json!({ "points": "[{\"x\": \"1.25\"}]" })),
        json!({ "points": [{ "x": 1.25 }] })
    );
}

#[test]
fn arguments_already_right_are_left_alone() {
    let schema = json!({
        "type": "object",
        "properties": { "paths": { "type": "array" }, "limit": { "type": "integer" } }
    });
    assert_eq!(
        coerce_tool_arguments(&schema, &json!({ "paths": ["a"], "limit": 2 }).to_string()),
        None
    );
}

#[test]
fn null_stays_null_as_the_argument_left_out() {
    let schema = json!({
        "type": "object",
        "properties": {
            "detail": { "type": "string" },
            "limit": { "type": "integer" },
            "flag": { "type": "boolean" }
        }
    });
    let arguments = json!({ "detail": null, "limit": null, "flag": null });
    assert_eq!(coerce_tool_arguments(&schema, &arguments.to_string()), None);
}
