//! Tool schemas reshaped for a provider family before the request is built: DeepSeek's unions
//! flattened, and llama.cpp's GBNF subset for the servers that compile grammars.

use codex_protocol::conversation::Tool;
use regress::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::CompletionsModel;
use crate::tool_schema::clean_for_llamacpp_gbnf;

/// Keys that only document a schema.
const ANNOTATION_KEYS: [&str; 9] = [
    "$comment",
    "default",
    "deprecated",
    "description",
    "example",
    "examples",
    "readOnly",
    "title",
    "writeOnly",
];

fn is_null_variant(schema: &Value) -> bool {
    let Value::Object(schema) = schema else {
        return false;
    };
    schema.get("type") == Some(&json!("null"))
        || schema.get("type") == Some(&json!(["null"]))
        || schema.get("const") == Some(&Value::Null)
        || schema.get("enum") == Some(&json!([null]))
}

fn is_object_variant(schema: &Value) -> bool {
    let Value::Object(schema) = schema else {
        return false;
    };
    match schema.get("type") {
        Some(Value::String(kind)) => kind == "object",
        Some(Value::Array(kinds)) => {
            kinds.contains(&json!("object"))
                && kinds.iter().all(|kind| kind == "object" || kind == "null")
        }
        _ => false,
    }
}

fn literal_values(schema: &Map<String, Value>) -> Option<Vec<Value>> {
    let enum_values = match schema.get("enum") {
        Some(Value::Array(values)) => Some(values.clone()),
        _ => None,
    };
    if let Some(constant) = schema.get("const") {
        return Some(match enum_values {
            None => vec![constant.clone()],
            Some(values) if values.contains(constant) => vec![constant.clone()],
            Some(_) => Vec::new(),
        });
    }
    enum_values
}

fn validation_constraints(schema: &Map<String, Value>) -> Map<String, Value> {
    schema
        .iter()
        .filter(|(key, _)| {
            key.as_str() != "const"
                && key.as_str() != "enum"
                && !ANNOTATION_KEYS.contains(&key.as_str())
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Two property schemas that differ only by their literals pool them.
fn pool_literal_enum(left: &Value, right: &Value) -> Option<Value> {
    let (Value::Object(left), Value::Object(right)) = (left, right) else {
        return None;
    };
    let (left_values, right_values) = (literal_values(left)?, literal_values(right)?);
    if validation_constraints(left) != validation_constraints(right) {
        return None;
    }
    let mut values: Vec<Value> = Vec::new();
    for value in left_values.into_iter().chain(right_values) {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    if values.is_empty() {
        return None;
    }
    let mut merged = left.clone();
    merged.insert("enum".to_string(), Value::Array(values));
    merged.remove("const");
    Some(Value::Object(merged))
}

fn accepts_undeclared_key(variant: &Map<String, Value>, key: &str) -> bool {
    if let Some(Value::Object(declared)) = variant.get("properties")
        && declared.contains_key(key)
    {
        return false;
    }
    if variant.get("additionalProperties") != Some(&Value::Bool(false)) {
        return true;
    }
    let Some(Value::Object(patterns)) = variant.get("patternProperties") else {
        return false;
    };
    // Schema patterns use JavaScript RegExp semantics without the Unicode flag.
    let key: Vec<u16> = key.encode_utf16().collect();
    patterns.keys().any(|pattern| {
        Regex::from_unicode(
            pattern.encode_utf16().map(u32::from),
            regress::Flags::default(),
        )
        .is_ok_and(|pattern| pattern.find_from_ucs2(&key, /*start*/ 0).next().is_some())
    })
}

fn annotations_only(schema: &Value) -> Value {
    let Value::Object(schema) = schema else {
        return json!({});
    };
    Value::Object(
        schema
            .iter()
            .filter(|(key, _)| ANNOTATION_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// A union of object schemas as one object: every variant's properties, the requirements they
/// share.
fn flatten_object_variants(variants: &[&Map<String, Value>]) -> Option<Value> {
    let mut properties: Map<String, Value> = Map::new();
    let mut required: Option<Vec<Value>> = None;
    for variant in variants {
        let Some(Value::Object(variant_properties)) = variant.get("properties") else {
            return None;
        };
        for (key, value) in variant_properties {
            match properties.get(key) {
                None => {
                    properties.insert(key.clone(), value.clone());
                }
                Some(existing) if existing == value => {}
                Some(existing) => {
                    if let Some(pooled) = pool_literal_enum(existing, value) {
                        properties.insert(key.clone(), pooled);
                    }
                }
            }
        }
        let variant_required: Vec<Value> = match variant.get("required") {
            Some(Value::Array(keys)) => {
                keys.iter().filter(|key| key.is_string()).cloned().collect()
            }
            _ => Vec::new(),
        };
        required = Some(match required {
            None => variant_required,
            Some(required) => required
                .into_iter()
                .filter(|key| variant_required.contains(key))
                .collect(),
        });
    }
    let keys: Vec<String> = properties.keys().cloned().collect();
    for key in keys {
        if variants
            .iter()
            .any(|variant| accepts_undeclared_key(variant, &key))
            && let Some(value) = properties.get(&key).map(annotations_only)
        {
            properties.insert(key, value);
        }
    }
    let mut flattened = Map::new();
    flattened.insert("type".to_string(), json!("object"));
    flattened.insert("properties".to_string(), Value::Object(properties));
    if let Some(required) = required.filter(|required| !required.is_empty()) {
        flattened.insert("required".to_string(), Value::Array(required));
    }
    Some(Value::Object(flattened))
}

/// DeepSeek rejects `anyOf` and `oneOf`: each union becomes its closest accepted shape.
fn normalize_deepseek_schema(schema: &Value) -> Value {
    let record = match schema {
        Value::Array(entries) => {
            return Value::Array(entries.iter().map(normalize_deepseek_schema).collect());
        }
        Value::Object(record) => record,
        _ => return schema.clone(),
    };
    let union_key = ["anyOf", "oneOf"]
        .into_iter()
        .find(|key| matches!(record.get(*key), Some(Value::Array(_))));
    let normalized: Map<String, Value> = record
        .iter()
        .filter(|(key, _)| Some(key.as_str()) != union_key)
        .map(|(key, value)| (key.clone(), normalize_deepseek_schema(value)))
        .collect();
    let Some(union_key) = union_key else {
        return Value::Object(normalized);
    };
    let variants: Vec<Value> = match record.get(union_key) {
        Some(Value::Array(variants)) => variants.iter().map(normalize_deepseek_schema).collect(),
        _ => Vec::new(),
    };
    let non_null: Vec<&Value> = variants
        .iter()
        .filter(|entry| !is_null_variant(entry))
        .collect();
    let has_null = non_null.len() < variants.len()
        || non_null.iter().any(|entry| {
            let Value::Object(entry) = entry else {
                return false;
            };
            if !is_object_variant(&Value::Object(entry.clone()))
                || !matches!(entry.get("type"), Some(Value::Array(kinds)) if kinds.contains(&json!("null")))
            {
                return false;
            }
            literal_values(entry).is_none_or(|literals| literals.contains(&Value::Null))
        });
    // String-const unions stay a flat string enum, so every literal remains selectable.
    if non_null.len() > 1
        && non_null
            .iter()
            .all(|entry| entry.get("const").is_some_and(Value::is_string))
    {
        let mut merged = normalized;
        merged.insert("type".to_string(), json!("string"));
        merged.insert(
            "enum".to_string(),
            Value::Array(
                non_null
                    .iter()
                    .filter_map(|entry| entry.get("const").cloned())
                    .collect(),
            ),
        );
        if has_null {
            merged.insert("nullable".to_string(), json!(true));
        }
        return Value::Object(merged);
    }
    let all_objects = !non_null.is_empty() && non_null.iter().all(|entry| is_object_variant(entry));
    let selected = if non_null.len() > 1 && all_objects {
        let objects: Vec<&Map<String, Value>> = non_null
            .iter()
            .filter_map(|entry| entry.as_object())
            .collect();
        flatten_object_variants(&objects).or_else(|| non_null.first().map(|entry| (*entry).clone()))
    } else {
        non_null
            .first()
            .map(|entry| (*entry).clone())
            .or_else(|| variants.first().cloned())
    };
    let Some(Value::Object(selected)) = selected else {
        return Value::Object(normalized);
    };
    let nullable_object = has_null && all_objects;
    let mut merged = selected.clone();
    if nullable_object {
        // Branch constraints are lifted before the outer schema's restrictions apply.
        merged.insert("type".to_string(), json!(["object", "null"]));
        if let Some(mut literals) = literal_values(&selected) {
            if !literals.contains(&Value::Null) {
                literals.push(Value::Null);
            }
            merged.insert("enum".to_string(), Value::Array(literals));
            merged.remove("const");
        }
    }
    merged.extend(normalized);
    if has_null && !nullable_object {
        merged.insert("nullable".to_string(), json!(true));
    }
    Value::Object(merged)
}

/// The request's tools as the model's provider family takes them; none when it takes them as
/// they are.
pub(crate) fn normalize_tool_schemas(
    model: &CompletionsModel,
    tools: &[Tool],
) -> Option<Vec<Tool>> {
    let normalize: fn(&Value) -> Value = match model.provider.as_str() {
        "deepseek" => normalize_deepseek_schema,
        "llama-cpp" | "lmstudio" | "ollama" | "ollama-cloud" => clean_for_llamacpp_gbnf,
        _ => return None,
    };
    Some(
        tools
            .iter()
            .map(|tool| match &tool.parameters {
                Value::Object(_) => Tool {
                    parameters: normalize(&tool.parameters),
                    ..tool.clone()
                },
                _ => tool.clone(),
            })
            .collect(),
    )
}

#[cfg(test)]
#[path = "tool_schemas_tests.rs"]
mod tests;
