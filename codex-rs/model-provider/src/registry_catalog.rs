//! Model catalogs for registry providers: each registry model on JT's base model info, which
//! carries JT's instructions and tools; the registry gives the model's name, inputs, reasoning
//! and limits.

use codex_api::Reasoning;
use codex_model_provider_info::WireApi;
use codex_model_provider_info::registry::RegistryProvider;
use codex_model_provider_info::registry::registry_provider;
use codex_model_provider_info::registry_wire_api;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ReasoningEffortPreset;
use codex_protocol::openai_models::ToolMode;

use crate::chat_completions::completions_model;
use crate::chat_completions::reasoning_presets;
use crate::self_hosted::DiscoveredModel;

/// JT's base model info, which carries its instructions and tools: the one its bundled Claude
/// catalog starts with.
fn base_model_info() -> Option<ModelInfo> {
    codex_models_manager::bundled_anthropic_models_response()
        .ok()
        .and_then(|catalog| catalog.models.into_iter().next())
}

/// A model a self-hosted server listed, on JT's base. vLLM's Nemotron reasoning models only switch
/// thinking on or off.
pub(crate) fn self_hosted_model_info(
    provider_id: &str,
    base_url: &str,
    model: &DiscoveredModel,
    priority: usize,
) -> Option<ModelInfo> {
    let base = base_model_info()?;
    let mut info = ModelInfo {
        slug: model.id.clone(),
        display_name: model.name.clone().unwrap_or_else(|| model.id.clone()),
        description: None,
        priority: i32::try_from(priority).unwrap_or(i32::MAX),
        visibility: ModelVisibility::List,
        input_modalities: model.input.clone(),
        context_window: Some(model.context_tokens.unwrap_or(model.context_window)),
        max_context_window: Some(model.context_window),
        max_output_tokens: Some(model.max_tokens),
        chat_completions_compat: model.compat.clone(),
        wire_api: None,
        base_url: None,
        ..base
    };
    let mut completions = completions_model(provider_id, base_url, &info);
    completions.reasoning = model.reasoning;
    let (levels, default) = reasoning_presets(&completions);
    info.supported_reasoning_levels = levels;
    info.default_reasoning_level = default;
    Some(info)
}

/// Whether the provider's models carry their own request flags and thinking levels: a live
/// list's, or Microsoft Foundry's deployments.
fn models_carry_flags(provider: &RegistryProvider) -> bool {
    provider.live_catalog.is_some()
        || provider.id == crate::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
        || provider.id == crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID
}

fn presets(levels: Vec<ReasoningEffort>) -> Vec<ReasoningEffortPreset> {
    levels
        .into_iter()
        .map(|effort| ReasoningEffortPreset {
            description: effort.to_string(),
            effort,
        })
        .collect()
}

/// The catalog of a registry provider whose models speak `wire_api` unless they name another.
pub(crate) fn registry_models_response(
    provider: &RegistryProvider,
    wire_api: WireApi,
) -> ModelsResponse {
    let Some(base) = base_model_info() else {
        return ModelsResponse::default();
    };
    let models = provider
        .models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            // A model may speak another API than its provider (OpenCode's Claude models).
            let model_wire = model
                .api
                .as_deref()
                .and_then(registry_wire_api)
                .unwrap_or(wire_api);
            let mut info = ModelInfo {
                slug: model.id.clone(),
                canonical_model_id: model.canonical_model_id.clone(),
                display_name: model.name.clone(),
                description: None,
                priority: if provider.default_model.as_deref() == Some(&model.id) {
                    -1
                } else {
                    i32::try_from(index).unwrap_or(i32::MAX)
                },
                visibility: if model.status.as_deref() == Some("deprecated") {
                    ModelVisibility::Hide
                } else {
                    ModelVisibility::List
                },
                input_modalities: model
                    .input
                    .iter()
                    .filter_map(|input| match input.as_str() {
                        "text" => Some(InputModality::Text),
                        "image" => Some(InputModality::Image),
                        "audio" => Some(InputModality::Audio),
                        _ => None,
                    })
                    .collect(),
                context_window: model.context_window.or(base.context_window),
                max_context_window: model.context_window.or(base.max_context_window),
                max_output_tokens: model.max_tokens.or(base.max_output_tokens),
                chat_completions_compat: models_carry_flags(provider).then(|| model.compat.clone()),
                wire_api: (model_wire != wire_api)
                    .then(|| model.api.clone())
                    .flatten(),
                base_url: model.base_url.clone(),
                ..base.clone()
            };
            let (levels, default) = if matches!(
                model_wire,
                WireApi::ChatCompletions | WireApi::Ollama | WireApi::PiMessages
            ) {
                let mut completions = completions_model(
                    &provider.id,
                    provider.base_url.as_deref().unwrap_or_default(),
                    &info,
                );
                if models_carry_flags(provider) {
                    completions.reasoning = model.reasoning;
                    completions.thinking_level_map = model.thinking_level_map.clone();
                }
                reasoning_presets(&completions)
            } else if model_wire == WireApi::BedrockConverse {
                converse_reasoning_levels(model)
            } else if model_wire == WireApi::GoogleGenerativeAi {
                google_reasoning_levels(&model.id, model.reasoning)
            } else if provider.id == crate::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID {
                listed_reasoning_levels(model, model_wire, &model.name)
            } else if provider.id == crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID {
                // Mantle names Claude `anthropic.<model>`.
                let canonical = model.id.strip_prefix("anthropic.").unwrap_or(&model.id);
                listed_reasoning_levels(model, model_wire, canonical)
            } else if provider.id == crate::anthropic_vertex::ANTHROPIC_VERTEX_PROVIDER_ID {
                claude_reasoning_levels(&model.id)
            } else {
                let (levels, default) = reasoning_levels(&provider.id, &model.id, model.reasoning);
                (presets(levels), default)
            };
            info.supported_reasoning_levels = levels;
            info.default_reasoning_level = default;
            // Freeform tools (apply_patch, code mode's exec) are OpenAI's Responses API's own;
            // another provider's Responses API takes function tools.
            if model_wire == WireApi::Responses {
                info.apply_patch_tool_type = None;
                info.tool_mode = Some(ToolMode::Direct);
            }
            info
        })
        .collect();
    ModelsResponse { models }
}

/// The levels of a model that names its own (a Foundry deployment, a Mantle model): its efforts on
/// Responses; for a thinking Claude model, the Claude profile of `claude_id` without the levels its
/// map sends as another (`thinkingLevelMap`'s `off: low`).
fn listed_reasoning_levels(
    model: &codex_model_provider_info::registry::RegistryModel,
    wire_api: WireApi,
    claude_id: &str,
) -> (Vec<ReasoningEffortPreset>, Option<ReasoningEffort>) {
    if !model.reasoning {
        return (Vec::new(), None);
    }
    if wire_api == WireApi::AnthropicMessages {
        let remapped = |level: &str| {
            model
                .thinking_level_map
                .get(level)
                .and_then(Option::as_deref)
                .is_some_and(|value| value != level && !(level == "off" && value == "none"))
        };
        let (mut levels, mut default) = claude_reasoning_levels(claude_id);
        levels.retain(|preset| match preset.effort {
            ReasoningEffort::None => !remapped("off"),
            ReasoningEffort::Minimal => !remapped("minimal"),
            _ => true,
        });
        if default
            .as_ref()
            .is_some_and(|effort| !levels.iter().any(|preset| &preset.effort == effort))
        {
            default = levels.first().map(|preset| preset.effort.clone());
        }
        return (levels, default);
    }
    let levels: Vec<ReasoningEffort> = [
        ("off", ReasoningEffort::None),
        ("minimal", ReasoningEffort::Minimal),
        ("low", ReasoningEffort::Low),
        ("medium", ReasoningEffort::Medium),
        ("high", ReasoningEffort::High),
        ("xhigh", ReasoningEffort::XHigh),
    ]
    .into_iter()
    .filter(|(level, _)| matches!(model.thinking_level_map.get(*level), Some(Some(_))))
    .map(|(_, effort)| effort)
    .collect();
    let default = levels
        .iter()
        .find(|effort| **effort == ReasoningEffort::Medium)
        .or_else(|| {
            levels
                .iter()
                .find(|effort| **effort != ReasoningEffort::None)
        })
        .cloned();
    (presets(levels), default)
}

/// A Claude model's thinking levels by its Claude model id: the bundled Claude catalog's for the
/// models it describes, else the Claude profile's.
fn claude_reasoning_levels(model: &str) -> (Vec<ReasoningEffortPreset>, Option<ReasoningEffort>) {
    if let Some(bundled) = codex_models_manager::bundled_anthropic_models_response()
        .ok()
        .and_then(|response| response.models.into_iter().find(|info| info.slug == model))
    {
        return (
            bundled.supported_reasoning_levels,
            bundled.default_reasoning_level,
        );
    }
    let (levels, default) = crate::anthropic_vertex::claude_thinking_levels(model);
    (presets(levels), Some(default))
}

/// A Converse model's levels: Bedrock's Claude profile, kept without catalog reasoning for the
/// models whose profile says so.
fn converse_reasoning_levels(
    model: &codex_model_provider_info::registry::RegistryModel,
) -> (Vec<ReasoningEffortPreset>, Option<ReasoningEffort>) {
    use codex_anthropic::model_contract::ClaudeModelRef;
    let claude = ClaudeModelRef {
        canonical_model_id: model.canonical_model_id.as_deref(),
        ..ClaudeModelRef::new(&model.id)
    };
    let preserved = codex_anthropic::model_contract::resolve_claude_fable5_model_identity(claude)
        .is_some()
        || codex_anthropic::model_contract::resolve_claude_mythos5_model_identity(claude).is_some()
        || codex_anthropic::model_contract::resolve_claude_sonnet5_model_identity(claude).is_some();
    if !model.reasoning && !preserved {
        return (Vec::new(), None);
    }
    let effort = |level: &str| match level {
        "off" => ReasoningEffort::None,
        "minimal" => ReasoningEffort::Minimal,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        "xhigh" => ReasoningEffort::XHigh,
        "max" => ReasoningEffort::Max,
        other => ReasoningEffort::Custom(other.to_string()),
    };
    let profile =
        codex_bedrock::thinking::thinking_profile(&model.id, model.canonical_model_id.as_deref());
    (
        presets(profile.levels.iter().map(|level| effort(level)).collect()),
        profile.default_level.map(effort),
    )
}

/// A Gemini model's thinking levels.
fn google_reasoning_levels(
    model: &str,
    reasoning: bool,
) -> (Vec<ReasoningEffortPreset>, Option<ReasoningEffort>) {
    let effort = |level: &str| match level {
        "off" => ReasoningEffort::None,
        "minimal" => ReasoningEffort::Minimal,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        "xhigh" => ReasoningEffort::XHigh,
        other => ReasoningEffort::Custom(other.to_string()),
    };
    match codex_google::thinking::thinking_profile(model, reasoning) {
        Some((levels, default)) => (
            presets(levels.into_iter().map(effort).collect()),
            Some(effort(default)),
        ),
        None => (Vec::new(), None),
    }
}

fn reasoning_levels(
    provider: &str,
    model: &str,
    reasoning: bool,
) -> (Vec<ReasoningEffort>, Option<ReasoningEffort>) {
    use ReasoningEffort::*;
    if !reasoning {
        return (Vec::new(), Option::None);
    }
    match provider {
        "meta" => (vec![None, Minimal, Low, Medium, High, XHigh], Some(High)),
        "kimi" if matches!(model, "k3" | "k3-256k" | "k3[1m]") => (
            vec![
                None,
                Minimal,
                Low,
                Medium,
                High,
                Custom("adaptive".to_string()),
                XHigh,
                Max,
            ],
            Some(High),
        ),
        "kimi" => (vec![None, Low], Some(None)),
        "xai" => {
            let release = model.strip_prefix("grok-").and_then(|release| {
                let mut parts = release.split('-');
                let version = parts.next()?;
                if let Some(suffix) = parts.next()
                    && suffix != "latest"
                    && !(suffix.len() == 4 && suffix.bytes().all(|ch| ch.is_ascii_digit()))
                {
                    return Option::None;
                }
                if parts.next().is_some() {
                    return Option::None;
                }
                let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
                Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
            });
            match release {
                Some((4, 20)) => (Vec::new(), Option::None),
                Some(release) if release >= (4, 6) => (vec![Low, Medium, High, XHigh], Some(High)),
                Some(release) if release >= (4, 5) => (vec![Low, Medium, High], Some(High)),
                Some((4, 3)) => (vec![None, Minimal, Low, Medium, High], Some(Low)),
                _ => (Vec::new(), Option::None),
            }
        }
        _ => (vec![Low, Medium, High], Some(Medium)),
    }
}

pub(crate) fn prepare_reasoning(
    provider: &str,
    model: &ModelInfo,
    mut reasoning: Reasoning,
) -> Option<Reasoning> {
    // A Foundry deployment without reasoning efforts takes no reasoning controls.
    if provider == crate::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
        && model.supported_reasoning_levels.is_empty()
    {
        return Option::None;
    }
    let Some(entry) = registry_provider(provider)
        .and_then(|provider| provider.models.iter().find(|entry| entry.id == model.slug))
    else {
        return Some(reasoning);
    };
    use ReasoningEffort::*;
    match provider {
        "xai" => {
            let (levels, _) = reasoning_levels(provider, &model.slug, entry.reasoning);
            if levels.is_empty() {
                return Option::None;
            }
            reasoning.effort = match reasoning.effort {
                Some(None) if !levels.contains(&None) => return Option::None,
                Some(Minimal) => Some(Low),
                Some(XHigh) if !levels.contains(&XHigh) => Some(High),
                effort => effort,
            };
        }
        "meta" if reasoning.effort == Some(None) => reasoning.effort = Some(Minimal),
        _ => {}
    }
    Some(reasoning)
}

#[cfg(test)]
#[path = "registry_catalog_tests.rs"]
mod tests;
