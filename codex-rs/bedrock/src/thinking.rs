//! Claude thinking on Bedrock: the levels each route offers, the effort or budget a level sends,
//! and the output cap that leaves room for it.

use std::collections::BTreeMap;

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::resolve_claude_fable5_model_identity;
use codex_anthropic::model_contract::resolve_claude_model_identity;
use codex_anthropic::model_contract::resolve_claude_mythos5_model_identity;
use codex_anthropic::model_contract::resolve_claude_opus5_model_identity;
use codex_anthropic::model_contract::resolve_claude_sonnet5_model_identity;
use codex_anthropic::tool_projection::ToolChoice;
use serde_json::Value;
use serde_json::json;

use crate::model::BedrockModel;
use crate::model::claude_id_from_profile_name;
use crate::model::is_anthropic_claude;
use crate::model::is_gov_cloud;
use crate::model::requires_mandatory_adaptive_thinking;
use crate::model::supports_adaptive_thinking;
use crate::model::supports_native_xhigh_effort;
use crate::model::uses_fable5_contract;
use crate::model::uses_opus5_contract;

const BASE_LEVELS: [&str; 5] = ["off", "minimal", "low", "medium", "high"];
/// Output caps for a model whose real limit is unknown; adaptive requests leave them out so
/// Bedrock uses its own default.
const FALLBACK_MAX_TOKENS: [u64; 3] = [4096, 8192, 16_384];
const MIN_OUTPUT_TOKENS: u64 = 1024;

/// A route's thinking levels and its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingProfile {
    pub levels: Vec<&'static str>,
    pub default_level: Option<&'static str>,
}

/// Bedrock's model-ref pattern: an optional geography and `anthropic.` before the family, ending at
/// a separator.
fn names_family(model_ref: &str, families: &[&str]) -> bool {
    let lower = model_ref.to_lowercase();
    lower.match_indices(|_| true).any(|(index, _)| {
        if index > 0 && !matches!(lower.as_bytes()[index - 1], b'/' | b'.' | b':') {
            return false;
        }
        let mut rest = &lower[index..];
        for geography in ["us.", "eu.", "ap.", "apac.", "au.", "jp.", "global."] {
            if let Some(after) = rest.strip_prefix(geography) {
                rest = after;
                break;
            }
        }
        let rest = rest.strip_prefix("anthropic.").unwrap_or(rest);
        families.iter().any(|family| {
            rest.strip_prefix(family)
                .is_some_and(|after| after.is_empty() || after.starts_with(['-', '.', ':', '/']))
        })
    })
}

fn refs<'a>(model_id: &'a str, canonical: &'a str) -> [&'a str; 2] {
    [model_id, canonical]
}

fn is_opus_47_or_48(model_ref: &str) -> bool {
    names_family(
        model_ref,
        &[
            "claude-opus-4-7",
            "claude-opus-4.7",
            "claude-opus-4-8",
            "claude-opus-4.8",
        ],
    )
}

fn is_opus_46(model_ref: &str) -> bool {
    names_family(model_ref, &["claude-opus-4-6", "claude-opus-4.6"])
}

/// Claude Opus 4.7 or newer.
pub fn is_opus_47_or_newer(model_ref: &str) -> bool {
    names_family(model_ref, &["claude-opus-5"]) || is_opus_47_or_48(model_ref)
}

fn is_mythos_preview(model_ref: &str) -> bool {
    names_family(model_ref, &["claude-mythos-preview"])
}

fn is_sonnet_46(model_ref: &str) -> bool {
    names_family(model_ref, &["claude-sonnet-4-6", "claude-sonnet-4.6"])
}

fn claude_ref<'a>(model_id: &'a str, canonical: Option<&'a str>) -> ClaudeModelRef<'a> {
    ClaudeModelRef {
        id: Some(model_id),
        canonical_model_id: canonical,
        thinking_level_map: None,
    }
}

/// Whether the route takes `max` effort.
pub fn supports_native_max_effort(model_id: &str, canonical: Option<&str>) -> bool {
    let model = claude_ref(model_id, canonical);
    if resolve_claude_fable5_model_identity(model).is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || resolve_claude_opus5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
    {
        return true;
    }
    let canonical = resolve_claude_model_identity(model);
    refs(model_id, &canonical)
        .iter()
        .any(|model_ref| is_opus_46(model_ref) || is_opus_47_or_newer(model_ref))
}

/// The route's own effort for levels it maps.
pub fn native_thinking_level_map(
    model_id: &str,
    canonical: Option<&str>,
) -> Option<BTreeMap<String, Option<String>>> {
    let model = claude_ref(model_id, canonical);
    let map = |pairs: &[(&str, Option<&str>)]| {
        Some(
            pairs
                .iter()
                .map(|(level, effort)| (level.to_string(), effort.map(str::to_string)))
                .collect(),
        )
    };
    let modern = [
        ("off", Some("low")),
        ("minimal", Some("low")),
        ("xhigh", Some("xhigh")),
        ("max", Some("max")),
    ];
    if resolve_claude_fable5_model_identity(model).is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
    {
        return map(&modern);
    }
    if resolve_claude_opus5_model_identity(model).is_some() {
        return map(&[("xhigh", Some("xhigh")), ("max", Some("max"))]);
    }
    if !supports_native_max_effort(model_id, canonical) {
        return None;
    }
    let canonical = resolve_claude_model_identity(model);
    let xhigh = refs(model_id, &canonical)
        .iter()
        .any(|model_ref| is_opus_47_or_newer(model_ref))
        .then_some("xhigh");
    map(&[("xhigh", xhigh), ("max", Some("max"))])
}

/// The levels a Bedrock Claude route offers.
pub fn thinking_profile(model_id: &str, canonical: Option<&str>) -> ThinkingProfile {
    let trimmed = model_id.trim();
    let model = claude_ref(trimmed, canonical);
    let canonical = resolve_claude_model_identity(model);
    let model_refs = refs(trimmed, &canonical);
    let with = |extra: &[&'static str], default_level: Option<&'static str>| ThinkingProfile {
        levels: BASE_LEVELS.iter().chain(extra).copied().collect(),
        default_level,
    };
    let fable = resolve_claude_fable5_model_identity(model);
    if fable.is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
    {
        // Fable 5 keeps its Claude profile's default.
        let default_level = if fable.is_some() { "medium" } else { "high" };
        return with(&["xhigh", "adaptive", "max"], Some(default_level));
    }
    if resolve_claude_opus5_model_identity(model).is_some() {
        return with(&["xhigh", "adaptive", "max"], Some("high"));
    }
    if model_refs
        .iter()
        .any(|model_ref| is_opus_47_or_48(model_ref))
    {
        return with(&["xhigh", "adaptive", "max"], Some("off"));
    }
    if model_refs.iter().any(|model_ref| is_opus_46(model_ref)) {
        return with(&["adaptive", "max"], Some("adaptive"));
    }
    if model_refs
        .iter()
        .any(|model_ref| is_mythos_preview(model_ref))
    {
        return with(&["adaptive"], Some("adaptive"));
    }
    if model_refs.iter().any(|model_ref| is_sonnet_46(model_ref)) {
        return with(&["adaptive"], Some("adaptive"));
    }
    with(&[], None)
}

/// A request's thinking and output options.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConverseOptions {
    /// `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or `adaptive`.
    pub reasoning: Option<String>,
    pub thinking_budgets: BTreeMap<String, u64>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub tool_choice: Option<ToolChoice>,
    /// `summarized` or `omitted`.
    pub thinking_display: Option<String>,
    pub interleaved_thinking: Option<bool>,
}

fn adaptive_max_tokens(model: &BedrockModel, base: Option<u64>) -> Option<u64> {
    base.or_else(|| (!FALLBACK_MAX_TOKENS.contains(&model.max_tokens)).then_some(model.max_tokens))
}

fn default_budget(level: &str) -> u64 {
    match level {
        "minimal" => 1024,
        "low" => 2048,
        "medium" => 8192,
        "high" => 16_384,
        _ => 32_768,
    }
}

/// The shared helper's cap and budget.
fn adjust_max_tokens(
    base: Option<u64>,
    model_max: u64,
    level: &str,
    budgets: &BTreeMap<String, u64>,
) -> (u64, u64) {
    let level = if level == "xhigh" { "high" } else { level };
    let mut budget = budgets
        .get(level)
        .copied()
        .unwrap_or_else(|| default_budget(level));
    let max_tokens = match base {
        None => model_max,
        Some(base) => (base + budget).min(model_max),
    };
    if max_tokens <= budget {
        budget = max_tokens.saturating_sub(MIN_OUTPUT_TOKENS);
    }
    (max_tokens, budget)
}

/// Options from a level and an output cap.
pub fn resolve_options(
    model: &BedrockModel,
    reasoning: Option<&str>,
    max_tokens: Option<u64>,
    thinking_budgets: BTreeMap<String, u64>,
) -> ConverseOptions {
    let base = ConverseOptions {
        max_tokens,
        thinking_budgets: thinking_budgets.clone(),
        ..ConverseOptions::default()
    };
    if requires_mandatory_adaptive_thinking(model) {
        return ConverseOptions {
            max_tokens: adaptive_max_tokens(model, max_tokens),
            reasoning: reasoning.map(str::to_string),
            ..base
        };
    }
    let Some(reasoning) = reasoning else {
        let reasoning = uses_opus5_contract(model).then(|| "high".to_string());
        let max_tokens = if reasoning.is_some() || supports_adaptive_thinking(model) {
            adaptive_max_tokens(model, max_tokens)
        } else {
            max_tokens
        };
        return ConverseOptions {
            max_tokens,
            reasoning,
            ..base
        };
    };
    if reasoning == "off" {
        return ConverseOptions {
            max_tokens: if supports_adaptive_thinking(model) {
                adaptive_max_tokens(model, max_tokens)
            } else {
                max_tokens
            },
            reasoning: Some("off".to_string()),
            ..base
        };
    }
    if is_anthropic_claude(model) {
        if supports_adaptive_thinking(model) {
            return ConverseOptions {
                max_tokens: adaptive_max_tokens(model, max_tokens),
                reasoning: Some(reasoning.to_string()),
                ..base
            };
        }
        let (max_tokens, budget) =
            adjust_max_tokens(max_tokens, model.max_tokens, reasoning, &thinking_budgets);
        if budget < 1024 {
            return ConverseOptions {
                max_tokens: Some(max_tokens),
                reasoning: Some("off".to_string()),
                ..base
            };
        }
        let mut budgets = thinking_budgets;
        let clamped = if reasoning == "xhigh" {
            "high"
        } else {
            reasoning
        };
        budgets.insert(clamped.to_string(), budget);
        return ConverseOptions {
            max_tokens: Some(max_tokens),
            reasoning: Some(reasoning.to_string()),
            thinking_budgets: budgets,
            ..base
        };
    }
    ConverseOptions {
        reasoning: Some(reasoning.to_string()),
        ..base
    }
}

/// The scalar effort a mandatory-adaptive route sends when none is chosen.
fn mandatory_adaptive_default(model: &BedrockModel) -> String {
    let default_level = thinking_profile(&model.id, model.canonical_model_id.as_deref())
        .default_level
        .or_else(|| {
            claude_id_from_profile_name(&model.name)
                .and_then(|id| thinking_profile(&id, None).default_level)
        });
    match default_level {
        Some(level @ ("minimal" | "low" | "medium" | "high" | "xhigh" | "max")) => {
            level.to_string()
        }
        // Adaptive is a picker mode; the payload needs a scalar effort.
        _ => "high".to_string(),
    }
}

/// The effort a level sends.
fn effort(model: &BedrockModel, level: &str) -> String {
    match model.thinking_level_map.get(level) {
        Some(Some(mapped)) => return mapped.clone(),
        Some(None) if matches!(level, "xhigh" | "max") => return "high".to_string(),
        _ => {}
    }
    match level {
        "minimal" | "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" if supports_native_xhigh_effort(model) => "xhigh",
        "max"
            if supports_native_max_effort(&model.id, model.canonical_model_id.as_deref())
                || claude_id_from_profile_name(&model.name)
                    .is_some_and(|id| supports_native_max_effort(&id, None)) =>
        {
            "max"
        }
        _ => "high",
    }
    .to_string()
}

/// Claude's thinking request; `None` sends no thinking.
pub fn additional_model_request_fields(
    model: &BedrockModel,
    options: &ConverseOptions,
) -> Option<Value> {
    // Mandatory-adaptive routes keep `off` as the lowest effort.
    let mandatory = requires_mandatory_adaptive_thinking(model);
    let reasoning = match options.reasoning.as_deref() {
        Some("off") if mandatory => "low".to_string(),
        Some("off") => return None,
        Some(level) => level.to_string(),
        None if mandatory => mandatory_adaptive_default(model),
        None => return None,
    };
    if !model.reasoning && !uses_fable5_contract(model) && !supports_adaptive_thinking(model) {
        return None;
    }
    if !is_anthropic_claude(model) {
        return None;
    }
    // GovCloud's Converse schema does not take `display` yet.
    let display = (!is_gov_cloud(model)).then(|| {
        options
            .thinking_display
            .clone()
            .unwrap_or_else(|| "summarized".to_string())
    });
    if supports_adaptive_thinking(model) {
        let mut thinking = json!({ "type": "adaptive" });
        if let Some(display) = display {
            thinking["display"] = json!(display);
        }
        return Some(json!({
            "thinking": thinking,
            "output_config": { "effort": effort(model, &reasoning) },
        }));
    }
    // Manual thinking spends the high budget on xhigh.
    let level = if reasoning == "xhigh" {
        "high"
    } else {
        &reasoning
    };
    let default_budget = match reasoning.as_str() {
        "minimal" => 1024,
        "low" => 2048,
        "medium" => 8192,
        _ => 16_384,
    };
    let budget = options
        .thinking_budgets
        .get(level)
        .copied()
        .unwrap_or(default_budget);
    let mut thinking = json!({ "type": "enabled", "budget_tokens": budget });
    if let Some(display) = display {
        thinking["display"] = json!(display);
    }
    let mut fields = json!({ "thinking": thinking });
    if options.interleaved_thinking.unwrap_or(true) {
        fields["anthropic_beta"] = json!(["interleaved-thinking-2025-05-14"]);
    }
    Some(fields)
}

#[cfg(test)]
#[path = "thinking_tests.rs"]
mod tests;
