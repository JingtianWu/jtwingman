//! Tool schemas in the JSON Schema subset Gemini accepts: unsupported keywords dropped, local
//! references inlined, literal unions flattened into string enums, nullable unions collapsed, and
//! `required` held to the declared properties.

use std::collections::BTreeSet;
use std::collections::HashMap;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// Keywords Gemini's schema validation rejects.
const UNSUPPORTED_KEYWORDS: [&str; 22] = [
    "~optional",
    "patternProperties",
    "additionalProperties",
    "$schema",
    "$id",
    "$ref",
    "$defs",
    "definitions",
    "examples",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "multipleOf",
    "pattern",
    "format",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "not",
];
const META_KEYS: [&str; 3] = ["description", "title", "default"];

fn is_unsupported(key: &str) -> bool {
    UNSUPPORTED_KEYWORDS.contains(&key)
}

fn copy_meta(from: &Map<String, Value>, to: &mut Map<String, Value>) {
    for key in META_KEYS {
        if let Some(value) = from.get(key) {
            to.insert(key.to_string(), value.clone());
        }
    }
}

/// Gemini takes enum entries as strings, whatever the declared type.
fn enum_values(values: &[Value]) -> Option<Vec<Value>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => {
                if number.as_f64().is_some_and(f64::is_finite) {
                    number.to_string()
                } else {
                    continue;
                }
            }
            Value::Bool(flag) => flag.to_string(),
            _ => continue,
        };
        if seen.insert(text.clone()) {
            out.push(Value::String(text));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A union of literals of one type as an enum.
fn flatten_literal_union(variants: &[Value]) -> Option<(String, Vec<Value>)> {
    let mut values = Vec::new();
    let mut common: Option<String> = None;
    for variant in variants {
        let variant = variant.as_object()?;
        let literal = match (variant.get("const"), variant.get("enum")) {
            (Some(value), _) => value.clone(),
            (None, Some(Value::Array(entries))) if entries.len() == 1 => entries[0].clone(),
            _ => return None,
        };
        let kind = variant.get("type")?.as_str()?.to_string();
        match &common {
            None => common = Some(kind),
            Some(existing) if *existing != kind => return None,
            Some(_) => {}
        }
        values.push(literal);
    }
    Some((common?, values)).filter(|(_, values)| !values.is_empty())
}

fn is_null_schema(variant: &Value) -> bool {
    let Some(record) = variant.as_object() else {
        return false;
    };
    if record.get("const") == Some(&Value::Null) {
        return true;
    }
    if let Some(Value::Array(entries)) = record.get("enum")
        && entries.len() == 1
    {
        return entries[0].is_null();
    }
    match record.get("type") {
        Some(Value::String(kind)) => kind == "null",
        Some(Value::Array(kinds)) => kinds.len() == 1 && kinds[0] == json!("null"),
        _ => false,
    }
}

enum Union {
    Simplified(Value),
    Variants(Vec<Value>),
}

/// Drops null variants, flattens literal unions, and unwraps a lone non-null variant.
fn simplify_union(obj: &Map<String, Value>, variants: Vec<Value>) -> Union {
    let non_null: Vec<Value> = variants
        .iter()
        .filter(|variant| !is_null_schema(variant))
        .cloned()
        .collect();
    let stripped = non_null.len() != variants.len();
    if let Some((kind, values)) = flatten_literal_union(&non_null) {
        let mut result = Map::from_iter([
            ("type".to_string(), json!(kind)),
            ("enum".to_string(), Value::Array(values)),
        ]);
        copy_meta(obj, &mut result);
        return Union::Simplified(Value::Object(result));
    }
    if stripped && non_null.len() == 1 {
        let lone = non_null.into_iter().next().unwrap_or(Value::Null);
        return Union::Simplified(match lone {
            Value::Object(mut lone) => {
                copy_meta(obj, &mut lone);
                Value::Object(lone)
            }
            other => other,
        });
    }
    Union::Variants(if stripped { non_null } else { variants })
}

/// `required` names only declared properties, and none is sent empty.
fn sanitize_required(mut schema: Map<String, Value>) -> Map<String, Value> {
    let Some(Value::Array(required)) = schema.get("required") else {
        return schema;
    };
    let Some(Value::Object(properties)) = schema.get("properties") else {
        if schema.get("type") == Some(&json!("object")) {
            schema.remove("required");
        }
        return schema;
    };
    let kept: Vec<Value> = required
        .iter()
        .filter(|key| key.as_str().is_some_and(|key| properties.contains_key(key)))
        .cloned()
        .collect();
    if kept.is_empty() {
        schema.remove("required");
    } else {
        schema.insert("required".to_string(), Value::Array(kept));
    }
    schema
}

/// A representative type for a union Gemini cannot take.
fn flatten_union_fallback(
    obj: &Map<String, Value>,
    variants: &[Value],
) -> Option<Map<String, Value>> {
    let objects: Vec<&Map<String, Value>> = variants.iter().filter_map(Value::as_object).collect();
    let first = objects.first()?;
    let kinds: BTreeSet<String> = objects
        .iter()
        .filter_map(|variant| variant.get("type").map(Value::to_string))
        .collect();
    let kind = if kinds.len() == 1 {
        objects
            .iter()
            .find_map(|variant| variant.get("type").cloned())
    } else {
        first.get("type").cloned()
    };
    let mut merged = if objects.len() == 1 {
        (*first).clone()
    } else {
        match kind {
            Some(kind) if !kind.is_null() => Map::from_iter([("type".to_string(), kind)]),
            _ => Map::new(),
        }
    };
    copy_meta(obj, &mut merged);
    Some(merged)
}

type Defs = HashMap<String, Value>;

fn extend_defs(defs: &Defs, schema: &Map<String, Value>) -> Defs {
    let mut next = defs.clone();
    for key in ["$defs", "definitions"] {
        if let Some(Value::Object(entries)) = schema.get(key) {
            for (name, value) in entries {
                next.insert(name.clone(), value.clone());
            }
        }
    }
    next
}

fn resolve_local_ref<'a>(reference: &str, defs: &'a Defs) -> Option<&'a Value> {
    let name = reference
        .strip_prefix("#/$defs/")
        .or_else(|| reference.strip_prefix("#/definitions/"))?;
    let name = name.replace("~1", "/").replace("~0", "~");
    if name.is_empty() {
        return None;
    }
    defs.get(&name)
}

fn clean_array(values: &[Value], defs: &Defs, refs: &BTreeSet<String>) -> Vec<Value> {
    values
        .iter()
        .map(|value| clean(value, defs, refs))
        .collect()
}

fn clean(schema: &Value, defs: &Defs, refs: &BTreeSet<String>) -> Value {
    let obj = match schema {
        Value::Array(values) => return Value::Array(clean_array(values, defs, refs)),
        Value::Object(obj) => obj,
        other => return other.clone(),
    };
    let defs = extend_defs(defs, obj);
    if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
        if refs.contains(reference) {
            return json!({});
        }
        if let Some(resolved) = resolve_local_ref(reference, &defs) {
            let mut nested = refs.clone();
            nested.insert(reference.to_string());
            return match clean(resolved, &defs, &nested) {
                Value::Object(mut cleaned) => {
                    copy_meta(obj, &mut cleaned);
                    Value::Object(cleaned)
                }
                other => other,
            };
        }
        let mut result = Map::new();
        copy_meta(obj, &mut result);
        return Value::Object(result);
    }

    let mut any_of = match obj.get("anyOf") {
        Some(Value::Array(variants)) => Some(clean_array(variants, &defs, refs)),
        _ => None,
    };
    let mut one_of = match obj.get("oneOf") {
        Some(Value::Array(variants)) => Some(clean_array(variants, &defs, refs)),
        _ => None,
    };
    let union = any_of.is_some() || one_of.is_some();
    if let Some(variants) = any_of.take() {
        match simplify_union(obj, variants) {
            Union::Simplified(value) => return value,
            Union::Variants(variants) => any_of = Some(variants),
        }
    }
    if let Some(variants) = one_of.take() {
        match simplify_union(obj, variants) {
            Union::Simplified(value) => return value,
            Union::Variants(variants) => one_of = Some(variants),
        }
    }

    let mut cleaned = Map::new();
    for (key, value) in obj {
        if is_unsupported(key) {
            continue;
        }
        match key.as_str() {
            "const" | "enum" => {
                let values = match (key.as_str(), value) {
                    ("const", value) => vec![value.clone()],
                    (_, Value::Array(values)) => values.clone(),
                    _ => Vec::new(),
                };
                if let Some(values) = enum_values(&values) {
                    cleaned.insert("enum".to_string(), Value::Array(values));
                }
            }
            "required" if value.as_array().is_some_and(Vec::is_empty) => {}
            "type" if union => {}
            "type"
                if value
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().all(Value::is_string)) =>
            {
                let kinds: Vec<Value> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|kind| kind.as_str() != Some("null"))
                    .cloned()
                    .collect();
                cleaned.insert(
                    "type".to_string(),
                    if kinds.len() == 1 {
                        kinds[0].clone()
                    } else {
                        Value::Array(kinds)
                    },
                );
            }
            "properties" => {
                let properties = match value {
                    Value::Object(properties) => properties
                        .iter()
                        .map(|(name, schema)| (name.clone(), clean(schema, &defs, refs)))
                        .collect(),
                    // A malformed property map becomes an empty one.
                    _ => Map::new(),
                };
                cleaned.insert(key.clone(), Value::Object(properties));
            }
            "items" if !value.is_null() => {
                let items = match value {
                    Value::Array(values) => Value::Array(clean_array(values, &defs, refs)),
                    Value::Object(_) => clean(value, &defs, refs),
                    other => other.clone(),
                };
                cleaned.insert(key.clone(), items);
            }
            "anyOf" if value.is_array() => {
                cleaned.insert(
                    key.clone(),
                    Value::Array(any_of.clone().unwrap_or_default()),
                );
            }
            "oneOf" if value.is_array() => {
                cleaned.insert(
                    key.clone(),
                    Value::Array(one_of.clone().unwrap_or_default()),
                );
            }
            "allOf" if value.is_array() => {
                let values = value.as_array().map(Vec::as_slice).unwrap_or_default();
                cleaned.insert(key.clone(), Value::Array(clean_array(values, &defs, refs)));
            }
            _ => {
                cleaned.insert(key.clone(), value.clone());
            }
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(variants)) = cleaned.get(key)
            && let Some(flattened) = flatten_union_fallback(&cleaned, variants)
        {
            return Value::Object(sanitize_required(flattened));
        }
    }
    Value::Object(sanitize_required(cleaned))
}

/// A tool's parameter schema as Gemini accepts it.
pub fn clean_schema_for_gemini(schema: &Value) -> Value {
    clean(schema, &Defs::new(), &BTreeSet::new())
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
