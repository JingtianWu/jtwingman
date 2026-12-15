//! Thinking levels and the reasoning effort a Chat Completions request sends.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::Value;

use crate::model::CompletionsModel;

/// The thinking levels a catalog orders, from weakest to strongest.
pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const ENABLED_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
const GENERIC_EFFORTS: [&str; 3] = ["low", "medium", "high"];
const GPT_5_EFFORTS: [&str; 4] = ["minimal", "low", "medium", "high"];
const GPT_51_EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];
const GPT_52_EFFORTS: [&str; 5] = ["none", "low", "medium", "high", "xhigh"];
const GPT_CODEX_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const GPT_PRO_EFFORTS: [&str; 3] = ["medium", "high", "xhigh"];
const GPT_5_PRO_EFFORTS: [&str; 1] = ["high"];
const GPT_51_CODEX_MAX_EFFORTS: [&str; 4] = ["none", "medium", "high", "xhigh"];
const GPT_51_CODEX_MINI_EFFORTS: [&str; 1] = ["medium"];

fn is_canonical_effort(effort: &str) -> bool {
    effort == "none" || effort == "off" || ENABLED_EFFORTS.contains(&effort)
}

fn is_disabled_effort(effort: &str) -> bool {
    effort == "none" || effort == "off"
}

/// User-facing effort names as API names; provider-native values keep their case.
pub fn normalize_effort(effort: &str) -> String {
    let trimmed = effort.trim();
    let folded = trimmed.to_lowercase();
    if is_canonical_effort(&folded) {
        folded
    } else {
        trimmed.to_string()
    }
}

/// Whether an effort asks for reasoning.
pub fn is_thinking_enabled(effort: &str) -> bool {
    let normalized = effort.trim().to_lowercase();
    normalized != "off" && normalized != "none"
}

fn owned(efforts: &[&str]) -> Vec<String> {
    efforts.iter().map(|effort| (*effort).to_string()).collect()
}

/// A model id without its dated snapshot suffix.
fn normalize_model_id(id: &str) -> String {
    static DATED: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"-\d{4}-\d{2}-\d{2}$").ok());
    let id = id.to_lowercase();
    match DATED.as_ref() {
        Some(dated) => dated.replace(&id, "").into_owned(),
        None => id,
    }
}

fn matches(pattern: &'static LazyLock<Option<Regex>>, id: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(id))
}

/// The efforts the model's flags declare: none when it takes no effort.
pub(crate) fn compat_efforts(model: &CompletionsModel) -> Option<Vec<String>> {
    if model.compat_bool("supportsReasoningEffort") == Some(false) {
        return Some(Vec::new());
    }
    let Some(Value::Array(raw)) = model.compat.get("supportedReasoningEfforts") else {
        return None;
    };
    let mut efforts: Vec<String> = Vec::new();
    for effort in raw.iter().filter_map(Value::as_str).map(str::trim) {
        if !effort.is_empty() && !efforts.iter().any(|known| known == effort) {
            efforts.push(effort.to_string());
        }
    }
    Some(efforts)
}

/// The efforts a model declares or is known to take; none for an unknown compatible model.
pub fn model_reasoning_efforts(model: &CompletionsModel) -> Option<Vec<String>> {
    static GPT_56: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^gpt-5\.6(?:-|$)").ok());
    static GPT_CODEX: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^gpt-5(?:\.\d+)?-codex(?:-|$)").ok());
    static GPT_PRO: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^gpt-5\.[2-9](?:\.\d+)?-pro(?:-|$)").ok());
    static GPT_52: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^gpt-5\.[2-9](?:\.\d+)?(?:-|$)").ok());
    static GPT_51: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^gpt-5\.1(?:-|$)").ok());
    static GPT_5: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^gpt-5(?:-|$)").ok());

    if let Some(efforts) = compat_efforts(model) {
        return Some(efforts);
    }
    let id = normalize_model_id(&model.id);
    // Chat Completions takes no `max` effort.
    let efforts: &[&str] = match id.as_str() {
        "gpt-6.3-astra" | "gpt-6.2-sol" | "gpt-6.2-astra" | "gpt-6-astra" | "gpt-6.1-sol" => {
            &GPT_CODEX_EFFORTS
        }
        "gpt-6.1-terra" | "gpt-6-sol" | "gpt-6-luna" => &GPT_52_EFFORTS,
        _ if matches(&GPT_56, &id) => &GPT_52_EFFORTS,
        "gpt-5.1-codex-mini" => &GPT_51_CODEX_MINI_EFFORTS,
        "gpt-5.1-codex-max" => &GPT_51_CODEX_MAX_EFFORTS,
        _ if matches(&GPT_CODEX, &id) => &GPT_CODEX_EFFORTS,
        "gpt-5-pro" => &GPT_5_PRO_EFFORTS,
        _ if matches(&GPT_PRO, &id) => &GPT_PRO_EFFORTS,
        _ if matches(&GPT_52, &id) => &GPT_52_EFFORTS,
        _ if matches(&GPT_51, &id) => &GPT_51_EFFORTS,
        _ if matches(&GPT_5, &id) => &GPT_5_EFFORTS,
        _ => return None,
    };
    Some(owned(efforts))
}

fn supported_reasoning_efforts(model: &CompletionsModel) -> Vec<String> {
    model_reasoning_efforts(model).unwrap_or_else(|| owned(&GENERIC_EFFORTS))
}

/// The model's reasoning-effort renames, string pairs only.
fn effort_map(model: &CompletionsModel) -> BTreeMap<String, String> {
    let Some(Value::Object(map)) = model.compat.get("reasoningEffortMap") else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(level, effort)| Some((level.clone(), effort.as_str()?.to_string())))
        .collect()
}

/// A mapping's value for an effort; canonical names also match keys in another case.
fn effort_mapping(effort: &str, mapping: &BTreeMap<String, String>) -> Option<String> {
    let requested = normalize_effort(effort);
    mapping.get(&requested).cloned().or_else(|| {
        is_canonical_effort(&requested)
            .then(|| {
                mapping
                    .iter()
                    .find(|(key, _)| normalize_effort(key) == requested)
                    .map(|(_, value)| value.clone())
            })
            .flatten()
    })
}

/// The supported effort closest to the requested one.
fn effort_for_model(
    model: &CompletionsModel,
    effort: &str,
    fallback_map: &BTreeMap<String, String>,
) -> Option<String> {
    let requested = normalize_effort(effort);
    let normalized = effort_mapping(&requested, fallback_map)
        .map(|mapped| mapped.trim().to_string())
        .unwrap_or_else(|| requested.clone());
    let supported = supported_reasoning_efforts(model);
    if supported.contains(&normalized) {
        return Some(normalized);
    }
    if requested == "off" && supported.iter().any(|effort| effort == "none") {
        return Some("none".to_string());
    }
    if is_disabled_effort(&requested) || is_disabled_effort(&normalized) {
        return None;
    }
    let ranked: Vec<&str> = ENABLED_EFFORTS
        .iter()
        .copied()
        .filter(|effort| supported.iter().any(|known| known == effort))
        .collect();
    ENABLED_EFFORTS
        .iter()
        .position(|effort| *effort == normalized)
        .and_then(|rank| {
            ranked
                .iter()
                .rev()
                .find(|effort| ENABLED_EFFORTS.iter().position(|e| e == *effort) <= Some(rank))
                .or(ranked.first())
                .map(|effort| (*effort).to_string())
        })
        .or_else(|| {
            supported
                .iter()
                .find(|effort| !is_disabled_effort(&normalize_effort(effort)))
                .cloned()
        })
}

/// The effort that turns the model's reasoning off, if it takes one.
pub(crate) fn disabled_effort(model: &CompletionsModel) -> Option<String> {
    effort_for_model(model, "off", &effort_map(model))
}

/// The levels the model's effort renames name; none for a model that takes only on and off.
pub(crate) fn mapped_thinking_levels(model: &CompletionsModel) -> Vec<&'static str> {
    let binary_only = matches!(
        model.compat_str("thinkingFormat"),
        Some("qwen" | "qwen-chat-template" | "zai")
    );
    let no_efforts = matches!(
        model.compat.get("supportedReasoningEfforts"),
        Some(Value::Array(efforts)) if efforts.is_empty()
    );
    if binary_only || model.compat_bool("supportsReasoningEffort") == Some(false) || no_efforts {
        return Vec::new();
    }
    let Some(Value::Object(mapping)) = model.compat.get("reasoningEffortMap") else {
        return Vec::new();
    };
    let mapped: Vec<String> = mapping
        .iter()
        .filter(|(_, effort)| {
            effort
                .as_str()
                .is_some_and(|effort| !effort.trim().is_empty())
        })
        .map(|(level, _)| level.trim().to_lowercase())
        .collect();
    THINKING_LEVELS
        .iter()
        .copied()
        .filter(|level| mapped.iter().any(|mapped| mapped == level))
        .collect()
}

/// The thinking levels a model offers.
pub fn supported_thinking_levels(model: &CompletionsModel) -> Vec<&'static str> {
    if !model.reasoning {
        return vec!["off"];
    }
    let efforts = model_reasoning_efforts(model);
    let mapped_levels = mapped_thinking_levels(model);
    THINKING_LEVELS
        .iter()
        .copied()
        .filter(|level| {
            let mapped = model.thinking_level_map.get(*level);
            if mapped == Some(&None) {
                return false;
            }
            if *level == "xhigh" || *level == "max" {
                return efforts.as_ref().is_none_or(|efforts| !efforts.is_empty())
                    && (mapped.is_some()
                        || mapped_levels.contains(level)
                        || efforts
                            .as_ref()
                            .is_some_and(|efforts| efforts.iter().any(|e| e == level)));
            }
            true
        })
        .collect()
}

/// The supported level closest to the requested one. Turning off `xhigh` or `max` prefers a
/// lower level, to avoid raising cost; other gaps prefer the next stronger level.
pub fn clamp_thinking_level(model: &CompletionsModel, level: &str) -> &'static str {
    let available = supported_thinking_levels(model);
    if let Some(level) = available.iter().find(|available| **available == level) {
        return level;
    }
    let Some(requested) = THINKING_LEVELS.iter().position(|known| *known == level) else {
        return available.first().copied().unwrap_or("off");
    };
    let lower_first =
        (level == "xhigh" || level == "max") && model.thinking_level_map.get(level) == Some(&None);
    let lower = THINKING_LEVELS[..requested].iter().rev();
    let upper = THINKING_LEVELS[requested..].iter();
    let candidates: Vec<&&str> = if lower_first {
        lower.chain(upper).collect()
    } else {
        upper.chain(lower).collect()
    };
    candidates
        .into_iter()
        .find(|candidate| available.contains(candidate))
        .copied()
        .or_else(|| available.first().copied())
        .unwrap_or("off")
}

/// What a request asks of the model's reasoning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestReasoning {
    /// The scalar effort to send.
    pub effort: Option<String>,
    /// Whether binary thinking controls turn reasoning on; none when nothing was asked.
    pub thinking_enabled: Option<bool>,
}

/// The effort and thinking switch for a requested level. A logical `off` can map to a minimum
/// effort; native `none` comes only from an explicit mapping.
pub fn request_reasoning(model: &CompletionsModel, reasoning: Option<&str>) -> RequestReasoning {
    let requested = normalize_effort(reasoning.unwrap_or("off"));
    // Outer `None` is no mapping; `Some(None)` turns the level off.
    let model_mapped = THINKING_LEVELS
        .contains(&requested.as_str())
        .then(|| model.thinking_level_map.get(&requested).cloned())
        .flatten();
    let mapped = if model_mapped == Some(None) {
        Some(None)
    } else {
        effort_mapping(&requested, &effort_map(model))
            .map(Some)
            .or(model_mapped)
    };
    let intent = match &mapped {
        Some(Some(value)) => Some(value.trim().to_string()),
        Some(None) => None,
        None => reasoning.map(|_| requested.clone()),
    };
    let supported = model_reasoning_efforts(model);
    let effort = match &intent {
        Some(_) if !model.reasoning || supported.as_ref().is_some_and(Vec::is_empty) => None,
        None => None,
        Some(intent) => match supported {
            None if mapped.is_some() => Some(intent.clone()),
            None if requested == "off" => Some("none".to_string()),
            None => Some(requested),
            Some(_) => effort_for_model(
                model,
                &requested,
                &BTreeMap::from([(requested.clone(), intent.clone())]),
            ),
        },
    };
    let thinking_enabled = intent.as_ref().map(|intent| {
        let normalized = normalize_effort(intent);
        model.reasoning && !is_disabled_effort(&normalized)
    });
    RequestReasoning {
        effort,
        thinking_enabled,
    }
}

#[cfg(test)]
#[path = "reasoning_tests.rs"]
mod tests;
