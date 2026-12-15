//! Tool parameter schemas as Chat Completions endpoints accept them: local references inlined,
//! keywords the model does not support removed, strict normalization and the strict-compatibility
//! check.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// Containers whose value maps names to schemas.
const SCHEMA_MAP_KEYS: [&str; 5] = [
    "$defs",
    "definitions",
    "dependentSchemas",
    "patternProperties",
    "properties",
];
/// Containers whose value is one schema.
const SCHEMA_OBJECT_KEYS: [&str; 8] = [
    "additionalProperties",
    "contains",
    "else",
    "if",
    "items",
    "not",
    "propertyNames",
    "then",
];
/// Containers whose value is a list of schemas.
const SCHEMA_ARRAY_KEYS: [&str; 5] = ["allOf", "anyOf", "items", "oneOf", "prefixItems"];
/// Keys whose values are data, not schemas.
const SCHEMA_LITERAL_KEYS: [&str; 4] = ["const", "default", "enum", "examples"];
/// The keyword stripper's wider sets.
const WALK_MAP_KEYS: [&str; 6] = [
    "$defs",
    "definitions",
    "dependentSchemas",
    "dependencies",
    "patternProperties",
    "properties",
];
const WALK_OBJECT_KEYS: [&str; 12] = [
    "additionalItems",
    "additionalProperties",
    "contains",
    "contentSchema",
    "else",
    "if",
    "items",
    "not",
    "propertyNames",
    "then",
    "unevaluatedItems",
    "unevaluatedProperties",
];
const GBNF_CHILD_KEYS: [&str; 15] = [
    "additionalItems",
    "additionalProperties",
    "allOf",
    "anyOf",
    "contains",
    "else",
    "if",
    "items",
    "not",
    "oneOf",
    "prefixItems",
    "propertyNames",
    "then",
    "unevaluatedItems",
    "unevaluatedProperties",
];
/// llama.cpp rejects grammar repetitions whose expanded rule count reaches this.
const LLAMACPP_GBNF_MAX_REPETITION_THRESHOLD: f64 = 2000.0;
const OPENAPI_ANNOTATION_KEYS: [&str; 6] = [
    "discriminator",
    "externalDocs",
    "readOnly",
    "writeOnly",
    "xml",
    "example",
];

/// The model's tool-schema flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolSchemaCompat {
    pub tool_schema_profile: Option<String>,
    pub unsupported_keywords: BTreeSet<String>,
    pub omit_empty_array_items: bool,
}

impl ToolSchemaCompat {
    /// The flags in a model's compatibility map.
    pub fn from_compat(compat: &Map<String, Value>) -> Self {
        Self {
            tool_schema_profile: compat
                .get("toolSchemaProfile")
                .and_then(Value::as_str)
                .map(str::to_string),
            unsupported_keywords: compat
                .get("unsupportedToolSchemaKeywords")
                .and_then(Value::as_array)
                .map(|keywords| {
                    keywords
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|keyword| !keyword.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            omit_empty_array_items: compat.get("omitEmptyArrayItems") == Some(&Value::Bool(true)),
        }
    }
}

fn copy_schema_meta(from: &Map<String, Value>, to: &mut Map<String, Value>) {
    for key in ["title", "description", "default"] {
        if let Some(value) = from.get(key) {
            to.insert(key.to_string(), value.clone());
        }
    }
}

#[derive(Clone, Default)]
struct SchemaDefs {
    defs: BTreeMap<String, Value>,
    definitions: BTreeMap<String, Value>,
}

fn extend_schema_defs(
    defs: Option<&SchemaDefs>,
    schema: &Map<String, Value>,
) -> Option<SchemaDefs> {
    let defs_entry = schema.get("$defs").and_then(Value::as_object);
    let legacy_entry = schema.get("definitions").and_then(Value::as_object);
    if defs_entry.is_none() && legacy_entry.is_none() {
        return defs.cloned();
    }
    let mut next = defs.cloned().unwrap_or_default();
    for (key, value) in defs_entry.into_iter().flatten() {
        next.defs.insert(key.clone(), value.clone());
    }
    for (key, value) in legacy_entry.into_iter().flatten() {
        next.definitions.insert(key.clone(), value.clone());
    }
    Some(next)
}

fn decode_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

fn resolve_pointer_path<'a>(value: &'a Value, segments: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for segment in segments {
        let key = decode_pointer_segment(segment);
        current = match current {
            Value::Array(items) => {
                let valid = key == "0"
                    || (!key.starts_with('0') && key.bytes().all(|b| b.is_ascii_digit()));
                items.get(if valid {
                    key.parse::<usize>().ok()?
                } else {
                    return None;
                })?
            }
            Value::Object(object) => object.get(&key)?,
            _ => return None,
        };
    }
    Some(current)
}

fn resolve_local_pointer<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let path = reference.strip_prefix("#/")?;
    resolve_pointer_path(root, &path.split('/').collect::<Vec<_>>())
}

fn resolve_local_ref(reference: &str, defs: Option<&SchemaDefs>, root: &Value) -> Option<Value> {
    if let Some(rest) = reference.strip_prefix("#/") {
        let (namespace, rest) = if let Some(rest) = rest.strip_prefix("$defs/") {
            ("$defs", rest)
        } else if let Some(rest) = rest.strip_prefix("definitions/") {
            ("definitions", rest)
        } else {
            ("", rest)
        };
        if !namespace.is_empty()
            && let Some(defs) = defs
        {
            let (name, remaining) = rest
                .split_once('/')
                .map_or((rest, None), |(name, remaining)| (name, Some(remaining)));
            let name = decode_pointer_segment(name);
            let table = if namespace == "$defs" {
                &defs.defs
            } else {
                &defs.definitions
            };
            if !name.is_empty()
                && let Some(resolved) = table.get(&name)
            {
                let segments: Vec<&str> = remaining
                    .map(|path| path.split('/').collect())
                    .unwrap_or_default();
                return resolve_pointer_path(resolved, &segments).cloned();
            }
        }
    }
    resolve_local_pointer(root, reference).cloned()
}

fn inline_refs(
    schema: &Value,
    defs: Option<&SchemaDefs>,
    ref_stack: &HashSet<String>,
    unresolved_local_refs: &mut bool,
    root: &Value,
) -> Value {
    let object = match schema {
        Value::Array(items) => {
            return Value::Array(
                items
                    .iter()
                    .map(|item| inline_refs(item, defs, ref_stack, unresolved_local_refs, root))
                    .collect(),
            );
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let next_defs = extend_schema_defs(defs, object);
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        if ref_stack.contains(reference) {
            return json!({});
        }
        let Some(resolved) = resolve_local_ref(reference, next_defs.as_ref(), root) else {
            if reference.starts_with("#/") {
                *unresolved_local_refs = true;
            }
            return Value::Object(object.clone());
        };
        let mut next_stack = ref_stack.clone();
        next_stack.insert(reference.to_string());
        let inlined = inline_refs(
            &resolved,
            next_defs.as_ref(),
            &next_stack,
            unresolved_local_refs,
            root,
        );
        let Value::Object(mut result) = inlined else {
            return inlined;
        };
        copy_schema_meta(object, &mut result);
        if object.get("nullable") == Some(&Value::Bool(true)) {
            result.insert("nullable".to_string(), Value::Bool(true));
        }
        return Value::Object(result);
    }
    let mut result = Map::new();
    for (key, value) in object {
        if matches!(key.as_str(), "$defs" | "definitions" | "components") {
            continue;
        }
        let next = match value {
            Value::Object(map) if SCHEMA_MAP_KEYS.contains(&key.as_str()) => Value::Object(
                map.iter()
                    .map(|(name, entry)| {
                        (
                            name.clone(),
                            inline_refs(
                                entry,
                                next_defs.as_ref(),
                                ref_stack,
                                unresolved_local_refs,
                                root,
                            ),
                        )
                    })
                    .collect(),
            ),
            Value::Object(_) if SCHEMA_OBJECT_KEYS.contains(&key.as_str()) => inline_refs(
                value,
                next_defs.as_ref(),
                ref_stack,
                unresolved_local_refs,
                root,
            ),
            Value::Array(items) if SCHEMA_ARRAY_KEYS.contains(&key.as_str()) => Value::Array(
                items
                    .iter()
                    .map(|item| {
                        inline_refs(
                            item,
                            next_defs.as_ref(),
                            ref_stack,
                            unresolved_local_refs,
                            root,
                        )
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
        result.insert(key.clone(), next);
    }
    if *unresolved_local_refs {
        for key in ["$defs", "definitions", "components"] {
            if let Some(value) = object.get(key) {
                result.insert(key.to_string(), value.clone());
            }
        }
    }
    Value::Object(result)
}

/// Inlines local `$ref` pointers so the provider receives a self-contained schema.
fn inline_local_tool_schema_refs(schema: &Value) -> Value {
    if !schema.is_object() && !schema.is_array() {
        return schema.clone();
    }
    let mut unresolved = false;
    inline_refs(schema, None, &HashSet::new(), &mut unresolved, schema)
}

fn is_null_schema_like(schema: &Value) -> bool {
    let Value::Object(schema) = schema else {
        return false;
    };
    schema.get("type") == Some(&json!("null"))
        || schema
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|types| types.contains(&json!("null")))
        || schema.get("const") == Some(&Value::Null)
        || schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.contains(&Value::Null))
}

/// OpenAPI `nullable` becomes JSON Schema null; OpenAPI-only annotations are dropped.
fn normalize_openapi_keywords(schema: &Value) -> Value {
    let object = match schema {
        Value::Array(items) => {
            return Value::Array(items.iter().map(normalize_openapi_keywords).collect());
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let nullable = object.get("nullable") == Some(&Value::Bool(true));
    let mut normalized = Map::new();
    for (key, value) in object {
        if key == "nullable" || OPENAPI_ANNOTATION_KEYS.contains(&key.as_str()) {
            continue;
        }
        let next = if SCHEMA_LITERAL_KEYS.contains(&key.as_str()) || key == "components" {
            value.clone()
        } else {
            match value {
                Value::Object(map) if SCHEMA_MAP_KEYS.contains(&key.as_str()) => Value::Object(
                    map.iter()
                        .map(|(name, entry)| (name.clone(), normalize_openapi_keywords(entry)))
                        .collect(),
                ),
                Value::Object(_) if SCHEMA_OBJECT_KEYS.contains(&key.as_str()) => {
                    normalize_openapi_keywords(value)
                }
                Value::Array(items) if SCHEMA_ARRAY_KEYS.contains(&key.as_str()) => {
                    Value::Array(items.iter().map(normalize_openapi_keywords).collect())
                }
                other => other.clone(),
            }
        };
        normalized.insert(key.clone(), next);
    }
    if nullable {
        let has_composition = ["allOf", "anyOf", "oneOf"]
            .iter()
            .any(|key| normalized.get(*key).is_some_and(Value::is_array));
        if has_composition {
            let allows_null = ["anyOf", "oneOf"].iter().any(|key| {
                normalized
                    .get(*key)
                    .and_then(Value::as_array)
                    .is_some_and(|variants| variants.iter().any(is_null_schema_like))
            });
            if allows_null {
                return Value::Object(normalized);
            }
            let mut wrapped = Map::new();
            copy_schema_meta(&normalized, &mut wrapped);
            wrapped.insert(
                "anyOf".to_string(),
                json!([Value::Object(normalized), { "type": "null" }]),
            );
            return Value::Object(wrapped);
        }
        if let Some(kind) = normalized.get_mut("type") {
            *kind = match kind.take() {
                Value::String(single) if single == "null" => Value::String(single),
                Value::String(single) => json!([single, "null"]),
                Value::Array(mut types) => {
                    if !types.contains(&json!("null")) {
                        types.push(json!("null"));
                    }
                    Value::Array(types)
                }
                other => other,
            };
        }
        if let Some(Value::Array(values)) = normalized.get_mut("enum")
            && !values.contains(&Value::Null)
        {
            values.push(Value::Null);
        }
    }
    Value::Object(normalized)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrayItemsMode {
    Add,
    Omit,
    Normalize,
}

/// Array schemas get `items: {}` where it is missing, or lose an empty `items` where the
/// model rejects it.
fn normalize_array_items(schema: &Value, mode: ArrayItemsMode) -> Value {
    let object = match schema {
        Value::Array(items) => {
            // Only omission descends through a malformed array used as a schema node.
            if mode == ArrayItemsMode::Add {
                return schema.clone();
            }
            return Value::Array(
                items
                    .iter()
                    .map(|item| normalize_array_items(item, ArrayItemsMode::Omit))
                    .collect(),
            );
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let mut normalized = object.clone();
    if mode == ArrayItemsMode::Add
        && object.get("type") == Some(&json!("array"))
        && !object.contains_key("items")
    {
        normalized.insert("items".to_string(), json!({}));
    }
    let allows_array = object.get("type") == Some(&json!("array"))
        || object
            .get("type")
            .and_then(Value::as_array)
            .is_some_and(|types| types.contains(&json!("array")));
    let normalize_value = |value: &Value, value_mode: ArrayItemsMode| match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize_array_items(item, value_mode))
                .collect(),
        ),
        other => normalize_array_items(other, value_mode),
    };
    for (key, value) in object {
        if mode != ArrayItemsMode::Add
            && key == "items"
            && allows_array
            && value.as_object().is_some_and(Map::is_empty)
        {
            normalized.remove("items");
            continue;
        }
        let next =
            if let (true, Value::Object(map)) = (SCHEMA_MAP_KEYS.contains(&key.as_str()), value) {
                Some(Value::Object(
                    map.iter()
                        .map(|(name, entry)| (name.clone(), normalize_array_items(entry, mode)))
                        .collect(),
                ))
            } else if SCHEMA_OBJECT_KEYS.contains(&key.as_str())
                || SCHEMA_ARRAY_KEYS.contains(&key.as_str())
            {
                // Addition accepts a schema object in a composition slot; omission only traverses
                // composition arrays.
                let value_mode = if SCHEMA_OBJECT_KEYS.contains(&key.as_str()) || value.is_array() {
                    mode
                } else {
                    ArrayItemsMode::Add
                };
                (value_mode == mode || mode != ArrayItemsMode::Omit)
                    .then(|| normalize_value(value, value_mode))
            } else {
                None
            };
        if let Some(next) = next {
            normalized.insert(key.clone(), next);
        }
    }
    Value::Object(normalized)
}

/// Removes constraints llama.cpp cannot compile into a GBNF grammar.
pub fn clean_for_llamacpp_gbnf(schema: &Value) -> Value {
    let object = match schema {
        Value::Array(items) => {
            return Value::Array(items.iter().map(clean_for_llamacpp_gbnf).collect());
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let mut cleaned = Map::new();
    for (key, value) in object {
        if key == "pattern" {
            continue;
        }
        if key == "maxLength"
            && value
                .as_f64()
                .is_some_and(|length| length >= LLAMACPP_GBNF_MAX_REPETITION_THRESHOLD)
        {
            continue;
        }
        let next = match value {
            Value::Object(map) if SCHEMA_MAP_KEYS.contains(&key.as_str()) => Value::Object(
                map.iter()
                    .map(|(name, entry)| (name.clone(), clean_for_llamacpp_gbnf(entry)))
                    .collect(),
            ),
            _ if GBNF_CHILD_KEYS.contains(&key.as_str()) => clean_for_llamacpp_gbnf(value),
            other => other.clone(),
        };
        cleaned.insert(key.clone(), next);
    }
    Value::Object(cleaned)
}

/// Removes the keywords the model rejects, at every schema position.
fn strip_unsupported_keywords(schema: &Value, keywords: &BTreeSet<String>) -> Value {
    let object = match schema {
        Value::Array(items) => {
            return Value::Array(
                items
                    .iter()
                    .map(|item| strip_unsupported_keywords(item, keywords))
                    .collect(),
            );
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let mut cleaned = Map::new();
    for (key, value) in object {
        if keywords.contains(key) {
            continue;
        }
        let next = match value {
            Value::Object(map) if WALK_MAP_KEYS.contains(&key.as_str()) => Value::Object(
                map.iter()
                    .map(|(name, entry)| {
                        (name.clone(), strip_unsupported_keywords(entry, keywords))
                    })
                    .collect(),
            ),
            Value::Array(_) if SCHEMA_ARRAY_KEYS.contains(&key.as_str()) => {
                strip_unsupported_keywords(value, keywords)
            }
            Value::Object(_) | Value::Array(_) if WALK_OBJECT_KEYS.contains(&key.as_str()) => {
                strip_unsupported_keywords(value, keywords)
            }
            other => other.clone(),
        };
        cleaned.insert(key.clone(), next);
    }
    Value::Object(cleaned)
}

fn enum_values(schema: &Value) -> Option<Vec<Value>> {
    let object = schema.as_object()?;
    if let Some(Value::Array(values)) = object.get("enum") {
        return Some(values.clone());
    }
    if let Some(value) = object.get("const") {
        return Some(vec![value.clone()]);
    }
    let variants = object
        .get("anyOf")
        .and_then(Value::as_array)
        .or_else(|| object.get("oneOf").and_then(Value::as_array))?;
    let values: Vec<Value> = variants.iter().filter_map(enum_values).flatten().collect();
    (!values.is_empty()).then_some(values)
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) => "object",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
    }
}

/// Merges one root-union branch's property into the flattened properties; enums merge.
fn merge_property_schemas(existing: Option<&Value>, incoming: &Value) -> Value {
    let Some(existing) = existing.filter(|existing| !existing.is_null()) else {
        return incoming.clone();
    };
    if incoming.is_null() {
        return existing.clone();
    }
    let existing_enum = enum_values(existing);
    let incoming_enum = enum_values(incoming);
    if existing_enum.is_none() && incoming_enum.is_none() {
        return existing.clone();
    }
    let mut values: Vec<Value> = Vec::new();
    for value in existing_enum
        .into_iter()
        .flatten()
        .chain(incoming_enum.into_iter().flatten())
    {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    let mut merged = Map::new();
    for source in [existing, incoming] {
        if let Value::Object(record) = source {
            for key in ["title", "description", "default"] {
                if !merged.contains_key(key)
                    && let Some(value) = record.get(key)
                {
                    merged.insert(key.to_string(), value.clone());
                }
            }
        }
    }
    let types: BTreeSet<&str> = values.iter().map(json_type_name).collect();
    if types.len() == 1
        && let Some(kind) = types.first()
    {
        merged.insert("type".to_string(), json!(kind));
    }
    merged.insert("enum".to_string(), Value::Array(values));
    Value::Object(merged)
}

fn apply_provider_cleaning(schema: &Value, compat: &ToolSchemaCompat) -> Value {
    let mode = if compat.omit_empty_array_items {
        ArrayItemsMode::Normalize
    } else {
        ArrayItemsMode::Add
    };
    let mut cleaned = normalize_array_items(schema, mode);
    if compat
        .tool_schema_profile
        .as_deref()
        .is_some_and(|profile| profile.trim().eq_ignore_ascii_case("llamacpp"))
    {
        cleaned = clean_for_llamacpp_gbnf(&cleaned);
    }
    if !compat.unsupported_keywords.is_empty() {
        cleaned = strip_unsupported_keywords(&cleaned, &compat.unsupported_keywords);
    }
    cleaned
}

/// A provider-compatible JSON schema for a model-facing tool: local refs inlined, OpenAPI
/// keywords normalized, an object root (a root union flattened into one object), and the
/// model's unsupported keywords removed.
pub fn normalize_tool_parameter_schema(schema: &Value, compat: &ToolSchemaCompat) -> Value {
    let inlined = normalize_openapi_keywords(&inline_local_tool_schema_refs(schema));
    let Value::Object(record) = &inlined else {
        return inlined;
    };
    let variant_key = ["anyOf", "oneOf"]
        .into_iter()
        .find(|key| record.get(*key).is_some_and(Value::is_array));
    let Some(variant_key) = variant_key else {
        let has_properties = record.get("properties").is_some_and(Value::is_object);
        if !record.get("allOf").is_some_and(Value::is_array) {
            if record.get("type") == Some(&json!("object")) {
                let mut object = record.clone();
                if !has_properties {
                    object.insert("properties".to_string(), json!({}));
                }
                return apply_provider_cleaning(&Value::Object(object), compat);
            }
            if !record.contains_key("type")
                && (has_properties || record.get("required").is_some_and(Value::is_array))
            {
                let mut object = record.clone();
                object.insert("type".to_string(), json!("object"));
                if !has_properties {
                    object.insert("properties".to_string(), json!({}));
                }
                return apply_provider_cleaning(&Value::Object(object), compat);
            }
        }
        // MCP's empty no-parameter schema needs an object root; an explicit allOf stays.
        let schema = if record.is_empty() {
            json!({ "type": "object", "properties": {} })
        } else {
            inlined.clone()
        };
        return apply_provider_cleaning(&schema, compat);
    };
    let variants = record
        .get(variant_key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // Root-required properties must survive branch merging when additionalProperties is false.
    let mut merged_properties = record
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut required_counts: Vec<(String, usize)> = Vec::new();
    let mut object_variants = 0;
    for variant in &variants {
        let Some(properties) = variant.get("properties").and_then(Value::as_object) else {
            continue;
        };
        object_variants += 1;
        for (key, value) in properties {
            let merged = merge_property_schemas(merged_properties.get(key), value);
            merged_properties.insert(key.clone(), merged);
        }
        for key in variant
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            match required_counts.iter_mut().find(|(known, _)| known == key) {
                Some((_, count)) => *count += 1,
                None => required_counts.push((key.to_string(), 1)),
            }
        }
    }
    let base_required: Option<Vec<Value>> =
        record
            .get("required")
            .and_then(Value::as_array)
            .map(|required| {
                required
                    .iter()
                    .filter(|key| key.is_string())
                    .cloned()
                    .collect()
            });
    let merged_required: Option<Vec<Value>> = match base_required {
        Some(required) if !required.is_empty() => Some(required),
        _ if object_variants > 0 => Some(
            required_counts
                .into_iter()
                .filter(|(_, count)| *count == object_variants)
                .map(|(key, _)| Value::String(key))
                .collect(),
        ),
        _ => None,
    };
    let mut flattened = Map::new();
    flattened.insert("type".to_string(), json!("object"));
    for key in ["title", "description"] {
        if let Some(value) = record.get(key).filter(|value| value.is_string()) {
            flattened.insert(key.to_string(), value.clone());
        }
    }
    flattened.insert(
        "properties".to_string(),
        if merged_properties.is_empty() {
            record
                .get("properties")
                .cloned()
                .unwrap_or_else(|| json!({}))
        } else {
            Value::Object(merged_properties)
        },
    );
    if let Some(required) = merged_required.filter(|required| !required.is_empty()) {
        flattened.insert("required".to_string(), Value::Array(required));
    }
    flattened.insert(
        "additionalProperties".to_string(),
        record
            .get("additionalProperties")
            .cloned()
            .unwrap_or(Value::Bool(true)),
    );
    apply_provider_cleaning(&Value::Object(flattened), compat)
}

fn normalize_strict_recursive(schema: &Value, depth: usize) -> Value {
    let object = match schema {
        Value::Array(items) => {
            return Value::Array(
                items
                    .iter()
                    .map(|item| normalize_strict_recursive(item, depth))
                    .collect(),
            );
        }
        Value::Object(object) => object,
        other => return other.clone(),
    };
    let mut normalized: Map<String, Value> = object
        .iter()
        .map(|(key, value)| {
            let child_depth = if key == "properties" {
                depth
            } else {
                depth + 1
            };
            (key.clone(), normalize_strict_recursive(value, child_depth))
        })
        .collect();
    if normalized.get("type") == Some(&json!("object")) {
        let empty_properties = normalized
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(Map::is_empty);
        if empty_properties && !normalized.get("required").is_some_and(Value::is_array) {
            normalized.insert("required".to_string(), json!([]));
        }
        if depth == 0 && !normalized.contains_key("additionalProperties") {
            normalized.insert("additionalProperties".to_string(), Value::Bool(false));
        }
    }
    Value::Object(normalized)
}

/// A tool schema in OpenAI's strict JSON-schema subset.
pub fn normalize_strict_schema(schema: &Value, compat: &ToolSchemaCompat) -> Value {
    let schema = if schema.is_null() {
        json!({})
    } else {
        schema.clone()
    };
    normalize_strict_recursive(&normalize_tool_parameter_schema(&schema, compat), 0)
}

/// A tool's parameters for the request: strict normalization when strict mode is on.
pub fn normalize_tool_parameters(schema: &Value, strict: bool, compat: &ToolSchemaCompat) -> Value {
    if strict {
        return normalize_strict_schema(schema, compat);
    }
    let schema = if schema.is_null() {
        json!({})
    } else {
        schema.clone()
    };
    normalize_tool_parameter_schema(&schema, compat)
}

fn is_strict_compatible_recursive(schema: &Value) -> bool {
    let object = match schema {
        Value::Array(items) => return items.iter().all(is_strict_compatible_recursive),
        Value::Object(object) => object,
        _ => return true,
    };
    if ["anyOf", "oneOf", "allOf"]
        .iter()
        .any(|key| object.contains_key(*key))
        || object.get("type").is_some_and(Value::is_array)
    {
        return false;
    }
    if object.get("type") == Some(&json!("object")) {
        if object.get("additionalProperties") != Some(&Value::Bool(false)) {
            return false;
        }
        let Some(required) = object.get("required").and_then(Value::as_array) else {
            return false;
        };
        let required: HashSet<&str> = required.iter().filter_map(Value::as_str).collect();
        if object
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|properties| {
                properties
                    .keys()
                    .any(|key| !required.contains(key.as_str()))
            })
        {
            return false;
        }
    }
    object.iter().all(|(key, value)| match value {
        Value::Object(properties) if key == "properties" => {
            properties.values().all(is_strict_compatible_recursive)
        }
        other => is_strict_compatible_recursive(other),
    })
}

/// Whether a schema satisfies OpenAI's strict tool-schema constraints once normalized.
pub fn is_strict_schema_compatible(schema: &Value) -> bool {
    is_strict_compatible_recursive(&normalize_strict_schema(
        schema,
        &ToolSchemaCompat::default(),
    ))
}

#[cfg(test)]
#[path = "tool_schema_tests.rs"]
mod tests;
