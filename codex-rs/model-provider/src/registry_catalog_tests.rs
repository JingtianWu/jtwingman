use super::*;
use codex_model_provider_info::registry::registry_provider;
use pretty_assertions::assert_eq;

#[test]
fn a_registry_providers_models_carry_its_catalog_data_on_jts_base() {
    let xai = registry_provider("xai").expect("xai");
    let catalog = registry_models_response(xai, WireApi::Responses);
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|model| model.slug.clone())
            .collect::<Vec<_>>(),
        xai.models
            .iter()
            .map(|model| model.id.clone())
            .collect::<Vec<_>>()
    );
    let first = &catalog.models[0];
    let source = &xai.models[0];
    assert_eq!(first.display_name, source.name);
    assert_eq!(first.context_window, source.context_window);
    assert_eq!(first.max_output_tokens, source.max_tokens);
    assert_eq!(first.priority, 0);
    // Another provider's Responses API takes function tools only.
    assert_eq!(first.tool_mode, Some(ToolMode::Direct));
    assert_eq!(first.apply_patch_tool_type, None);
    // JT's instructions come with the base.
    assert!(first.model_messages.is_some());
}

#[test]
fn messages_providers_keep_the_base_tools_and_models_without_reasoning_have_no_levels() {
    let kimi = registry_provider("kimi").expect("kimi");
    let catalog = registry_models_response(kimi, WireApi::AnthropicMessages);
    let base = codex_models_manager::bundled_anthropic_models_response()
        .expect("base")
        .models
        .remove(0);
    assert!(
        catalog
            .models
            .iter()
            .all(|model| model.tool_mode == base.tool_mode
                && model.apply_patch_tool_type == base.apply_patch_tool_type)
    );
    let mut provider = kimi.clone();
    provider.models[0].reasoning = false;
    let catalog = registry_models_response(&provider, WireApi::AnthropicMessages);
    assert!(catalog.models[0].supported_reasoning_levels.is_empty());
    assert_eq!(catalog.models[0].default_reasoning_level, None);
}

#[test]
fn registry_models_offer_the_providers_reasoning_controls() {
    use ReasoningEffort::*;
    for (provider, model, levels, default) in [
        (
            "xai",
            "grok-4.7",
            vec![Low, Medium, High, XHigh],
            Some(High),
        ),
        ("xai", "grok-4.5", vec![Low, Medium, High], Some(High)),
        (
            "xai",
            "grok-4.3",
            vec![None, Minimal, Low, Medium, High],
            Some(Low),
        ),
        ("xai", "grok-build-0.1", vec![], Option::None),
        ("xai", "grok-4.20-0309-reasoning", vec![], Option::None),
        (
            "meta",
            "muse-spark-1.3",
            vec![None, Minimal, Low, Medium, High, XHigh],
            Some(High),
        ),
        ("kimi", "kimi-for-coding", vec![None, Low], Some(None)),
    ] {
        let catalog =
            registry_models_response(registry_provider(provider).unwrap(), WireApi::Responses);
        let info = catalog
            .models
            .iter()
            .find(|info| info.slug == model)
            .unwrap();
        assert_eq!(
            (
                info.supported_reasoning_levels
                    .iter()
                    .map(|level| level.effort.clone())
                    .collect::<Vec<_>>(),
                info.default_reasoning_level.clone()
            ),
            (levels, default),
            "{provider}/{model}"
        );
    }
}

#[test]
fn chat_completions_models_offer_the_levels_their_flags_allow() {
    use ReasoningEffort::*;
    let levels = |provider: &str, model: &str| {
        let provider = registry_provider(provider).expect("provider");
        let catalog = registry_models_response(provider, WireApi::ChatCompletions);
        let model = catalog
            .models
            .into_iter()
            .find(|entry| entry.slug == model)
            .expect("model");
        (
            model
                .supported_reasoning_levels
                .into_iter()
                .map(|preset| preset.effort)
                .collect::<Vec<_>>(),
            model.default_reasoning_level,
        )
    };
    assert_eq!(
        levels("deepseek", "deepseek-v4-flash"),
        (
            vec![None, Minimal, Low, Medium, High, XHigh, Max],
            Some(High)
        )
    );
    assert_eq!(levels("zai", "glm-5.3"), (vec![Low, High, Max], Some(Max)));
    assert_eq!(
        levels("groq", "llama-3.3-70b-versatile"),
        (Vec::new(), Option::None)
    );
}

#[test]
fn a_providers_level_names_reach_the_picker() {
    let provider = registry_provider("zai").expect("provider");
    let catalog = registry_models_response(provider, WireApi::ChatCompletions);
    let model = catalog
        .models
        .into_iter()
        .find(|entry| entry.slug == "glm-5.1")
        .expect("model");
    assert_eq!(
        model
            .supported_reasoning_levels
            .iter()
            .map(|preset| (preset.effort.clone(), preset.description.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (ReasoningEffort::None, "none"),
            (ReasoningEffort::Low, "on")
        ]
    );
    assert_eq!(model.default_reasoning_level, Some(ReasoningEffort::None));
}
