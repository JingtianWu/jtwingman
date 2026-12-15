//! Gemini's thinking controls: Gemini 3's levels, Gemini 2.5's budgets, and the payload rules the
//! Google provider applies before a request leaves.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::GoogleModel;
use crate::model::flash_supports_minimal_thinking;
use crate::model::gemini4_supports_xhigh_thinking;
use crate::model::is_gemini3_flash;
use crate::model::is_gemini3_pro;
use crate::model::is_gemini3_thinking_level;
use crate::model::is_gemini4;
use crate::model::is_gemini25_thinking_budget;
use crate::model::is_thinking_required;
use crate::request::RequestOptions;

/// Gemini's explicit native thinking levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
}

/// Native provider thinking controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThinkingConfig {
    Disabled,
    Enabled {
        level: Option<ThinkingLevel>,
        budget_tokens: Option<i64>,
    },
}

/// Gemini 3's or 4's level for a thinking level or budget.
pub fn gemini3_level(
    model_id: &str,
    level: Option<&str>,
    budget: Option<i64>,
) -> Option<&'static str> {
    if is_gemini3_pro(model_id) {
        match level {
            Some("off" | "minimal" | "low") => return Some("LOW"),
            Some("medium" | "high" | "max" | "xhigh") => return Some("HIGH"),
            Some("adaptive") => return None,
            _ => {}
        }
        let budget = budget.filter(|budget| *budget >= 0)?;
        return Some(if budget <= 2048 { "LOW" } else { "HIGH" });
    }
    let gemini4 = is_gemini4(model_id);
    if !gemini4 && !is_gemini3_flash(model_id) {
        return None;
    }
    let minimal = if !gemini4 && flash_supports_minimal_thinking(model_id) {
        "MINIMAL"
    } else {
        "LOW"
    };
    match level {
        Some("off" | "minimal") => return Some(minimal),
        Some("low") => return Some("LOW"),
        Some("medium") => return Some("MEDIUM"),
        Some("max" | "xhigh") if gemini4_supports_xhigh_thinking(model_id) => return Some("XHIGH"),
        Some("high" | "max" | "xhigh") => return Some("HIGH"),
        Some("adaptive") => return None,
        _ => {}
    }
    let budget = budget.filter(|budget| *budget >= 0)?;
    Some(match budget {
        0 => minimal,
        1..=2048 => "LOW",
        2049..=8192 => "MEDIUM",
        _ => "HIGH",
    })
}

/// Removes a zero budget for models that only work in thinking mode.
pub fn strip_invalid_budget(config: &mut Map<String, Value>, model_id: &str) -> bool {
    if config.get("thinkingBudget") != Some(&json!(0)) || !is_thinking_required(model_id) {
        return false;
    }
    config.remove("thinkingBudget");
    true
}

fn normalized(model_id: &str, mut config: Map<String, Value>) -> Option<Map<String, Value>> {
    strip_invalid_budget(&mut config, model_id);
    (!config.is_empty()).then_some(config)
}

fn disabled_config(model_id: &str) -> Option<Map<String, Value>> {
    if let Some(level) = gemini3_level(model_id, Some("off"), None) {
        return Some(Map::from_iter([(
            "thinkingLevel".to_string(),
            json!(level),
        )]));
    }
    normalized(
        model_id,
        Map::from_iter([("thinkingBudget".to_string(), json!(0))]),
    )
}

/// Gemini 2.5's budget for a thinking level.
fn thinking_budget(model_id: &str, level: &str) -> Option<i64> {
    let level = if matches!(level, "xhigh" | "max") {
        "high"
    } else {
        level
    };
    let index = ["minimal", "low", "medium", "high"]
        .iter()
        .position(|known| *known == level)?;
    let budgets: [i64; 4] = if model_id.contains("2.5-pro") {
        [128, 2048, 8192, 32768]
    } else if model_id.contains("2.5-flash-lite") {
        [512, 2048, 8192, 24576]
    } else if model_id.contains("2.5-flash") {
        [128, 2048, 8192, 24576]
    } else {
        return None;
    };
    Some(budgets[index])
}

/// The request's `thinkingConfig` for the turn's thinking level; `None` sends none.
pub fn thinking_config(
    model: &GoogleModel,
    options: &RequestOptions,
) -> Result<Option<Map<String, Value>>, String> {
    if !model.reasoning {
        return Ok(None);
    }
    let id = model.id.as_str();
    if let Some(thinking) = &options.thinking {
        let ThinkingConfig::Enabled {
            level,
            budget_tokens,
        } = thinking
        else {
            return Ok(disabled_config(id));
        };
        let mut config = Map::from_iter([("includeThoughts".to_string(), json!(true))]);
        if let Some(level) = level {
            let level = match level {
                ThinkingLevel::Minimal => "minimal",
                ThinkingLevel::Low => "low",
                ThinkingLevel::Medium => "medium",
                ThinkingLevel::High => "high",
            };
            let resolved = gemini3_level(id, Some(level), None)
                .map(str::to_string)
                .unwrap_or_else(|| level.to_uppercase());
            config.insert("thinkingLevel".to_string(), json!(resolved));
        } else if let Some(budget) = budget_tokens {
            if let Some(level) = gemini3_level(id, None, Some(*budget)) {
                config.insert("thinkingLevel".to_string(), json!(level));
            } else {
                config.insert("thinkingBudget".to_string(), json!(budget));
            }
        }
        return Ok(normalized(id, config));
    }
    let level = options.thinking_level.as_deref();
    let Some(level) = level.filter(|level| *level != "off") else {
        return Ok(disabled_config(id));
    };
    if level == "adaptive" {
        if is_gemini3_thinking_level(id) {
            return Ok(Some(Map::from_iter([(
                "includeThoughts".to_string(),
                json!(true),
            )])));
        }
        if is_gemini25_thinking_budget(id) {
            return Ok(normalized(
                id,
                Map::from_iter([
                    ("includeThoughts".to_string(), json!(true)),
                    ("thinkingBudget".to_string(), json!(-1)),
                ]),
            ));
        }
    }
    if is_gemini3_thinking_level(id) {
        let level = gemini3_level(id, Some(level), None)
            .ok_or_else(|| "Unsupported thinking level".to_string())?;
        return Ok(Some(Map::from_iter([
            ("includeThoughts".to_string(), json!(true)),
            ("thinkingLevel".to_string(), json!(level)),
        ])));
    }
    let mut config = Map::from_iter([("includeThoughts".to_string(), json!(true))]);
    let effort = if matches!(level, "max" | "xhigh") {
        "high"
    } else {
        level
    };
    if let Some(budget) = options
        .thinking_budgets
        .get(effort)
        .copied()
        .or_else(|| thinking_budget(id, level))
    {
        config.insert("thinkingBudget".to_string(), json!(budget));
    }
    Ok(normalized(id, config))
}

fn is_gemma4(model_id: &str) -> bool {
    model_id.to_lowercase().starts_with("gemma-4")
}

fn gemma4_level_for(level: Option<&str>) -> Option<&'static str> {
    match level? {
        "minimal" | "low" => Some("MINIMAL"),
        "medium" | "adaptive" | "high" | "max" | "xhigh" => Some("HIGH"),
        _ => None,
    }
}

fn gemma4_level_of(value: Option<&Value>) -> Option<&'static str> {
    match value?.as_str()?.trim().to_uppercase().as_str() {
        "MINIMAL" | "LOW" => Some("MINIMAL"),
        "MEDIUM" | "HIGH" => Some("HIGH"),
        _ => None,
    }
}

/// Normalizes the request's thinking config for the model before it leaves.
pub fn sanitize_payload(payload: &mut Map<String, Value>, model_id: &str, level: Option<&str>) {
    let Some(Value::Object(generation)) = payload.get_mut("generationConfig") else {
        return;
    };
    let Some(Value::Object(config)) = generation.get_mut("thinkingConfig") else {
        return;
    };
    let mut drop_config = false;
    if is_gemma4(model_id) {
        // Gemma 4 takes a level but not a budget; a budget maps to a level first.
        let current = gemma4_level_of(config.get("thinkingLevel"));
        let explicit = gemma4_level_for(level);
        let disabled_by_budget = config
            .get("thinkingBudget")
            .and_then(Value::as_f64)
            .is_some_and(|budget| budget <= 0.0);
        let had_budget = config.contains_key("thinkingBudget");
        config.remove("thinkingBudget");
        if level == Some("off") || (disabled_by_budget && explicit.is_none() && current.is_none()) {
            config.remove("thinkingLevel");
            drop_config = config.is_empty();
        } else if let Some(mapped) = explicit.or(current).or(had_budget.then_some("MINIMAL")) {
            config.insert("thinkingLevel".to_string(), json!(mapped));
        }
    } else {
        let budget = config.get("thinkingBudget").and_then(Value::as_i64);
        if level == Some("adaptive") && is_gemini25_thinking_budget(model_id) {
            config.remove("thinkingLevel");
            config.insert("thinkingBudget".to_string(), json!(-1));
        } else if level == Some("adaptive") && is_gemini3_thinking_level(model_id) {
            // Gemini 3's adaptive mode leaves both controls to the provider.
            config.remove("thinkingBudget");
            config.remove("thinkingLevel");
            drop_config = config.is_empty();
        } else if is_gemini3_thinking_level(model_id) {
            let mapped = gemini3_level(model_id, level, budget);
            config.remove("thinkingBudget");
            if let Some(mapped) = mapped {
                config.insert("thinkingLevel".to_string(), json!(mapped));
            }
            drop_config = config.is_empty();
        } else if strip_invalid_budget(config, model_id) {
            drop_config = config.is_empty();
        } else if budget.is_some_and(|budget| budget < 0) {
            // A negative budget is invalid on Google-compatible backends.
            config.remove("thinkingBudget");
            drop_config = config.is_empty();
        }
    }
    if drop_config {
        generation.remove("thinkingConfig");
    }
}

/// The thinking levels a Gemini model offers and the one it starts at (`medium`, else the
/// closest offered level below it); `None` for a model that does not think. Gemini 3 models
/// offer theirs even when the catalog says they do not reason.
pub fn thinking_profile(
    model_id: &str,
    reasoning: bool,
) -> Option<(Vec<&'static str>, &'static str)> {
    let model_id = model_id.strip_prefix("models/").unwrap_or(model_id);
    if !reasoning && !is_gemini3_thinking_level(model_id) {
        return None;
    }
    Some(if is_gemini3_pro(model_id) {
        (vec!["off", "low", "adaptive", "high"], "adaptive")
    } else if is_gemini4(model_id) {
        let mut levels = vec!["low", "medium", "adaptive", "high"];
        if gemini4_supports_xhigh_thinking(model_id) {
            levels.push("xhigh");
        }
        (levels, "medium")
    } else {
        (
            vec!["off", "minimal", "low", "medium", "adaptive", "high"],
            "medium",
        )
    })
}

#[cfg(test)]
#[path = "thinking_tests.rs"]
mod tests;
