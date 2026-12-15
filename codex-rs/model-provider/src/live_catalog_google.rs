//! Google's model list: `models.list` rows for Gemini and Gemma text models that generate content,
//! with their own limits, and the bundled model's settings when a row serves the same weights.

use std::collections::BTreeMap;

use codex_google::model::is_text_generation_model_id;
use codex_google::model::live_model_input;
use codex_google::model::resolve_static_model_id;
use codex_model_provider_info::registry::RegistryModel;
use serde_json::Map;
use serde_json::Value;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

fn positive(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .filter(|value| *value > 0 && *value <= MAX_SAFE_INTEGER)
}

/// One `models.list` row.
fn model(row: &Map<String, Value>, fallback: &[RegistryModel]) -> Option<RegistryModel> {
    let id = row
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|name| name.strip_prefix("models/"))
        .filter(|id| !id.is_empty())?;
    let generates = row
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
        .is_some_and(|methods| methods.iter().any(|method| method == "generateContent"));
    let context_window = positive(row.get("inputTokenLimit"));
    let max_tokens = positive(row.get("outputTokenLimit"));
    if !is_text_generation_model_id(id) || !generates {
        return None;
    }
    let (context_window, max_tokens) = (context_window?, max_tokens?);
    let static_ids: Vec<&str> = fallback.iter().map(|model| model.id.as_str()).collect();
    let seed = resolve_static_model_id(id, &static_ids)
        .and_then(|static_id| fallback.iter().find(|model| model.id == static_id));
    Some(RegistryModel {
        canonical_model_id: None,
        id: id.to_string(),
        name: row
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id)
            .to_string(),
        api: None,
        base_url: None,
        reasoning: row.get("thinking") == Some(&Value::Bool(true)),
        input: live_model_input(id),
        context_window: Some(context_window),
        max_tokens: Some(max_tokens),
        status: None,
        compat: seed.map(|seed| seed.compat.clone()).unwrap_or_default(),
        thinking_level_map: seed
            .map(|seed| seed.thinking_level_map.clone())
            .unwrap_or_default(),
    })
}

/// The models a `models.list` page names, by id.
pub(crate) fn project(
    rows: &[Map<String, Value>],
    fallback: &[RegistryModel],
) -> Vec<RegistryModel> {
    rows.iter()
        .filter_map(|row| model(row, fallback))
        .map(|model| (model.id.clone(), model))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect()
}

#[cfg(test)]
#[path = "live_catalog_google_tests.rs"]
mod tests;
