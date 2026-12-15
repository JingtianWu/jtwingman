use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn row(id: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "reasoning": true,
        "input": ["text", "image"],
        "contextWindow": 200000,
        "maxTokens": 32000,
        "cost": { "input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0 },
    })
}

fn config(models: Vec<Value>) -> Map<String, Value> {
    json!({ "baseUrl": "https://gw.radius.test/v1/", "models": models })
        .as_object()
        .cloned()
        .expect("object")
}

#[test]
fn models_are_served_at_the_configs_endpoint_with_their_thinking_levels() {
    let mut balanced = row("balanced");
    balanced["thinkingLevelMap"] = json!({ "off": null, "high": "deep", "other": "x" });
    let models = project(&config(vec![balanced])).expect("catalog");
    assert_eq!(models.len(), 1);
    let model = &models[0];
    assert_eq!(
        (
            model.base_url.as_deref(),
            model.context_window,
            model.max_tokens,
            model.input.clone(),
            model.thinking_level_map.clone(),
        ),
        (
            Some("https://gw.radius.test/v1"),
            Some(200000),
            Some(32000),
            vec!["text".to_string(), "image".to_string()],
            BTreeMap::from([
                ("high".to_string(), Some("deep".to_string())),
                ("off".to_string(), None),
            ]),
        )
    );
}

#[test]
fn disabled_or_malformed_models_are_dropped() {
    let mut disabled = row("disabled");
    disabled["enabled"] = json!(false);
    let mut audio = row("audio");
    audio["input"] = json!(["text", "audio"]);
    let mut no_cost = row("no-cost");
    no_cost["cost"] = json!({ "input": 1 });
    let mut repeated_tier = row("repeated-tier");
    repeated_tier["cost"]["tiers"] = json!([
        { "inputTokensAbove": 100, "input": 1, "output": 1, "cacheRead": 1, "cacheWrite": 1 },
        { "inputTokensAbove": 100, "input": 2, "output": 2, "cacheRead": 2, "cacheWrite": 2 },
    ]);
    let mut tiered = row("tiered");
    tiered["cost"]["tiers"] = json!([
        { "inputTokensAbove": 100, "input": 1, "output": 1, "cacheRead": 1, "cacheWrite": 1 },
    ]);
    let mut bad_levels = row("bad-levels");
    bad_levels["thinkingLevelMap"] = json!({ "high": 3 });
    let mut fractional = row("fractional");
    fractional["maxTokens"] = json!(1.5);
    let mut fractional_tier = row("fractional-tier");
    fractional_tier["cost"]["tiers"] = json!([
        { "inputTokensAbove": 100.5, "input": 1, "output": 1, "cacheRead": 1, "cacheWrite": 1 },
    ]);
    let models = project(&config(vec![
        disabled,
        audio,
        no_cost,
        repeated_tier,
        tiered,
        bad_levels,
        fractional,
        fractional_tier,
        row("balanced"),
    ]))
    .expect("catalog");
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, vec!["tiered", "balanced"]);
}

#[test]
fn a_config_without_a_plain_https_endpoint_or_models_is_refused() {
    for base_url in [
        "http://gw.radius.test/v1",
        "https://user:pass@gw.radius.test/v1",
        "https://gw.radius.test/v1?x=1",
        "https://gw.radius.test/v1#x",
    ] {
        let config = json!({ "baseUrl": base_url, "models": [row("balanced")] });
        assert!(
            project(config.as_object().expect("object")).is_none(),
            "{base_url}"
        );
    }
    let config = json!({ "baseUrl": "https://gw.radius.test/v1" });
    assert!(project(config.as_object().expect("object")).is_none());
}
