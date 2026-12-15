//! Tool parameters in the shape Ollama's native chat expects.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

fn inferred_type(schema: &Map<String, Value>) -> Option<String> {
    if matches!(schema.get("properties"), Some(Value::Object(_))) {
        return Some("object".to_string());
    }
    if schema.get("items").is_some_and(|items| !items.is_null()) {
        return Some("array".to_string());
    }
    if let Some(Value::Array(values)) = schema.get("enum") {
        let values: Vec<&Value> = values.iter().filter(|value| !value.is_null()).collect();
        if !values.is_empty() {
            if values.iter().all(|value| value.is_string()) {
                return Some("string".to_string());
            }
            if values.iter().all(|value| value.is_number()) {
                return Some("number".to_string());
            }
            if values.iter().all(|value| value.is_boolean()) {
                return Some("boolean".to_string());
            }
        }
    }
    for key in ["anyOf", "oneOf"] {
        let Some(Value::Array(variants)) = schema.get(key) else {
            continue;
        };
        for variant in variants.iter().filter_map(Value::as_object) {
            match variant.get("type") {
                Some(Value::String(kind)) if kind != "null" => return Some(kind.clone()),
                Some(Value::Array(kinds)) => {
                    if let Some(kind) = kinds
                        .iter()
                        .filter_map(Value::as_str)
                        .find(|kind| *kind != "null")
                    {
                        return Some(kind.to_string());
                    }
                }
                _ => {}
            }
            if let Some(kind) = inferred_type(variant) {
                return Some(kind);
            }
        }
    }
    None
}

pub(crate) fn normalize_tool_schema(schema: &Value, is_root: bool) -> Value {
    let Value::Object(schema) = schema else {
        return json!({ "type": "object", "properties": {} });
    };
    let mut normalized = Map::new();
    for (key, value) in schema {
        let next = match (key.as_str(), value) {
            ("properties", Value::Object(properties)) => Value::Object(
                properties
                    .iter()
                    .map(|(name, property)| (name.clone(), normalize_tool_schema(property, false)))
                    .collect(),
            ),
            ("items", Value::Array(items)) => Value::Array(
                items
                    .iter()
                    .map(|item| normalize_tool_schema(item, false))
                    .collect(),
            ),
            ("items", item) => normalize_tool_schema(item, false),
            ("anyOf" | "oneOf" | "allOf", Value::Array(variants)) => Value::Array(
                variants
                    .iter()
                    .map(|variant| normalize_tool_schema(variant, false))
                    .collect(),
            ),
            _ => value.clone(),
        };
        normalized.insert(key.clone(), next);
    }
    let has_type = match normalized.get("type") {
        Some(Value::String(_)) => true,
        Some(Value::Array(kinds)) => kinds
            .iter()
            .any(|kind| kind.as_str().is_some_and(|kind| kind != "null")),
        _ => false,
    };
    if !has_type {
        let kind = inferred_type(&normalized)
            .unwrap_or_else(|| if is_root { "object" } else { "string" }.to_string());
        normalized.insert("type".to_string(), json!(kind));
    }
    // Nested open objects keep no empty property map; Ollama then sends empty arguments.
    let free_form = (normalized.get("additionalProperties") != Some(&Value::Bool(false))
        && (!is_root || normalized.contains_key("additionalProperties")))
        || matches!(normalized.get("patternProperties"), Some(Value::Object(_)));
    if normalized.get("type") == Some(&json!("object"))
        && !matches!(normalized.get("properties"), Some(Value::Object(_)))
        && !free_form
    {
        normalized.insert("properties".to_string(), json!({}));
    }
    Value::Object(normalized)
}

#[cfg(test)]
#[path = "tool_schema_tests.rs"]
mod tests;
