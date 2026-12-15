use std::collections::BTreeMap;

use codex_login::profiles::ProfileCredential;
use codex_model_provider_info::built_in_model_providers;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;

use super::*;

fn foundation() -> Value {
    let summary = |id: &str, name: &str, inputs: Value| {
        json!({
            "modelId": id, "modelName": name, "providerName": "x",
            "inputModalities": inputs, "outputModalities": ["TEXT"],
            "responseStreamingSupported": true, "modelLifecycle": { "status": "ACTIVE" },
        })
    };
    json!({ "modelSummaries": [
        summary("anthropic.claude-sonnet-4-6", "Claude Sonnet 4.6", json!(["TEXT", "IMAGE"])),
        summary("meta.llama4-maverick-17b-instruct-v1:0", "Llama 4 Maverick", json!(["TEXT"])),
        summary("deepseek.r1-v1:0", "DeepSeek-R1 reasoning", json!(["TEXT"])),
        // Left out: legacy, not streaming, image output, Mythos Preview.
        { "modelId": "old.model", "modelName": "Old", "outputModalities": ["TEXT"],
          "responseStreamingSupported": true, "modelLifecycle": { "status": "LEGACY" } },
        { "modelId": "batch.model", "outputModalities": ["TEXT"],
          "responseStreamingSupported": false, "modelLifecycle": { "status": "ACTIVE" } },
        { "modelId": "stability.sd3", "outputModalities": ["IMAGE"],
          "responseStreamingSupported": true, "modelLifecycle": { "status": "ACTIVE" } },
        summary("anthropic.claude-mythos-preview", "Mythos Preview", json!(["TEXT"])),
    ] })
}

fn profiles() -> Vec<Value> {
    vec![
        json!({ "inferenceProfileId": "us.anthropic.claude-sonnet-4-6", "inferenceProfileName": "US Claude Sonnet 4.6",
                "status": "ACTIVE", "type": "SYSTEM_DEFINED",
                "models": [{ "modelArn": "arn:aws:bedrock:us-east-1::foundation-model/anthropic.claude-sonnet-4-6" }] }),
        json!({ "inferenceProfileId": "global.anthropic.claude-opus-5", "inferenceProfileName": "Global Claude Opus 5",
                "status": "ACTIVE", "type": "SYSTEM_DEFINED", "models": [] }),
        json!({ "inferenceProfileId": "us.anthropic.claude-mythos-preview", "inferenceProfileName": "US Mythos Preview",
                "status": "ACTIVE", "type": "SYSTEM_DEFINED", "models": [] }),
        json!({ "inferenceProfileId": "eu.retired", "status": "INACTIVE", "type": "SYSTEM_DEFINED" }),
    ]
}

#[test]
fn foundation_models_and_profiles_are_listed_with_their_capabilities() {
    let models = discovered_models(&foundation(), &profiles());
    let summary: Vec<_> = models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model.reasoning,
                model.input.join("+"),
                model.context_window,
                model.max_tokens,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            // Global profiles first, then by name.
            (
                "global.anthropic.claude-opus-5",
                true,
                "text+image".to_string(),
                Some(1_000_000),
                Some(128_000)
            ),
            (
                "anthropic.claude-sonnet-4-6",
                true,
                "text+image".to_string(),
                Some(1_000_000),
                Some(4096)
            ),
            (
                "deepseek.r1-v1:0",
                true,
                "text".to_string(),
                Some(128_000),
                Some(4096)
            ),
            (
                "meta.llama4-maverick-17b-instruct-v1:0",
                false,
                "text".to_string(),
                Some(1_000_000),
                Some(4096)
            ),
            (
                "us.anthropic.claude-sonnet-4-6",
                true,
                "text+image".to_string(),
                Some(1_000_000),
                Some(4096)
            ),
        ]
    );
    let opus = &models[0];
    assert_eq!(
        opus.thinking_level_map.get("max"),
        Some(&Some("max".to_string()))
    );
}

#[tokio::test]
async fn the_list_is_signed_and_takes_every_profile_page() {
    let control = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/foundation-models"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer bedrock-key",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(foundation()))
        .mount(&control)
        .await;
    Mock::given(method("GET"))
        .and(path("/inference-profiles"))
        .and(query_param("nextToken", "page 2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "inferenceProfileSummaries": [profiles()[1].clone()],
        })))
        .mount(&control)
        .await;
    Mock::given(method("GET"))
        .and(path("/inference-profiles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "inferenceProfileSummaries": [profiles()[0].clone()], "nextToken": "page 2",
        })))
        .mount(&control)
        .await;
    let folder = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
    manager
        .profiles()
        .upsert(
            "amazon-bedrock:default",
            ProfileCredential::ApiKey {
                provider: AMAZON_BEDROCK_PROVIDER_ID.to_string(),
                key: "bedrock-key".to_string(),
                email: None,
                display_name: None,
                metadata: BTreeMap::from([("region".to_string(), "eu-west-1".to_string())]),
            },
        )
        .unwrap_or_else(|error| panic!("{error}"));
    let info = built_in_model_providers(/*openai_base_url*/ None)
        .remove(AMAZON_BEDROCK_PROVIDER_ID)
        .unwrap_or_else(|| panic!("Bedrock is built in"));
    let endpoint =
        BedrockConverseModelsEndpoint::new(info, Some(manager)).with_control_plane(control.uri());
    let models = endpoint
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    let ids: Vec<&str> = models.iter().map(|model| model.slug.as_str()).collect();
    assert!(
        ids.contains(&"global.anthropic.claude-opus-5")
            && ids.contains(&"us.anthropic.claude-sonnet-4-6")
    );
    let sonnet = models
        .iter()
        .find(|model| model.slug == "us.anthropic.claude-sonnet-4-6")
        .unwrap_or_else(|| panic!("listed"));
    assert_eq!(
        sonnet.base_url.as_deref(),
        Some("https://bedrock-runtime.eu-west-1.amazonaws.com")
    );
    assert_eq!(
        sonnet
            .default_reasoning_level
            .as_ref()
            .map(ToString::to_string),
        Some("adaptive".to_string())
    );
    let llama = models
        .iter()
        .find(|model| model.slug == "meta.llama4-maverick-17b-instruct-v1:0")
        .unwrap_or_else(|| panic!("listed"));
    assert!(llama.supported_reasoning_levels.is_empty());

    // A failed later page must not turn a partial catalog into a successful refresh.
    control.reset().await;
    Mock::given(path("/foundation-models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(foundation()))
        .mount(&control)
        .await;
    Mock::given(path("/inference-profiles"))
        .and(query_param("nextToken", "page 2"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&control)
        .await;
    Mock::given(path("/inference-profiles"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "inferenceProfileSummaries": [profiles()[0].clone()], "nextToken": "page 2",
        })))
        .mount(&control)
        .await;
    assert!(
        endpoint
            .list(HttpClientFactory::new(
                codex_http_client::OutboundProxyPolicy::ReqwestDefault,
            ))
            .await
            .is_err()
    );
}

#[test]
fn opaque_profiles_keep_their_underlying_model_identity_and_thinking_levels() {
    let profiles = vec![json!({
        "inferenceProfileId": "a1b2c3d4e5f6", "inferenceProfileName": "Production",
        "status": "ACTIVE", "type": "APPLICATION",
        "models": [{ "modelArn": "arn:aws:bedrock:us-east-1::foundation-model/anthropic.claude-sonnet-4-6" }]
    })];
    let provider = RegistryProvider {
        models: discovered_models(&foundation(), &profiles),
        ..registry_provider(AMAZON_BEDROCK_PROVIDER_ID)
            .unwrap()
            .clone()
    };
    let catalog = registry_models_response(
        &provider,
        codex_model_provider_info::WireApi::BedrockConverse,
    );
    let profile = catalog
        .models
        .iter()
        .find(|model| model.slug == "a1b2c3d4e5f6")
        .unwrap();
    assert_eq!(
        profile
            .default_reasoning_level
            .as_ref()
            .map(ToString::to_string),
        Some("adaptive".to_string())
    );
    assert_eq!(
        serde_json::to_value(profile).unwrap()["canonical_model_id"],
        "claude-sonnet-4-6"
    );
}
