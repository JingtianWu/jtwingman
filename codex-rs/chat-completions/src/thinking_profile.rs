//! The thinking levels a Chat Completions model offers and its default: its provider's own,
//! normalized against the model's catalog entry.

use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::Value;

use crate::model::CompletionsModel;
use crate::providers::is_vllm_nemotron_thinking_model;
use crate::reasoning::mapped_thinking_levels;

/// A level a model offers, with the name a picker shows for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingLevelOption {
    pub id: &'static str,
    pub label: &'static str,
}

/// The levels a model offers, weakest first, and the level a conversation starts at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingProfile {
    pub levels: Vec<ThinkingLevelOption>,
    pub default_level: &'static str,
}

/// A provider's profile before it is checked against the model's catalog.
struct ProviderProfile {
    levels: Vec<ThinkingLevelOption>,
    default_level: Option<&'static str>,
    /// Kept for a model the catalog says does not reason (it always does).
    preserve_when_catalog_reasoning_false: bool,
}

const BASE_LEVELS: [&str; 5] = ["off", "minimal", "low", "medium", "high"];
const ALL_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// A level's strength, for comparing levels; `adaptive` ranks with `medium`.
fn rank(level: &str) -> Option<u32> {
    Some(match level {
        "off" => 0,
        "minimal" => 10,
        "low" => 20,
        "medium" | "adaptive" => 30,
        "high" => 40,
        "xhigh" => 60,
        "max" => 70,
        _ => return None,
    })
}

/// The canonical name of a level.
fn canonical_level(level: &str) -> Option<&'static str> {
    let folded: String = level
        .trim()
        .to_lowercase()
        .chars()
        .filter(|ch| !matches!(ch, ' ' | '_' | '-'))
        .collect();
    Some(match folded.as_str() {
        "off" | "none" => "off",
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "adaptive" | "auto" => "adaptive",
        "xhigh" => "xhigh",
        "max" => "max",
        _ => return None,
    })
}

fn option(id: &'static str) -> ThinkingLevelOption {
    ThinkingLevelOption { id, label: id }
}

fn labelled(id: &'static str, label: &'static str) -> ThinkingLevelOption {
    ThinkingLevelOption { id, label }
}

fn profile(levels: Vec<ThinkingLevelOption>, default_level: &'static str) -> ProviderProfile {
    ProviderProfile {
        levels,
        default_level: Some(default_level),
        preserve_when_catalog_reasoning_false: false,
    }
}

fn plain(levels: &[&'static str], default_level: &'static str) -> ProviderProfile {
    profile(levels.iter().copied().map(option).collect(), default_level)
}

/// Off and a single on level.
fn binary(
    on: &'static str,
    on_label: &'static str,
    default_level: &'static str,
) -> ProviderProfile {
    profile(vec![option("off"), labelled(on, on_label)], default_level)
}

/// A model that always reasons and takes no control.
fn fixed_reasoning() -> ProviderProfile {
    profile(vec![labelled("off", "always on")], "off")
}

/// The efforts the model declares, with off.
fn effort_profile(model: &CompletionsModel) -> Option<ProviderProfile> {
    let Some(Value::Array(efforts)) = model.compat.get("supportedReasoningEfforts") else {
        return None;
    };
    if efforts.is_empty() {
        return None;
    }
    let accepted: Vec<&str> = efforts
        .iter()
        .filter_map(Value::as_str)
        .map(|effort| if effort == "none" { "off" } else { effort })
        .chain(["off"])
        .collect();
    let levels: Vec<&'static str> = ALL_LEVELS
        .iter()
        .copied()
        .filter(|level| accepted.contains(level))
        .collect();
    let default_level = ["medium", "high", "low"]
        .into_iter()
        .find(|level| accepted.contains(level))
        .unwrap_or("off");
    Some(plain(&levels, default_level))
}

fn last_path_segment(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// Baseten's chat-template thinking models.
pub(crate) fn uses_baseten_chat_template_thinking(model_id: &str) -> bool {
    matches!(
        model_id.trim().to_lowercase().as_str(),
        "zai-org/glm-4.7"
            | "zai-org/glm-5.2"
            | "zai-org/glm-5.2-fast"
            | "moonshotai/kimi-k2.6"
            | "moonshotai/kimi-k2.7-code"
            | "nvidia/nvidia-nemotron-3-ultra-550b-a55b"
    )
}

/// DeepSeek's V4 models from its catalog.
pub(crate) fn is_deepseek_v4_model_id(model_id: &str) -> bool {
    matches!(
        model_id.to_lowercase().as_str(),
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-pro" | "deepseek-v4-flash-vision-exp"
    )
}

/// Fireworks' Kimi K2.5 and K2.6.
pub(crate) fn is_fireworks_kimi_model_id(model_id: &str) -> bool {
    static KIMI: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^kimi-k2(?:p[56]|[.-][56])(?:[-_].+)?$").ok());
    let id = model_id.trim().to_lowercase();
    KIMI.as_ref()
        .is_some_and(|kimi| kimi.is_match(last_path_segment(&id)))
}

/// MiMo's reasoning models.
pub(crate) fn is_mimo_reasoning_model_id(model_id: &str) -> bool {
    matches!(
        model_id.to_lowercase().as_str(),
        "mimo-v2.5"
            | "mimo-v2.5-pro"
            | "mimo-v2.6-flash"
            | "mimo-v2.6-pro"
            | "mimo-v2.6-pro-ultraspeed"
    )
}

/// Qwen 3.8.
pub(crate) fn is_qwen_38_model_id(model_id: &str) -> bool {
    matches!(
        model_id.trim().to_lowercase().as_str(),
        "qwen3.8-max" | "qwen3.8-flash"
    )
}

/// Moonshot's models that always reason, with the one level they take.
pub(crate) fn moonshot_always_thinking_level(model_id: &str) -> Option<ThinkingLevelOption> {
    match model_id.trim().to_lowercase().as_str() {
        "kimi-k3" | "kimi-k3.1-pro" | "kimi-k3.1-pro-highspeed" => Some(option("max")),
        "kimi-k2.7-code" | "kimi-k2.7-code-highspeed" => Some(labelled("low", "on")),
        _ => None,
    }
}

/// Z.AI's GLM version with its own effort ladder.
pub(crate) fn glm_effort_version(model_id: &str) -> Option<&'static str> {
    let id = model_id.trim().to_lowercase();
    if id.starts_with("glm-5.4") || id.starts_with("glm-5.3") {
        // GLM-5.4 takes GLM-5.3's efforts, and neither turns thinking off.
        Some("5.3")
    } else if id.starts_with("glm-5.2") {
        Some("5.2")
    } else {
        None
    }
}

/// Qwen4 Max, which takes `low`, `high` and `xhigh`.
pub(crate) fn is_qwen_4_model_id(model_id: &str) -> bool {
    model_id.trim().eq_ignore_ascii_case("qwen4-max")
}

fn qwen_profile(model_id: &str) -> Option<ProviderProfile> {
    if is_qwen_4_model_id(model_id) {
        return Some(plain(&["off", "low", "high", "xhigh"], "high"));
    }
    is_qwen_38_model_id(model_id).then(|| plain(&["off", "low", "medium", "xhigh"], "xhigh"))
}

fn qwen_token_plan_profile(model_id: &str) -> Option<ProviderProfile> {
    if let Some(profile) = qwen_profile(model_id) {
        return Some(profile);
    }
    let id = model_id.trim().to_lowercase();
    if id == "minimax-m2.5" || id.starts_with("kimi-k2.7-code") {
        return Some(ProviderProfile {
            preserve_when_catalog_reasoning_false: true,
            ..profile(vec![labelled("low", "on")], "low")
        });
    }
    if id.starts_with("deepseek-v4") {
        return Some(plain(&ALL_LEVELS, "high"));
    }
    if id.starts_with("glm-") {
        let levels: &[&'static str] = if id == "glm-5.2" {
            &ALL_LEVELS
        } else {
            &ALL_LEVELS[..6]
        };
        return Some(plain(levels, "high"));
    }
    None
}

fn opencode_go_profile(model: &CompletionsModel) -> Option<ProviderProfile> {
    let id = model.id.trim().to_lowercase();
    if matches!(id.as_str(), "kimi-k2.5" | "kimi-k2.6" | "kimi-k2.7-code") {
        return Some(plain(&["off"], "off"));
    }
    if let Some(profile) = effort_profile(model) {
        return Some(profile);
    }
    match id.as_str() {
        "minimax-m3" => Some(binary("high", "on", "high")),
        "minimax-m2.5" | "minimax-m2.7" => {
            Some(profile(vec![labelled("high", "always on")], "high"))
        }
        _ if model.reasoning => Some(fixed_reasoning()),
        _ => None,
    }
}

/// The provider plugin's profile for the model, if it has one.
fn provider_profile(model: &CompletionsModel) -> Option<ProviderProfile> {
    let id = model.id.as_str();
    match model.provider.as_str() {
        "baseten" => {
            let normalized = id.trim().to_lowercase();
            if normalized == "zai-org/glm-5.2" || normalized == "zai-org/glm-5.2-fast" {
                Some(plain(&["off", "high", "max"], "off"))
            } else if uses_baseten_chat_template_thinking(&normalized) {
                Some(binary("low", "on", "off"))
            } else {
                None
            }
        }
        "deepseek" => is_deepseek_v4_model_id(id).then(|| plain(&ALL_LEVELS, "high")),
        "fireworks" | "fireworks-ai" => {
            is_fireworks_kimi_model_id(id).then(|| plain(&["off"], "off"))
        }
        "mistral" => matches!(
            id,
            "mistral-small-latest" | "mistral-small-2603" | "mistral-medium-3-5"
        )
        .then(|| {
            plain(
                &[
                    "off", "minimal", "low", "medium", "high", "xhigh", "adaptive", "max",
                ],
                "off",
            )
        }),
        "moonshot" => Some(match moonshot_always_thinking_level(id) {
            Some(level) => ProviderProfile {
                preserve_when_catalog_reasoning_false: true,
                ..profile(vec![level], level.id)
            },
            None => binary("low", "on", "off"),
        }),
        // OpenCode's Claude models speak Anthropic Messages and take Claude's profile there.
        "opencode" => effort_profile(model).or_else(|| model.reasoning.then(fixed_reasoning)),
        "opencode-go" => opencode_go_profile(model),
        "qwen" | "modelstudio" | "qwencloud" => qwen_profile(id),
        "qwen-token-plan" => qwen_token_plan_profile(id),
        // Native efforts for reasoning models, Cloud's full-effort families included.
        "ollama" | "ollama-cloud" => {
            let cloud = model.provider == "ollama-cloud" || is_ollama_cloud_ref(id);
            Some(
                if model.reasoning || (cloud && supports_ollama_cloud_full_effort(id)) {
                    plain(&["off", "low", "medium", "high", "max"], "off")
                } else {
                    plain(&["off"], "off")
                },
            )
        }
        "vllm" if model.reasoning => {
            let qwen_format = matches!(
                model.compat_str("thinkingFormat"),
                Some("qwen" | "qwen-chat-template")
            );
            (qwen_format || is_vllm_nemotron_thinking_model(id)).then(|| binary("low", "on", "off"))
        }
        "xiaomi" | "xiaomi-token-plan" => {
            is_mimo_reasoning_model_id(id).then(|| plain(&ALL_LEVELS, "high"))
        }
        "zai" => Some(match glm_effort_version(id) {
            Some("5.3") => plain(&["low", "high", "max"], "max"),
            Some(_) => plain(&["off", "low", "high", "max"], "off"),
            None => binary("low", "on", "off"),
        }),
        _ => None,
    }
}

/// A model ref with Ollama's hosted `:cloud` or `-cloud` source suffix.
fn is_ollama_cloud_ref(model_id: &str) -> bool {
    let normalized = model_id.trim().to_lowercase();
    let suffix = |text: &str| -> Option<(String, bool)> {
        let separator = text.rfind(':')?;
        let source = &text[separator + 1..];
        if source == "cloud" || source == "local" {
            return Some((text[..separator].to_string(), source == "cloud"));
        }
        (!source.contains('/') && source.ends_with("-cloud"))
            .then(|| (text[..text.len() - 6].to_string(), true))
    };
    suffix(&normalized).is_some_and(|(base, cloud)| cloud && suffix(&base).is_none())
}

/// Ollama Cloud families that take every effort.
fn supports_ollama_cloud_full_effort(model_id: &str) -> bool {
    let lower = model_id.trim().to_lowercase();
    let normalized = lower
        .strip_suffix(":cloud")
        .or_else(|| lower.strip_suffix("-cloud"))
        .unwrap_or(&lower);
    matches!(
        normalized,
        "glm-5.2" | "deepseek-v4-flash" | "deepseek-v4-pro"
    )
}

/// Whether the model's thinking-level map leaves `level` on.
fn not_turned_off(model: &CompletionsModel, level: &str) -> bool {
    model.thinking_level_map.get(level) != Some(&None)
}

fn append_level(levels: &mut Vec<ThinkingLevelOption>, id: &'static str) {
    if !levels.iter().any(|level| level.id == id) {
        levels.push(option(id));
        levels.sort_by_key(|level| rank(level.id).unwrap_or(0));
    }
}

/// Drops the levels the model's map turns off and adds the strong levels its effort renames name.
fn normalize(
    model: &CompletionsModel,
    levels: Vec<ThinkingLevelOption>,
    default_level: Option<&'static str>,
    mapped: &[&'static str],
) -> (Vec<ThinkingLevelOption>, Option<&'static str>) {
    let had_levels = !levels.is_empty();
    let mut kept: Vec<ThinkingLevelOption> = Vec::new();
    for level in levels {
        let Some(id) = canonical_level(level.id) else {
            continue;
        };
        if id == "adaptive" || not_turned_off(model, id) {
            let label = if level.label.trim().is_empty() {
                id
            } else {
                level.label
            };
            kept.retain(|existing| existing.id != id);
            kept.push(labelled(id, label));
        }
    }
    kept.sort_by_key(|level| rank(level.id).unwrap_or(0));
    let default_level = default_level
        .and_then(canonical_level)
        .filter(|default| kept.iter().any(|level| level.id == *default));
    if had_levels {
        for level in mapped {
            if not_turned_off(model, level) {
                append_level(&mut kept, level);
            }
        }
    }
    (kept, default_level)
}

/// The levels a model offers and its default level.
pub fn thinking_profile(model: &CompletionsModel) -> ThinkingProfile {
    let mapped: Vec<&'static str> = mapped_thinking_levels(model)
        .into_iter()
        .filter(|level| *level == "xhigh" || *level == "max")
        .collect();
    let (levels, default_level) = match provider_profile(model) {
        Some(profile) if model.reasoning || profile.preserve_when_catalog_reasoning_false => {
            normalize(model, profile.levels, profile.default_level, &mapped)
        }
        _ if !model.reasoning => (vec![option("off")], Some("off")),
        _ => {
            let mut levels: Vec<ThinkingLevelOption> =
                BASE_LEVELS.iter().copied().map(option).collect();
            for level in ["xhigh", "max"] {
                if matches!(model.thinking_level_map.get(level), Some(Some(_))) {
                    append_level(&mut levels, level);
                }
            }
            if let Some(Value::Array(efforts)) = model.compat.get("supportedReasoningEfforts") {
                for effort in efforts.iter().filter_map(Value::as_str) {
                    if let Some(level @ ("adaptive" | "xhigh" | "max")) = canonical_level(effort)
                        && (level == "adaptive" || not_turned_off(model, level))
                    {
                        append_level(&mut levels, level);
                    }
                }
            }
            normalize(model, levels, None, &mapped)
        }
    };
    let mut profile = ThinkingProfile {
        levels,
        default_level: "off",
    };
    profile.default_level = default_level.unwrap_or_else(|| {
        if model.reasoning {
            supported_profile_level(&profile, "medium")
        } else {
            "off"
        }
    });
    profile
}

/// The offered level closest to `level`, never stronger than asked unless nothing weaker is on
/// offer.
pub fn supported_profile_level(profile: &ThinkingProfile, level: &str) -> &'static str {
    if let Some(offered) = profile.levels.iter().find(|offered| offered.id == level) {
        return offered.id;
    }
    if level == "adaptive" && profile.default_level != "off" {
        return profile.default_level;
    }
    let requested = rank(level);
    let mut ranked: Vec<&ThinkingLevelOption> = profile.levels.iter().collect();
    ranked.sort_by_key(|offered| std::cmp::Reverse(rank(offered.id).unwrap_or(0)));
    ranked
        .iter()
        .find(|offered| {
            offered.id != "off"
                && requested.is_some_and(|requested| rank(offered.id).unwrap_or(0) <= requested)
        })
        .or_else(|| ranked.iter().rev().find(|offered| offered.id != "off"))
        .map_or("off", |offered| offered.id)
}

/// The level the transport is asked for at `level`: `adaptive` runs as `high`; `off` runs as the
/// level the model's map gives off, and a model whose map turns off off is left to the transport's
/// default.
pub fn transport_reasoning(model: &CompletionsModel, level: &'static str) -> Option<&'static str> {
    match level {
        "adaptive" => Some("high"),
        "off" => match model.thinking_level_map.get("off") {
            Some(None) => None,
            Some(Some(fallback)) => Some(
                ["minimal", "low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .find(|level| level == fallback)
                    .unwrap_or("off"),
            ),
            None => Some("off"),
        },
        level => Some(level),
    }
}

#[cfg(test)]
#[path = "thinking_profile_tests.rs"]
mod tests;
