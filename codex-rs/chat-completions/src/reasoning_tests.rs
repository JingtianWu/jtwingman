use super::*;
use crate::test_support::model;
use crate::test_support::with_compat;
use pretty_assertions::assert_eq;
use serde_json::json;

fn reasoning_model(id: &str) -> CompletionsModel {
    let mut model = model("custom", id, "https://example.com/v1", "custom");
    model.reasoning = true;
    model
}

fn asked(model: &CompletionsModel, level: Option<&str>) -> (Option<String>, Option<bool>) {
    let reasoning = request_reasoning(model, level);
    (reasoning.effort, reasoning.thinking_enabled)
}

#[test]
fn a_model_without_reasoning_offers_only_off() {
    let model = model("custom", "m", "https://example.com/v1", "custom");
    assert_eq!(supported_thinking_levels(&model), vec!["off"]);
    assert_eq!(clamp_thinking_level(&model, "high"), "off");
}

#[test]
fn extended_levels_need_the_model_to_declare_them() {
    let model = reasoning_model("m");
    assert_eq!(
        supported_thinking_levels(&model),
        vec!["off", "minimal", "low", "medium", "high"]
    );
    assert_eq!(clamp_thinking_level(&model, "max"), "high");
    let declared = with_compat(
        reasoning_model("m"),
        json!({ "supportedReasoningEfforts": ["low", "high", "xhigh"] }),
    );
    assert_eq!(clamp_thinking_level(&declared, "xhigh"), "xhigh");
}

#[test]
fn a_level_turned_off_by_the_map_clamps_to_its_neighbour() {
    let mut model = reasoning_model("m");
    model.thinking_level_map = BTreeMap::from([
        ("minimal".to_string(), None),
        ("xhigh".to_string(), Some("xhigh".to_string())),
        ("max".to_string(), None),
    ]);
    // A missing ordinary level prefers the next stronger one.
    assert_eq!(clamp_thinking_level(&model, "minimal"), "low");
    // Turning off max prefers a lower level, to avoid raising cost.
    assert_eq!(clamp_thinking_level(&model, "max"), "xhigh");
}

#[test]
fn an_unknown_model_sends_the_level_asked_for() {
    let model = reasoning_model("m");
    assert_eq!(
        asked(&model, Some("high")),
        (Some("high".to_string()), Some(true))
    );
    assert_eq!(
        asked(&model, Some("off")),
        (Some("none".to_string()), Some(false))
    );
    assert_eq!(asked(&model, None), (None, None));
}

#[test]
fn a_declared_effort_list_picks_the_closest_lower_effort() {
    let model = with_compat(
        reasoning_model("m"),
        json!({ "supportedReasoningEfforts": ["low", "high"] }),
    );
    assert_eq!(asked(&model, Some("medium")).0, Some("low".to_string()));
    let gpt_51 = reasoning_model("gpt-5.1-2025-11-13");
    assert_eq!(asked(&gpt_51, Some("minimal")).0, Some("low".to_string()));
    assert_eq!(asked(&gpt_51, Some("off")).0, Some("none".to_string()));
}

#[test]
fn a_model_without_effort_still_switches_thinking() {
    let model = with_compat(
        reasoning_model("m"),
        json!({ "supportsReasoningEffort": false }),
    );
    assert_eq!(asked(&model, Some("high")), (None, Some(true)));
    assert_eq!(asked(&model, Some("off")), (None, Some(false)));
}

#[test]
fn the_models_maps_rename_levels() {
    let mut mapped_off = reasoning_model("m");
    mapped_off.thinking_level_map =
        BTreeMap::from([("off".to_string(), Some("minimal".to_string()))]);
    assert_eq!(
        asked(&mapped_off, Some("off")),
        (Some("minimal".to_string()), Some(true))
    );
    let renamed = with_compat(
        reasoning_model("m"),
        json!({ "reasoningEffortMap": { "high": "xhigh" } }),
    );
    assert_eq!(asked(&renamed, Some("HIGH")).0, Some("xhigh".to_string()));
    let mut disabled = reasoning_model("m");
    disabled.thinking_level_map = BTreeMap::from([("low".to_string(), None)]);
    assert_eq!(asked(&disabled, Some("low")), (None, None));
}
