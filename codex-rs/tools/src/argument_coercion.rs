//! A model's tool arguments fitted to the tool's JSON schema before the call, whichever provider
//! sent them: a list or object sent as a JSON string is parsed, a number sent as a string read,
//! and so on through properties, items and unions. A value that cannot be fitted is left as it
//! came, for the tool to refuse.

use serde_json::Map;
use serde_json::Value;

/// The longest string read as JSON for an array or object.
const MAX_JSON_COERCE_LENGTH: usize = 64 * 1024;

/// `arguments` fitted to `schema`, when that changes them.
pub fn coerce_tool_arguments(schema: &Value, arguments: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    let coerced = coerce(parsed.clone(), schema, Some(schema), &mut Vec::new());
    (coerced != parsed).then(|| coerced.to_string())
}

fn has_scope(schema: &Map<String, Value>) -> bool {
    ["$id", "id", "$defs", "definitions"]
        .iter()
        .any(|key| schema.contains_key(*key))
}

/// The root definition a `#/$defs/<name>` or `#/definitions/<name>` reference names.
fn resolve_ref<'a>(schema: &Map<String, Value>, root: Option<&'a Value>) -> Option<&'a Value> {
    let reference = schema.get("$ref")?.as_str()?;
    if has_scope(schema) {
        return None;
    }
    let (table, name) = reference
        .strip_prefix("#/$defs/")
        .map(|name| ("$defs", name))
        .or_else(|| {
            reference
                .strip_prefix("#/definitions/")
                .map(|name| ("definitions", name))
        })?;
    if name.contains('/') {
        return None;
    }
    let name = name.replace("~1", "/").replace("~0", "~");
    let target = root?.get(table)?.get(&name)?;
    target
        .as_object()
        .filter(|target| !has_scope(target))
        .map(|_| target)
}

fn schema_types(schema: &Value, root: Option<&Value>) -> Vec<String> {
    let mut schema = schema;
    let mut seen = Vec::new();
    while let Some(object) = schema.as_object() {
        if object.contains_key("type") || seen.contains(&(schema as *const Value)) {
            break;
        }
        seen.push(schema as *const Value);
        let Some(target) = resolve_ref(object, root) else {
            break;
        };
        schema = target;
    }
    match schema.get("type") {
        Some(Value::String(kind)) => vec![kind.clone()],
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn matches_type(value: &Value, kind: &str) -> bool {
    match kind {
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "null" => value.is_null(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

/// A JSON number written as a string, as JSON's own grammar reads it.
fn parse_number(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            (digits(whole) && (fraction.is_empty() || digits(fraction)))
                || (whole.is_empty() && digits(fraction))
        }
        None => digits(mantissa),
    };
    let exponent_ok = exponent
        .is_none_or(|exponent| digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)));
    if !mantissa_ok || !exponent_ok {
        return None;
    }
    let number: f64 = trimmed.trim_start_matches('+').parse().ok()?;
    if !number.is_finite() {
        return None;
    }
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        return Some(Value::from(number as i64));
    }
    serde_json::Number::from_f64(number).map(Value::Number)
}

/// `value` as `kind`, when it can be read as one. A `null` stays: JT's tools read it as the
/// argument left out.
fn coerce_primitive(value: &Value, kind: &str) -> Option<Value> {
    match (kind, value) {
        ("number" | "integer", Value::String(text)) => parse_number(text)
            .filter(|number| kind == "number" || number.is_i64() || number.is_u64()),
        ("number" | "integer", Value::Bool(flag)) => Some(Value::from(u8::from(*flag))),
        ("boolean", Value::String(text)) if text == "true" => Some(Value::Bool(true)),
        ("boolean", Value::String(text)) if text == "false" => Some(Value::Bool(false)),
        ("boolean", Value::Number(number)) if number.as_f64() == Some(1.0) => {
            Some(Value::Bool(true))
        }
        ("boolean", Value::Number(number)) if number.as_f64() == Some(0.0) => {
            Some(Value::Bool(false))
        }
        ("string", Value::Number(number)) => Some(Value::String(number.to_string())),
        ("string", Value::Bool(flag)) => Some(Value::String(flag.to_string())),
        ("array" | "object", Value::String(text))
            if !text.trim().is_empty() && text.len() <= MAX_JSON_COERCE_LENGTH =>
        {
            serde_json::from_str::<Value>(text)
                .ok()
                .filter(|parsed| matches_type(parsed, kind))
        }
        ("null", Value::String(text)) if text.is_empty() => Some(Value::Null),
        ("null", Value::Bool(false)) => Some(Value::Null),
        ("null", Value::Number(number)) if number.as_f64() == Some(0.0) => Some(Value::Null),
        _ => None,
    }
}

/// Whether `value` meets `schema`, with the root's definitions in reach.
fn validates(value: &Value, schema: &Value, root: Option<&Value>) -> bool {
    let scoped = schema.as_object().is_some_and(has_scope);
    let checked = match root.filter(|_| !scoped) {
        Some(root) => serde_json::json!({
            "$defs": root.get("$defs").cloned().unwrap_or(Value::Object(Map::new())),
            "definitions": root.get("definitions").cloned().unwrap_or(Value::Object(Map::new())),
            "allOf": [schema],
        }),
        None => schema.clone(),
    };
    jsonschema::validator_for(&checked).is_ok_and(|validator| validator.is_valid(value))
}

fn coerce_union(
    value: Value,
    members: &[Value],
    root: Option<&Value>,
    refs: &mut Vec<*const Value>,
) -> Value {
    if value.is_null() {
        for member in members {
            if schema_types(member, root).iter().any(|kind| kind == "null")
                && validates(&value, member, root)
            {
                return value;
            }
        }
    }
    for member in members {
        let kinds = schema_types(member, root);
        // A nullable member stands for absence, not for a non-null value that fails the others.
        if !value.is_null() && kinds.len() == 1 && kinds[0] == "null" {
            continue;
        }
        let coerced = coerce(value.clone(), member, root, refs);
        if validates(&coerced, member, root) {
            return coerced;
        }
    }
    value
}

fn coerce(
    value: Value,
    schema: &Value,
    context_root: Option<&Value>,
    refs: &mut Vec<*const Value>,
) -> Value {
    let Some(object) = schema.as_object() else {
        return value;
    };
    let root = if object.contains_key("$id")
        || object.contains_key("id")
        || (!context_root.is_some_and(|root| std::ptr::eq(root, schema)) && has_scope(object))
    {
        None
    } else {
        context_root
    };
    let mut value = value;
    if let Some(target) = resolve_ref(object, root)
        && !refs.contains(&(target as *const Value))
    {
        refs.push(target as *const Value);
        value = coerce(value, target, root, refs);
        refs.pop();
    }
    if let Some(Value::Array(members)) = object.get("allOf") {
        for member in members {
            value = coerce(value, member, root, refs);
        }
    }
    for union in ["anyOf", "oneOf"] {
        if let Some(Value::Array(members)) = object.get(union) {
            value = coerce_union(value, members, root, refs);
        }
    }
    let kinds = schema_types(schema, root);
    let matches_member = kinds.len() > 1 && kinds.iter().any(|kind| matches_type(&value, kind));
    if !kinds.is_empty() && !matches_member {
        for kind in &kinds {
            if kind == "null" && !value.is_null() && kinds.len() > 1 {
                continue;
            }
            if let Some(coerced) = coerce_primitive(&value, kind) {
                value = coerced;
                break;
            }
        }
    }
    // Descending into the data starts a new reference chain: a recursive definition may
    // legitimately recur at each child.
    let mut child_refs = Vec::new();
    if kinds.iter().any(|kind| kind == "object")
        && let Value::Object(fields) = &mut value
    {
        let properties = object.get("properties").and_then(Value::as_object);
        if let Some(properties) = properties {
            for (key, property) in properties {
                if let Some(field) = fields.get_mut(key) {
                    *field = coerce(field.take(), property, root, &mut child_refs);
                }
            }
        }
        if let Some(extra) = object
            .get("additionalProperties")
            .filter(|extra| extra.is_object())
        {
            for (key, field) in fields.iter_mut() {
                if !properties.is_some_and(|properties| properties.contains_key(key)) {
                    *field = coerce(field.take(), extra, root, &mut child_refs);
                }
            }
        }
    }
    if kinds.iter().any(|kind| kind == "array")
        && let Value::Array(items) = &mut value
    {
        match object.get("items") {
            Some(Value::Array(item_schemas)) => {
                for (item, item_schema) in items.iter_mut().zip(item_schemas) {
                    *item = coerce(item.take(), item_schema, root, &mut child_refs);
                }
            }
            Some(item_schema @ Value::Object(_)) => {
                for item in items.iter_mut() {
                    *item = coerce(item.take(), item_schema, root, &mut child_refs);
                }
            }
            _ => {}
        }
    }
    value
}

#[cfg(test)]
#[path = "argument_coercion_tests.rs"]
mod tests;
