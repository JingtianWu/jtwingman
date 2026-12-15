use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::model::tests::model;

#[test]
fn each_claude_route_offers_its_levels() {
    let profile = |id: &str| thinking_profile(id, None);
    let full = vec![
        "off", "minimal", "low", "medium", "high", "xhigh", "adaptive", "max",
    ];
    assert_eq!(
        profile("us.anthropic.claude-fable-5-v1:0"),
        ThinkingProfile {
            levels: full.clone(),
            default_level: Some("medium")
        }
    );
    assert_eq!(
        profile("anthropic.claude-sonnet-5").default_level,
        Some("high")
    );
    assert_eq!(
        profile("global.anthropic.claude-opus-5").default_level,
        Some("high")
    );
    assert_eq!(
        profile("us.anthropic.claude-opus-4-7"),
        ThinkingProfile {
            levels: full,
            default_level: Some("off")
        }
    );
    assert_eq!(
        profile("anthropic.claude-opus-4-6-v1"),
        ThinkingProfile {
            levels: vec!["off", "minimal", "low", "medium", "high", "adaptive", "max"],
            default_level: Some("adaptive"),
        }
    );
    assert_eq!(
        profile("eu.anthropic.claude-sonnet-4-6").default_level,
        Some("adaptive")
    );
    assert_eq!(
        profile("anthropic.claude-haiku-4-5-20251001-v1:0"),
        ThinkingProfile {
            levels: vec!["off", "minimal", "low", "medium", "high"],
            default_level: None,
        }
    );
}

#[test]
fn native_maps_name_the_routes_own_efforts() {
    let level = |map: &BTreeMap<String, Option<String>>, key: &str| map.get(key).cloned();
    let sonnet = native_thinking_level_map("anthropic.claude-sonnet-5", None).unwrap_or_default();
    assert_eq!(level(&sonnet, "off"), Some(Some("low".to_string())));
    let opus46 =
        native_thinking_level_map("anthropic.claude-opus-4-6-v1", None).unwrap_or_default();
    assert_eq!(
        (level(&opus46, "xhigh"), level(&opus46, "max")),
        (Some(None), Some(Some("max".to_string())))
    );
    assert_eq!(
        native_thinking_level_map("anthropic.claude-haiku-4-5", None),
        None
    );
}

#[test]
fn adaptive_claude_sends_an_effort_and_a_display() {
    let mut sonnet = model("us.anthropic.claude-sonnet-4-6", "");
    sonnet.thinking_level_map = native_thinking_level_map(&sonnet.id, None).unwrap_or_default();
    let options = resolve_options(&sonnet, Some("medium"), None, BTreeMap::new());
    assert_eq!(options.max_tokens, Some(64_000));
    assert_eq!(
        additional_model_request_fields(&sonnet, &options),
        Some(json!({
            "thinking": { "type": "adaptive", "display": "summarized" },
            "output_config": { "effort": "medium" },
        }))
    );
    // Off turns thinking off on an optional-adaptive route.
    let off = resolve_options(&sonnet, Some("off"), None, BTreeMap::new());
    assert_eq!(additional_model_request_fields(&sonnet, &off), None);
}

#[test]
fn mandatory_adaptive_routes_keep_off_as_the_lowest_effort() {
    let mythos = model("anthropic.claude-mythos-preview", "");
    let off = resolve_options(&mythos, Some("off"), None, BTreeMap::new());
    assert_eq!(
        additional_model_request_fields(&mythos, &off)
            .map(|fields| fields["output_config"].clone()),
        Some(json!({ "effort": "low" }))
    );
    let unset = resolve_options(&mythos, None, None, BTreeMap::new());
    // Its default is adaptive, a picker mode: the payload takes high.
    assert_eq!(
        additional_model_request_fields(&mythos, &unset)
            .map(|fields| fields["output_config"].clone()),
        Some(json!({ "effort": "high" }))
    );
}

#[test]
fn manual_claude_thinking_fits_a_budget_inside_the_cap() {
    let haiku = model("anthropic.claude-haiku-4-5-20251001-v1:0", "");
    let options = resolve_options(&haiku, Some("high"), Some(4_000), BTreeMap::new());
    assert_eq!(options.max_tokens, Some(20_384));
    assert_eq!(
        additional_model_request_fields(&haiku, &options),
        Some(json!({
            "thinking": { "type": "enabled", "budget_tokens": 16_384, "display": "summarized" },
            "anthropic_beta": ["interleaved-thinking-2025-05-14"],
        }))
    );
    // A cap too small for a budget turns thinking off.
    let mut small = haiku;
    small.max_tokens = 1_500;
    let options = resolve_options(&small, Some("low"), None, BTreeMap::new());
    assert_eq!(options.reasoning.as_deref(), Some("off"));
    assert_eq!(additional_model_request_fields(&small, &options), None);
}

#[test]
fn other_models_and_gov_cloud_are_shaped_as_the_reference_does() {
    let llama = model("meta.llama4-maverick-17b-instruct-v1:0", "Llama 4 Maverick");
    let options = resolve_options(&llama, Some("high"), None, BTreeMap::new());
    assert_eq!(additional_model_request_fields(&llama, &options), None);
    let mut gov = model("us-gov.anthropic.claude-sonnet-4-6", "");
    gov.region = "us-gov-west-1".to_string();
    let options = resolve_options(&gov, Some("high"), None, BTreeMap::new());
    assert_eq!(
        additional_model_request_fields(&gov, &options).map(|fields| fields["thinking"].clone()),
        Some(json!({ "type": "adaptive" }))
    );
    // Opus 5 thinks at high when no level is chosen.
    let opus = model("anthropic.claude-opus-5", "");
    let options = resolve_options(&opus, None, None, BTreeMap::new());
    assert_eq!(options.reasoning.as_deref(), Some("high"));
}
