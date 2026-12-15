//! JT's tools as Anthropic tool definitions, under the tools' own names.

use std::collections::BTreeSet;

use codex_protocol::conversation::Tool;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// A tool Anthropic accepts, with its schema in the form Anthropic reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedTool {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Map<String, Value>,
}

/// The request's tools, and the names of those whose schemas Anthropic cannot take.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolProjection {
    pub input_tool_count: usize,
    pub unavailable_names: BTreeSet<String>,
    pub tools: Vec<ProjectedTool>,
}

/// Which tool the model must or may call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    Any,
    None,
    Tool { name: String },
}

impl ToolChoice {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Auto => json!({ "type": "auto" }),
            Self::Any => json!({ "type": "any" }),
            Self::None => json!({ "type": "none" }),
            Self::Tool { name } => json!({ "type": "tool", "name": name }),
        }
    }
}

/// Anthropic rejects forced tools while extended thinking is enabled.
pub fn normalize_tool_choice(thinking_enabled: bool, choice: ToolChoice) -> ToolChoice {
    if thinking_enabled && matches!(choice, ToolChoice::Any | ToolChoice::Tool { .. }) {
        ToolChoice::Auto
    } else {
        choice
    }
}

/// Anthropic tool identifiers accept only ASCII word characters and dashes.
pub fn normalize_tool_call_id(id: &str) -> String {
    // Each UTF-16 unit is replaced, so a character outside the BMP becomes two.
    id.chars()
        .flat_map(|ch| {
            let kept = ch.is_ascii_alphanumeric() || ch == '_' || ch == '-';
            std::iter::repeat_n(if kept { ch } else { '_' }, ch.len_utf16())
        })
        .take(64)
        .collect()
}

const SCHEMA_VALUE_KEYWORDS: [&str; 11] = [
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
const SCHEMA_ARRAY_KEYWORDS: [&str; 4] = ["allOf", "anyOf", "oneOf", "prefixItems"];
/// Schema-bearing containers shared by the draft-07 through 2020-12 walkers.
const SCHEMA_MAP_KEYS: [&str; 6] = [
    "$defs",
    "definitions",
    "dependentSchemas",
    // Draft-07 dependencies mix schemas with property-name arrays; the arrays are left as they
    // are.
    "dependencies",
    "patternProperties",
    "properties",
];

/// Rewrites draft-07 tuples into 2020-12 `prefixItems` and reports a change to enclosing
/// schemas.
fn normalize_json_schema(schema: &mut Value) -> bool {
    let Value::Object(map) = schema else {
        return false;
    };

    let mut changed = false;
    for (key, value) in map.iter_mut() {
        let key = key.as_str();
        if SCHEMA_VALUE_KEYWORDS.contains(&key) && !value.is_array() {
            changed = normalize_json_schema(value) || changed;
            continue;
        }
        if SCHEMA_ARRAY_KEYWORDS.contains(&key)
            && let Value::Array(entries) = value
        {
            for entry in entries {
                changed = normalize_json_schema(entry) || changed;
            }
            continue;
        }
        if SCHEMA_MAP_KEYS.contains(&key)
            && let Value::Object(entries) = value
        {
            for entry in entries.values_mut() {
                changed = normalize_json_schema(entry) || changed;
            }
        }
    }

    if let Some(Value::Array(items)) = map.get_mut("items") {
        let mut items = std::mem::take(items);
        for entry in &mut items {
            normalize_json_schema(entry);
        }
        map.insert("prefixItems".to_string(), Value::Array(items));
        match map.remove("additionalItems") {
            Some(mut additional_items @ (Value::Bool(_) | Value::Object(_))) => {
                normalize_json_schema(&mut additional_items);
                map.insert("items".to_string(), additional_items);
            }
            _ => {
                map.remove("items");
            }
        }
        changed = true;
    }

    if changed {
        // Converted tuples use 2020-12 syntax, including inside referenced schema resources.
        map.remove("$schema");
    }
    changed
}

/// The tool's schema as Anthropic takes it, or `None` when Anthropic cannot take it.
fn project_input_schema(parameters: &Value) -> Option<Map<String, Value>> {
    let Value::Object(schema) = parameters else {
        return None;
    };
    if schema
        .get("type")
        .is_some_and(|kind| kind != &Value::String("object".to_string()))
    {
        return None;
    }
    let mut schema = Value::Object(schema.clone());
    normalize_json_schema(&mut schema);
    let Value::Object(mut schema) = schema else {
        return None;
    };
    let properties = match schema.get("properties") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(properties @ Value::Object(_)) => properties.clone(),
        Some(_) => return None,
    };
    let required = match schema.get("required") {
        None | Some(Value::Null) => Value::Array(Vec::new()),
        Some(Value::Array(entries)) if entries.iter().all(Value::is_string) => {
            Value::Array(entries.clone())
        }
        Some(_) => return None,
    };
    // Root constraints and reference targets belong to the validated schema too.
    schema.insert("type".to_string(), Value::String("object".to_string()));
    schema.insert("properties".to_string(), properties);
    schema.insert("required".to_string(), required);
    Some(schema)
}

/// Projects the request's tools, leaving out those whose schemas Anthropic cannot take.
pub fn project_tools(tools: &[Tool]) -> ToolProjection {
    let mut projected = Vec::new();
    let mut unavailable_names = BTreeSet::new();
    for tool in tools {
        if tool.name.is_empty() {
            continue;
        }
        let Some(input_schema) = project_input_schema(&tool.parameters) else {
            unavailable_names.insert(tool.name.clone());
            continue;
        };
        projected.push(ProjectedTool {
            name: tool.name.clone(),
            description: (!tool.description.is_empty()).then(|| tool.description.clone()),
            input_schema,
        });
    }
    // Anthropic caches through the last tool, so discovery order must not move the cache
    // breakpoint or change otherwise identical request bytes.
    projected.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.description.cmp(&right.description))
    });
    ToolProjection {
        input_tool_count: tools.len(),
        unavailable_names,
        tools: projected,
    }
}

/// Keeps a forced tool choice pointing at a tool Anthropic received.
pub fn reconcile_tool_choice(
    choice: ToolChoice,
    projection: &ToolProjection,
) -> Result<Option<ToolChoice>, String> {
    if projection.input_tool_count == 0 {
        return Ok(Some(choice));
    }
    match &choice {
        ToolChoice::Tool { name } => {
            if projection.tools.iter().any(|tool| &tool.name == name) {
                Ok(Some(choice))
            } else {
                Err(format!(
                    "Anthropic tool_choice requested unavailable tool \"{name}\" after schema conversion"
                ))
            }
        }
        ToolChoice::Auto if projection.tools.is_empty() => Ok(None),
        ToolChoice::Any if projection.tools.is_empty() => Err(
            "Anthropic tool_choice requires a tool, but no tools survived schema conversion"
                .to_string(),
        ),
        _ => Ok(Some(choice)),
    }
}

#[cfg(test)]
#[path = "tool_projection_tests.rs"]
mod tests;
