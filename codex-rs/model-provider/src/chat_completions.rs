//! A model as the Chat Completions adapter reads it: its registry request flags and thinking
//! levels, and its endpoint's class and request family.

use codex_chat_completions::model::CompletionsModel;
use codex_chat_completions::model::Endpoint;
use codex_chat_completions::thinking_profile::thinking_profile;
use codex_model_provider_info::registry::endpoint_class;
use codex_model_provider_info::registry::registry_provider;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ReasoningEffortPreset;

use crate::provider_model_compat::apply_provider_model_compat;

/// OpenAI's own providers, whose request family is `openai-family` without a manifest one.
const OPENAI_FAMILY_PROVIDERS: [&str; 3] = ["openai", "azure-openai", "azure-openai-responses"];

/// `model` of `provider_id`, reached at `base_url`.
pub fn completions_model(provider_id: &str, base_url: &str, model: &ModelInfo) -> CompletionsModel {
    let provider = registry_provider(provider_id);
    let registry_model =
        provider.and_then(|provider| provider.models.iter().find(|entry| entry.id == model.slug));
    let live_model = provider.is_some_and(|provider| provider.live_catalog.is_some())
        && model.chat_completions_compat.is_some();
    let family = provider
        .and_then(|provider| provider.family.clone())
        .unwrap_or_else(|| {
            if OPENAI_FAMILY_PROVIDERS.contains(&provider_id) {
                "openai-family".to_string()
            } else if provider_id.is_empty() {
                "unknown".to_string()
            } else {
                provider_id.to_string()
            }
        });
    let mut completions = CompletionsModel {
        provider: provider_id.to_string(),
        id: model.slug.clone(),
        name: model.display_name.clone(),
        base_url: base_url.to_string(),
        reasoning: registry_model.filter(|_| !live_model).map_or_else(
            || !model.supported_reasoning_levels.is_empty(),
            |entry| entry.reasoning,
        ),
        input: model.input_modalities.clone(),
        max_tokens: model
            .max_output_tokens
            .and_then(|tokens| u64::try_from(tokens).ok()),
        context_window: model
            .resolved_context_window()
            .and_then(|tokens| u64::try_from(tokens).ok()),
        // A model its server listed carries its own flags.
        compat: model
            .chat_completions_compat
            .clone()
            .or_else(|| registry_model.map(|entry| entry.compat.clone()))
            .unwrap_or_default(),
        thinking_level_map: registry_model
            .map(|entry| entry.thinking_level_map.clone())
            .unwrap_or_default(),
        endpoint: Endpoint {
            class: endpoint_class(Some(base_url)),
            family,
            supports_streaming_usage: provider
                .is_some_and(|provider| provider.supports_streaming_usage),
        },
    };
    // Live catalogs carry their controls in ModelInfo, including whether thinking can be off.
    if live_model {
        completions.thinking_level_map.clear();
        if completions.reasoning
            && !model
                .supported_reasoning_levels
                .iter()
                .any(|preset| preset.effort == ReasoningEffort::None)
        {
            completions
                .thinking_level_map
                .insert("off".to_string(), None);
        }
    }
    apply_provider_model_compat(&mut completions);
    completions
}

/// A thinking level as JT's effort.
pub(crate) fn level_effort(level: &str) -> Option<ReasoningEffort> {
    Some(match level {
        "off" => ReasoningEffort::None,
        "minimal" => ReasoningEffort::Minimal,
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        "adaptive" => ReasoningEffort::Custom("adaptive".to_string()),
        "xhigh" => ReasoningEffort::XHigh,
        "max" => ReasoningEffort::Max,
        _ => return None,
    })
}

/// The reasoning levels a model offers, named as its provider names them, and the level it
/// starts at; none for a model that offers only off.
pub(crate) fn reasoning_presets(
    model: &CompletionsModel,
) -> (Vec<ReasoningEffortPreset>, Option<ReasoningEffort>) {
    let profile = thinking_profile(model);
    if profile.levels.iter().all(|level| level.id == "off") {
        return (Vec::new(), None);
    }
    let presets = profile
        .levels
        .iter()
        .filter_map(|level| {
            let effort = level_effort(level.id)?;
            Some(ReasoningEffortPreset {
                description: if level.label == level.id {
                    effort.to_string()
                } else {
                    level.label.to_string()
                },
                effort,
            })
        })
        .collect();
    (presets, level_effort(profile.default_level))
}
