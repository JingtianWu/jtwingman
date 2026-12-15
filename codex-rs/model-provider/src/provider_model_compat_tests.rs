use super::*;
use crate::chat_completions::completions_model;
use crate::registry_catalog::registry_models_response;
use codex_model_provider_info::WireApi;
use pretty_assertions::assert_eq;

fn model(provider: &str, id: &str) -> CompletionsModel {
    let registry = registry_provider(provider).expect("provider");
    let catalog = registry_models_response(registry, WireApi::ChatCompletions);
    let info = catalog
        .models
        .into_iter()
        .find(|entry| entry.slug == id)
        .expect("model");
    completions_model(
        provider,
        registry.base_url.as_deref().unwrap_or_default(),
        &info,
    )
}

fn flags(model: &CompletionsModel, keys: &[&str]) -> Vec<Option<Value>> {
    keys.iter()
        .map(|key| model.compat.get(*key).cloned())
        .collect()
}

#[test]
fn mistral_reasoning_models_take_efforts_through_their_map() {
    let small = model("mistral", "mistral-small-latest");
    assert_eq!(
        flags(
            &small,
            &["supportsReasoningEffort", "supportsStore", "maxTokensField"]
        ),
        vec![
            Some(json!(true)),
            Some(json!(false)),
            Some(json!("max_tokens"))
        ]
    );
    assert_eq!(small.compat["reasoningEffortMap"]["low"], json!("high"));
    let large = model("mistral", "mistral-large-latest");
    assert_eq!(
        flags(&large, &["supportsReasoningEffort", "reasoningEffortMap"]),
        vec![Some(json!(false)), None]
    );
}

#[test]
fn baseten_defaults_sit_under_each_models_own_flags() {
    let glm = model("baseten", "zai-org/GLM-5.2");
    assert_eq!(
        flags(
            &glm,
            &["supportsStore", "supportsDeveloperRole", "maxTokensField"]
        ),
        vec![
            Some(json!(false)),
            Some(json!(false)),
            Some(json!("max_tokens"))
        ]
    );
}

#[test]
fn opencode_go_kimi_k2_takes_no_reasoning() {
    let kimi = model("opencode-go", "kimi-k2.6");
    assert!(!kimi.reasoning);
    assert_eq!(kimi.compat["supportsReasoningEffort"], json!(false));
}

#[test]
fn schema_and_streaming_flags_follow_each_provider() {
    let mimo = model("xiaomi", "mimo-v2.5");
    assert_eq!(mimo.compat["omitEmptyArrayItems"], json!(true));
    let mut doubao = model("volcengine", &first_model("volcengine"));
    assert_eq!(
        doubao.compat["unsupportedToolSchemaKeywords"],
        json!(LENGTH_AND_COUNT_KEYWORDS)
    );
    // Applying again keeps one of each keyword.
    apply_provider_model_compat(&mut doubao);
    assert_eq!(
        doubao.compat["unsupportedToolSchemaKeywords"],
        json!(LENGTH_AND_COUNT_KEYWORDS)
    );
    let chutes = model("chutes", &first_model("chutes"));
    assert_eq!(chutes.compat["supportsUsageInStreaming"], json!(false));
}

fn first_model(provider: &str) -> String {
    registry_provider(provider).expect("provider").models[0]
        .id
        .clone()
}
