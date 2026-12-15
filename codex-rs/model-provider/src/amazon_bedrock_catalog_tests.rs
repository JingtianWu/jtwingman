use codex_model_provider_info::built_in_model_providers;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn configured_provider(base_url: String) -> (tempfile::TempDir, crate::SharedModelProvider) {
    let folder = tempfile::tempdir().expect("temporary auth folder");
    let auth = Arc::new(AuthManager::new(
        folder.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    ));
    auth.profiles()
        .upsert(
            "amazon-bedrock-mantle:default",
            codex_login::profiles::ProfileCredential::ApiKey {
                provider: crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID.to_string(),
                key: "catalog-key".to_string(),
                email: None,
                display_name: None,
                metadata: [("region".to_string(), "us-west-2".to_string())].into(),
            },
        )
        .expect("store credential");
    let (_, mut info) = mantle();
    info.base_url = Some(base_url);
    (folder, crate::create_model_provider(info, Some(auth)))
}

#[tokio::test]
async fn discovery_uses_the_same_origin_for_each_configured_api_base() {
    use codex_models_manager::manager::RefreshStrategy;
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/proxy/v1/models"))
        .and(header("authorization", "Bearer catalog-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "zai.glm-5" }]
        })))
        .expect(4)
        .mount(&server)
        .await;
    for suffix in ["", "/v1/", "/anthropic", "/openai/v1"] {
        let (_folder, provider) = configured_provider(format!("{}/proxy{suffix}", server.uri()));
        let catalog = provider
            .models_manager_without_cache(None)
            .raw_model_catalog(
                RefreshStrategy::Online,
                HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
            )
            .await;
        assert!(
            catalog.models.iter().any(|model| model.slug == "zai.glm-5"),
            "base {suffix}"
        );
    }
}

#[tokio::test]
async fn failed_discovery_preserves_the_last_catalog_and_disk_cache() {
    use codex_models_manager::manager::RefreshStrategy;
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    let (folder, provider) = configured_provider(format!("{}/v1", server.uri()));
    let cache_path = folder.path().join("models.json");
    let manager = provider.models_manager(cache_path.clone(), None);
    let initial = manager.get_remote_models().await;
    let factory = HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault);
    // A first-load failure leaves the static catalog available.
    assert_eq!(
        manager
            .raw_model_catalog(RefreshStrategy::Online, factory.clone())
            .await
            .models,
        initial
    );
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "zai.glm-5" }]
        })))
        .mount(&server)
        .await;
    let discovered = manager
        .raw_model_catalog(RefreshStrategy::Online, factory.clone())
        .await;
    assert!(
        discovered
            .models
            .iter()
            .any(|model| model.slug == "zai.glm-5")
    );
    let cached = std::fs::read(&cache_path).expect("cached catalog");
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert_eq!(
        manager
            .raw_model_catalog(RefreshStrategy::Online, factory)
            .await,
        discovered
    );
    assert_eq!(std::fs::read(cache_path).expect("retained cache"), cached);
}

fn mantle() -> (RegistryProvider, ModelProviderInfo) {
    let entry = registry_provider(crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID)
        .unwrap_or_else(|| panic!("Mantle is in the registry"))
        .clone();
    let info = built_in_model_providers(/*openai_base_url*/ None)
        .remove(crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID)
        .unwrap_or_else(|| panic!("Mantle is built in"));
    (entry, info)
}

#[test]
fn urls_move_to_the_credentials_region() {
    assert_eq!(
        with_region(
            "https://bedrock-mantle.us-east-1.api.aws/anthropic",
            "eu-west-1"
        ),
        "https://bedrock-mantle.eu-west-1.api.aws/anthropic"
    );
    assert_eq!(
        with_region("http://127.0.0.1:9/v1", "eu-west-1"),
        "http://127.0.0.1:9/v1"
    );
}

#[test]
fn each_api_has_its_path_on_a_configured_base() {
    use codex_model_provider_info::WireApi;
    assert_eq!(
        api_base("http://proxy/v1/", WireApi::AnthropicMessages),
        "http://proxy/anthropic"
    );
    assert_eq!(
        api_base("http://proxy/v1", WireApi::Responses),
        "http://proxy/openai/v1"
    );
    assert_eq!(
        api_base("http://proxy/anthropic", WireApi::ChatCompletions),
        "http://proxy/v1"
    );
}

#[test]
fn the_list_gives_sorted_unique_ids() {
    let body = json!({ "data": [
        { "id": "zai.glm-5" }, { "id": "" }, { "id": "deepseek.r2" }, { "id": "zai.glm-5" }, {}
    ] });
    assert_eq!(listed_ids(&body), vec!["deepseek.r2", "zai.glm-5"]);
}

#[test]
fn openai_models_lead_then_claude_then_the_listed_models() {
    let (entry, info) = mantle();
    let listed = [
        "anthropic.claude-sonnet-5".to_string(),
        "deepseek.r2".to_string(),
        "openai.gpt-6-sol".to_string(),
        "zai.glm-5".to_string(),
    ];
    let mut models = catalog(&entry, &info, "us-west-2", &listed);
    models.sort_by_key(|model| model.priority);
    let summary: Vec<_> = models
        .iter()
        .map(|model| {
            (
                model.slug.as_str(),
                model.wire_api.as_deref(),
                model.base_url.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "openai.gpt-6.1-sol",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-6.1-terra",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-6-astra",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-6-sol",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-6-luna",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-5.6-sol",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-5.6-terra",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "openai.gpt-5.6-luna",
                Some("openai-responses"),
                Some("https://bedrock-mantle.us-west-2.api.aws/openai/v1")
            ),
            (
                "anthropic.claude-opus-5-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-sonnet-5-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-haiku-5-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-opus-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-sonnet-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-opus-4-7",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-mythos-5",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "anthropic.claude-mythos-preview",
                Some("anthropic-messages"),
                Some("https://bedrock-mantle.us-west-2.api.aws/anthropic")
            ),
            (
                "deepseek.r2",
                None,
                Some("https://bedrock-mantle.us-west-2.api.aws/v1")
            ),
            (
                "zai.glm-5",
                None,
                Some("https://bedrock-mantle.us-west-2.api.aws/v1")
            ),
        ]
    );
    let model = |slug: &str| {
        models
            .iter()
            .find(|model| model.slug == slug)
            .unwrap_or_else(|| panic!("{slug} is listed"))
    };
    let levels = |slug: &str| {
        model(slug)
            .supported_reasoning_levels
            .iter()
            .map(|level| level.effort.to_string())
            .collect::<Vec<_>>()
    };
    // Sonnet 5 sends off and minimal as low, so they are not offered.
    assert!(
        !levels("anthropic.claude-sonnet-5")
            .iter()
            .any(|level| level == "none" || level == "minimal")
    );
    assert!(
        levels("anthropic.claude-sonnet-5")
            .iter()
            .any(|level| level == "high")
    );
    assert_eq!(levels("anthropic.claude-opus-4-7"), Vec::<String>::new());
    // A reasoning model by its name, and one without.
    assert!(!levels("deepseek.r2").is_empty());
    assert_eq!(levels("zai.glm-5"), Vec::<String>::new());
    assert_eq!(model("zai.glm-5").context_window, Some(32_000));
    // OpenAI's models keep their bundled tools, with text-only web search.
    let gpt = model("openai.gpt-6-sol");
    assert_eq!(gpt.web_search_tool_type, WebSearchToolType::Text);
    assert!(gpt.service_tiers.is_empty() && gpt.default_service_tier.is_none());
}
