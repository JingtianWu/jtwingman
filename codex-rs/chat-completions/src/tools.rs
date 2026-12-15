//! JT's tools as Chat Completions function tools.

use codex_protocol::conversation::Tool;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::compat::Compat;
use crate::compat::uses_native_openai_route;
use crate::model::CompletionsModel;
use crate::tool_schema::ToolSchemaCompat;
use crate::tool_schema::is_strict_schema_compatible;
use crate::tool_schema::normalize_tool_parameters;

/// Whether a schema object anywhere in `value` uses a keyword the runtime cannot resolve.
fn has_dynamic_reference(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object.contains_key("$dynamicRef")
                || object.contains_key("$dynamicAnchor")
                || object.iter().any(|(key, value)| {
                    // Keys in schema maps are user-defined names, not schema keywords.
                    if matches!(
                        key.as_str(),
                        "$defs"
                            | "definitions"
                            | "dependentSchemas"
                            | "dependencies"
                            | "patternProperties"
                            | "properties"
                    ) && let Value::Object(schemas) = value
                    {
                        schemas.values().any(has_dynamic_reference)
                    } else {
                        has_dynamic_reference(value)
                    }
                })
        }
        Value::Array(items) => items.iter().any(has_dynamic_reference),
        _ => false,
    }
}

/// A tool's parameters when they are an object schema the runtime can use.
fn project_parameters(parameters: &Value) -> Option<Map<String, Value>> {
    let parameters = if parameters.is_null() {
        &Value::Object(Map::new())
    } else {
        parameters
    };
    let Value::Object(schema) = parameters else {
        return None;
    };
    if schema
        .get("type")
        .is_some_and(|kind| kind != &Value::String("object".to_string()))
        || has_dynamic_reference(parameters)
    {
        return None;
    }
    Some(schema.clone())
}

/// The strict-tool setting for the model's route: OpenAI's own routes require strict schemas; a
/// provider that merely supports strict mode gets `false`, so callers can opt in.
fn strict_tool_setting(model: &CompletionsModel, compat: &Compat) -> Option<bool> {
    if uses_native_openai_route(model)
        && matches!(
            model.provider.as_str(),
            "openai" | "azure-openai" | "azure-openai-responses"
        )
    {
        return Some(true);
    }
    compat.supports_strict_mode.then_some(false)
}

/// The request's function tools, sorted by name then description so tool order never changes the
/// cached prefix, with parameters shaped for the model. Tools without a name or a usable object
/// schema are left out. Strict mode holds only when every tool's schema allows it.
pub(crate) fn convert_tools(
    tools: &[Tool],
    model: &CompletionsModel,
    compat: &Compat,
) -> Vec<Value> {
    let mut projected: Vec<(&str, &str, Map<String, Value>)> = tools
        .iter()
        .filter(|tool| !tool.name.is_empty())
        .filter_map(|tool| {
            Some((
                tool.name.as_str(),
                tool.description.as_str(),
                project_parameters(&tool.parameters)?,
            ))
        })
        .collect();
    projected.sort_by(|left, right| left.0.cmp(right.0).then_with(|| left.1.cmp(right.1)));
    let strict = match strict_tool_setting(model, compat) {
        Some(true) => Some(projected.iter().all(|(_, _, parameters)| {
            is_strict_schema_compatible(&Value::Object(parameters.clone()))
        })),
        other => other,
    };
    let schema_compat = ToolSchemaCompat::from_compat(&model.compat);
    projected
        .into_iter()
        .map(|(name, description, parameters)| {
            let mut function = Map::new();
            function.insert("name".to_string(), json!(name));
            function.insert("description".to_string(), json!(description));
            function.insert(
                "parameters".to_string(),
                normalize_tool_parameters(
                    &Value::Object(parameters),
                    strict == Some(true),
                    &schema_compat,
                ),
            );
            if let Some(strict) = strict {
                function.insert("strict".to_string(), json!(strict));
            }
            json!({ "type": "function", "function": function })
        })
        .collect()
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
