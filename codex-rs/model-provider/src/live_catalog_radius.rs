//! Radius's catalog: one `/config` document naming the endpoint its models are served at and the
//! models the organization may use, each with its limits, prices and thinking levels.

use std::collections::BTreeMap;

use codex_model_provider_info::registry::RegistryModel;
use serde_json::Map;
use serde_json::Value;

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn non_negative(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn positive_safe_integer(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.fract() == 0.0 && *value > 0.0 && *value <= MAX_SAFE_INTEGER)
        .map(|value| value as i64)
}

/// Whether a price row has all four rates.
fn has_rates(value: Option<&Value>) -> bool {
    let row = value.and_then(Value::as_object);
    ["input", "output", "cacheRead", "cacheWrite"]
        .iter()
        .all(|key| non_negative(row.and_then(|row| row.get(*key))).is_some())
}

/// Whether a model's prices are well formed: the rates, and any tiers above distinct input
/// thresholds. JT keeps no prices, but Radius's catalog drops a model whose prices it cannot read.
fn has_cost(value: Option<&Value>) -> bool {
    if !has_rates(value) {
        return false;
    }
    let Some(tiers) = value.and_then(|cost| cost.get("tiers")) else {
        return true;
    };
    let Some(tiers) = tiers.as_array() else {
        return false;
    };
    let mut starts = vec![0.0];
    for tier in tiers {
        let threshold = non_negative(tier.get("inputTokensAbove"));
        let Some(threshold) = threshold.filter(|threshold| {
            (threshold + 1.0).fract() == 0.0 && threshold + 1.0 <= MAX_SAFE_INTEGER
        }) else {
            return false;
        };
        if !has_rates(Some(tier)) {
            return false;
        }
        // Radius switches only above the threshold.
        starts.push(threshold + 1.0);
    }
    starts.sort_by(f64::total_cmp);
    starts.windows(2).all(|pair| pair[0] != pair[1])
}

/// One model row, served at `base_url`.
fn model(row: &Value, base_url: &str) -> Option<RegistryModel> {
    let row = row.as_object()?;
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let id = text("id")?;
    let name = text("name")?;
    let context_window = positive_safe_integer(row.get("contextWindow"))?;
    let max_tokens = positive_safe_integer(row.get("maxTokens"))?;
    let reasoning = row.get("reasoning").and_then(Value::as_bool)?;
    let input: Vec<String> = row
        .get("input")?
        .as_array()?
        .iter()
        .map(|input| match input.as_str() {
            Some(kind @ ("text" | "image")) => Some(kind.to_string()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    if input.is_empty()
        || !has_cost(row.get("cost"))
        || row.get("enabled") == Some(&Value::Bool(false))
    {
        return None;
    }
    let mut thinking_level_map = BTreeMap::new();
    if let Some(levels) = row.get("thinkingLevelMap") {
        let levels = levels.as_object()?;
        for level in THINKING_LEVELS {
            match levels.get(level) {
                None => {}
                Some(Value::Null) => {
                    thinking_level_map.insert(level.to_string(), None);
                }
                Some(Value::String(mapped)) => {
                    thinking_level_map.insert(level.to_string(), Some(mapped.clone()));
                }
                Some(_) => return None,
            }
        }
    }
    Some(RegistryModel {
        canonical_model_id: None,
        id,
        name,
        api: None,
        base_url: Some(base_url.to_string()),
        reasoning,
        input,
        context_window: Some(context_window),
        max_tokens: Some(max_tokens),
        status: None,
        compat: Map::new(),
        thinking_level_map,
    })
}

/// The models a `/config` document names, at the endpoint it names; `None` for a document
/// without an `https` endpoint free of credentials, query and fragment, or without models.
pub(crate) fn project(config: &Map<String, Value>) -> Option<Vec<RegistryModel>> {
    let base_url = config
        .get("baseUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let models = config.get("models")?.as_array()?;
    let endpoint = url::Url::parse(base_url).ok()?;
    if endpoint.scheme() != "https"
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return None;
    }
    let base_url = base_url.trim_end_matches('/');
    Some(
        models
            .iter()
            .filter_map(|row| model(row, base_url))
            .collect(),
    )
}

#[cfg(test)]
#[path = "live_catalog_radius_tests.rs"]
mod tests;
