use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn model(id: &str) -> GoogleModel {
    GoogleModel {
        provider: "google".to_string(),
        id: id.to_string(),
        api: "google-generative-ai".to_string(),
        base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
        reasoning: true,
        input: vec!["text".to_string()],
    }
}

fn config(id: &str, level: Option<&str>) -> Option<Value> {
    thinking_config(
        &model(id),
        &RequestOptions {
            thinking_level: level.map(str::to_string),
            ..RequestOptions::default()
        },
    )
    .expect("config")
    .map(Value::Object)
}

#[test]
fn gemini3_takes_levels_and_gemini25_budgets() {
    assert_eq!(
        config("gemini-3-pro", Some("medium")),
        Some(json!({ "includeThoughts": true, "thinkingLevel": "HIGH" }))
    );
    assert_eq!(
        config("gemini-3-flash", Some("off")),
        Some(json!({ "thinkingLevel": "MINIMAL" }))
    );
    assert_eq!(
        config("gemini-3.7-flash", None),
        Some(json!({ "thinkingLevel": "LOW" }))
    );
    // Gemini 4 always thinks, from LOW up; only Neon and Hydrogen take XHIGH.
    assert_eq!(
        config("gemini-4-carbon", Some("off")),
        Some(json!({ "thinkingLevel": "LOW" }))
    );
    assert_eq!(
        config("gemini-4-carbon", Some("xhigh")),
        Some(json!({ "includeThoughts": true, "thinkingLevel": "HIGH" }))
    );
    assert_eq!(
        config("gemini-4-neon", Some("xhigh")),
        Some(json!({ "includeThoughts": true, "thinkingLevel": "XHIGH" }))
    );
    assert_eq!(
        thinking_profile("gemini-4-hydrogen", true),
        Some((vec!["low", "medium", "adaptive", "high", "xhigh"], "medium"))
    );
    assert_eq!(
        config("gemini-2.5-flash", Some("high")),
        Some(json!({ "includeThoughts": true, "thinkingBudget": 24576 }))
    );
    assert_eq!(
        config("gemini-2.5-flash", Some("off")),
        Some(json!({ "thinkingBudget": 0 }))
    );
    // Gemini 2.5 Pro only thinks, so a disabled budget is left out.
    assert_eq!(config("gemini-2.5-pro", Some("off")), None);
    assert_eq!(
        config("gemini-2.5-pro", Some("adaptive")),
        Some(json!({ "includeThoughts": true, "thinkingBudget": -1 }))
    );
    assert_eq!(
        config("gemini-3-pro", Some("adaptive")),
        Some(json!({ "includeThoughts": true }))
    );
}

#[test]
fn the_payload_rules_fit_each_family() {
    let sanitize = |id: &str, level: Option<&str>, config: Value| {
        let mut payload = json!({ "generationConfig": { "thinkingConfig": config } });
        sanitize_payload(payload.as_object_mut().expect("object"), id, level);
        payload["generationConfig"].get("thinkingConfig").cloned()
    };
    assert_eq!(
        sanitize("gemma-4-27b", Some("low"), json!({ "thinkingBudget": 512 })),
        Some(json!({ "thinkingLevel": "MINIMAL" }))
    );
    assert_eq!(
        sanitize("gemma-4-27b", Some("off"), json!({ "thinkingBudget": 0 })),
        None
    );
    assert_eq!(
        sanitize(
            "gemini-3-flash",
            Some("medium"),
            json!({ "thinkingBudget": 100 })
        ),
        Some(json!({ "thinkingLevel": "MEDIUM" }))
    );
    assert_eq!(
        sanitize("gemini-2.0-flash", None, json!({ "thinkingBudget": -1 })),
        None
    );
}
