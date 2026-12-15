use super::*;
use crate::test_support::model;
use crate::test_support::with_compat;
use pretty_assertions::assert_eq;
use serde_json::json;

fn reasoning_model(provider: &str, id: &str) -> CompletionsModel {
    CompletionsModel {
        reasoning: true,
        ..model(provider, id, "https://example.com/v1", "default")
    }
}

fn ids(profile: &ThinkingProfile) -> Vec<&'static str> {
    profile.levels.iter().map(|level| level.id).collect()
}

#[test]
fn a_reasoning_model_without_a_provider_profile_offers_the_base_levels_at_medium() {
    let profile = thinking_profile(&reasoning_model("groq", "llama"));
    assert_eq!(
        (ids(&profile), profile.default_level),
        (vec!["off", "minimal", "low", "medium", "high"], "medium")
    );
    let mut mapped = reasoning_model("groq", "llama");
    mapped
        .thinking_level_map
        .insert("max".to_string(), Some("max".to_string()));
    assert_eq!(
        ids(&thinking_profile(&mapped)),
        vec!["off", "minimal", "low", "medium", "high", "max"]
    );
    let declared = with_compat(
        reasoning_model("groq", "llama"),
        json!({ "supportedReasoningEfforts": ["low", "xhigh"] }),
    );
    assert_eq!(
        ids(&thinking_profile(&declared)),
        vec!["off", "minimal", "low", "medium", "high", "xhigh"]
    );
}

#[test]
fn a_model_that_does_not_reason_offers_only_off() {
    let profile = thinking_profile(&model(
        "zai",
        "glm-5.3",
        "https://api.z.ai/v4",
        "zai-native",
    ));
    assert_eq!((ids(&profile), profile.default_level), (vec!["off"], "off"));
}

#[test]
fn zai_offers_each_glm_versions_ladder() {
    let glm_53 = thinking_profile(&reasoning_model("zai", "glm-5.3-flash"));
    assert_eq!(
        (ids(&glm_53), glm_53.default_level),
        (vec!["low", "high", "max"], "max")
    );
    let glm_52 = thinking_profile(&reasoning_model("zai", "glm-5.2"));
    assert_eq!(
        (ids(&glm_52), glm_52.default_level),
        (vec!["off", "low", "high", "max"], "off")
    );
    let glm_51 = thinking_profile(&reasoning_model("zai", "glm-5.1"));
    assert_eq!(
        glm_51.levels,
        vec![labelled("off", "off"), labelled("low", "on")]
    );
}

#[test]
fn moonshots_always_thinking_models_keep_their_level_when_the_catalog_says_otherwise() {
    let k3 = thinking_profile(&model(
        "moonshot",
        "kimi-k3",
        "https://api.moonshot.ai/v1",
        "moonshot-native",
    ));
    assert_eq!((ids(&k3), k3.default_level), (vec!["max"], "max"));
    let code = thinking_profile(&reasoning_model("moonshot", "kimi-k2.7-code"));
    assert_eq!(code.levels, vec![labelled("low", "on")]);
}

#[test]
fn mistral_reasoning_models_offer_adaptive_and_start_off() {
    let mut small = reasoning_model("mistral", "mistral-small-latest");
    let profile = thinking_profile(&small);
    assert_eq!(
        (ids(&profile), profile.default_level),
        (
            vec![
                "off", "minimal", "low", "medium", "adaptive", "high", "xhigh", "max"
            ],
            "off"
        )
    );
    // A level the model's map turns off is not offered.
    small.thinking_level_map.insert("xhigh".to_string(), None);
    assert!(!ids(&thinking_profile(&small)).contains(&"xhigh"));
}

#[test]
fn opencode_profiles_follow_declared_efforts_or_fixed_reasoning() {
    let fixed = thinking_profile(&reasoning_model("opencode", "big-pickle"));
    assert_eq!(fixed.levels, vec![labelled("off", "always on")]);
    let declared = thinking_profile(&with_compat(
        reasoning_model("opencode-go", "hy3-preview"),
        json!({ "supportedReasoningEfforts": ["none", "low", "high"] }),
    ));
    assert_eq!(
        (ids(&declared), declared.default_level),
        (vec!["off", "low", "high"], "high")
    );
    let kimi = thinking_profile(&reasoning_model("opencode-go", "kimi-k2.6"));
    assert_eq!(ids(&kimi), vec!["off"]);
}

#[test]
fn qwen_token_plan_profiles_cover_its_model_families() {
    let glm = thinking_profile(&reasoning_model("qwen-token-plan", "glm-5"));
    assert_eq!(
        (ids(&glm), glm.default_level),
        (
            vec!["off", "minimal", "low", "medium", "high", "xhigh"],
            "high"
        )
    );
    let minimax = thinking_profile(&model(
        "qwen-token-plan",
        "MiniMax-M2.5",
        "https://example.com/v1",
        "default",
    ));
    assert_eq!(minimax.levels, vec![labelled("low", "on")]);
    let qwen = thinking_profile(&reasoning_model("qwen", "qwen3.8-max"));
    assert_eq!(
        (ids(&qwen), qwen.default_level),
        (vec!["off", "low", "medium", "xhigh"], "xhigh")
    );
    let qwen_4 = thinking_profile(&reasoning_model("qwen", "qwen4-max"));
    assert_eq!(
        (ids(&qwen_4), qwen_4.default_level),
        (vec!["off", "low", "high", "xhigh"], "high")
    );
}

#[test]
fn deepseek_limits_its_v4_profile_to_catalog_models() {
    for id in [
        "deepseek-v4-flash",
        "deepseek-v4-pro",
        "deepseek-v4-flash-vision-exp",
        "deepseek-flash",
    ] {
        let profile = thinking_profile(&reasoning_model("deepseek", id));
        assert_eq!(
            (ids(&profile), profile.default_level),
            (
                vec!["off", "minimal", "low", "medium", "high", "xhigh", "max"],
                "high"
            ),
            "{id}"
        );
    }
    let profile = thinking_profile(&reasoning_model("deepseek", "deepseek-v4-pro-260425"));
    assert_eq!(
        (ids(&profile), profile.default_level),
        (vec!["off", "minimal", "low", "medium", "high"], "medium")
    );
}

#[test]
fn provider_model_predicates_match_model_ids() {
    assert!(is_fireworks_kimi_model_id(
        "accounts/fireworks/models/kimi-k2p6"
    ));
    assert!(is_fireworks_kimi_model_id(
        "accounts/fireworks/routers/kimi-k2p6-turbo"
    ));
    assert!(is_fireworks_kimi_model_id("kimi-k2.5"));
    assert!(!is_fireworks_kimi_model_id("kimi-k2p7"));
    assert!(!is_fireworks_kimi_model_id("kimi-k2p6-"));
    assert!(is_deepseek_v4_model_id("deepseek-v4-flash-vision-exp"));
    assert!(!is_deepseek_v4_model_id("deepseek-chat"));
    let baseten = thinking_profile(&reasoning_model("baseten", "zai-org/GLM-5.2-Fast"));
    assert_eq!(ids(&baseten), vec!["off", "high", "max"]);
}

#[test]
fn an_unoffered_level_falls_to_the_nearest_weaker_one() {
    let glm_53 = thinking_profile(&reasoning_model("zai", "glm-5.3"));
    assert_eq!(supported_profile_level(&glm_53, "off"), "low");
    assert_eq!(supported_profile_level(&glm_53, "medium"), "low");
    assert_eq!(supported_profile_level(&glm_53, "xhigh"), "high");
    assert_eq!(supported_profile_level(&glm_53, "adaptive"), "max");
    let qwen = thinking_profile(&reasoning_model("qwen", "qwen3.8-flash"));
    assert_eq!(supported_profile_level(&qwen, "high"), "medium");
    assert_eq!(supported_profile_level(&qwen, "minimal"), "low");
    let glm_51 = thinking_profile(&reasoning_model("zai", "glm-5.1"));
    assert_eq!(supported_profile_level(&glm_51, "max"), "low");
}

#[test]
fn the_transport_runs_adaptive_as_high_and_off_as_the_models_fallback() {
    let mut model = reasoning_model("mistral", "mistral-small-latest");
    assert_eq!(transport_reasoning(&model, "adaptive"), Some("high"));
    assert_eq!(transport_reasoning(&model, "off"), Some("off"));
    model
        .thinking_level_map
        .insert("off".to_string(), Some("low".to_string()));
    assert_eq!(transport_reasoning(&model, "off"), Some("low"));
    // A map that turns off off leaves the level to the transport.
    model.thinking_level_map.insert("off".to_string(), None);
    assert_eq!(transport_reasoning(&model, "off"), None);
    assert_eq!(transport_reasoning(&model, "medium"), Some("medium"));
}
