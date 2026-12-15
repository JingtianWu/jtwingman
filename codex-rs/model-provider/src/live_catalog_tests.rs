use codex_model_provider_info::built_in_model_providers;
use codex_model_provider_info::registry::registry_provider;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

#[derive(Debug, Default)]
struct MemoryCache(std::sync::Mutex<Option<codex_models_manager::cache::ModelsCacheEntry>>);

impl codex_models_manager::cache::ModelsCache for MemoryCache {
    fn load<'a>(
        &'a self,
        _client_version: &'a str,
    ) -> codex_models_manager::cache::ModelsCacheFuture<
        'a,
        Result<
            Option<codex_models_manager::cache::ModelsCacheEntry>,
            codex_models_manager::cache::ModelsCacheError,
        >,
    > {
        Box::pin(async { Ok(self.0.lock().expect("cache lock").clone()) })
    }

    fn store<'a>(
        &'a self,
        entry: &'a codex_models_manager::cache::ModelsCacheEntry,
    ) -> codex_models_manager::cache::ModelsCacheFuture<
        'a,
        Result<(), codex_models_manager::cache::ModelsCacheError>,
    > {
        Box::pin(async move {
            *self.0.lock().expect("cache lock") = Some(entry.clone());
            Ok(())
        })
    }

    fn refresh_ttl<'a>(
        &'a self,
        _client_version: &'a str,
    ) -> codex_models_manager::cache::ModelsCacheFuture<
        'a,
        Result<(), codex_models_manager::cache::ModelsCacheError>,
    > {
        Box::pin(async { Ok(()) })
    }
}

fn rows(values: Value) -> Vec<Map<String, Value>> {
    super::rows("openai-compatible", &values)
}

fn entry(id: &str) -> RegistryProvider {
    registry_provider(id).expect("registry entry").clone()
}

fn ids(models: &[RegistryModel]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

#[test]
fn openrouters_list_is_merged_over_its_fallback_models() {
    let openrouter = entry("openrouter");
    let models = project(
        "openrouter",
        &rows(json!({ "data": [
            {
                "id": "anthropic/claude-sonnet-5",
                "name": "Claude Sonnet 5",
                "architecture": { "modality": "text+image->text" },
                "supported_parameters": ["tools", "reasoning"],
                "top_provider": { "context_length": 1000000, "max_completion_tokens": 64000 },
            },
            { "id": "openai/gpt-image-2", "architecture": { "output_modalities": ["image"] } },
            { "id": "openrouter/auto", "name": "Auto (live)" },
        ] })),
        &openrouter.models,
    )
    .expect("live models");
    assert_eq!(
        ids(&models),
        vec![
            "anthropic/claude-sonnet-5",
            "moonshotai/kimi-k2.5",
            "moonshotai/kimi-k2.6",
            "openrouter/auto"
        ]
    );
    let claude = &models[0];
    assert_eq!(
        (
            claude.reasoning,
            claude.input.clone(),
            claude.context_window,
            claude.max_tokens,
            claude.compat.get("supportsTools").cloned()
        ),
        (
            true,
            vec!["text".to_string(), "image".to_string()],
            Some(1_000_000),
            Some(64_000),
            Some(json!(true))
        )
    );
    assert_eq!(models[3].name, "Auto (live)");
    // A list with no usable rows keeps the static models.
    assert!(
        project(
            "openrouter",
            &rows(json!({ "data": [] })),
            &openrouter.models
        )
        .is_none()
    );
}

#[test]
fn vercels_list_replaces_its_static_models_with_language_rows() {
    let vercel = entry("vercel-ai-gateway");
    let models = project(
        "vercel-ai-gateway",
        &rows(json!({ "data": [
            { "id": "anthropic/claude-opus-4.6", "type": "language", "tags": ["reasoning", "vision"] },
            { "id": "xai/grok-5", "type": "language", "name": "Grok 5", "context_window": 500000 },
            { "id": "openai/dall-e-4", "type": "image" },
        ] })),
        &vercel.models,
    )
    .expect("live models");
    assert_eq!(
        ids(&models),
        vec!["anthropic/claude-opus-4.6", "xai/grok-5"]
    );
    // A known model keeps its static limits; a new one takes the list's or the defaults.
    assert_eq!(
        (
            models[0].context_window,
            models[1].context_window,
            models[1].max_tokens,
            models[1].reasoning
        ),
        (Some(1_000_000), Some(500_000), Some(128_000), false)
    );
}

#[test]
fn synthetics_list_keeps_active_text_models_with_their_own_limits() {
    let synthetic = entry("synthetic");
    let models = project(
        "synthetic",
        &rows(json!({ "data": [
            {
                "id": "hf:zai-org/GLM-5.2", "name": "GLM 5.2", "context_length": 524288,
                "input_modalities": ["text"], "output_modalities": ["text"],
                "supported_features": ["tools", "reasoning"],
            },
            {
                "id": "hf:old/Retired", "context_length": 8192, "deprecated": true,
                "input_modalities": ["text"], "output_modalities": ["text"],
            },
            { "id": "hf:no/Context", "input_modalities": ["text"], "output_modalities": ["text"] },
        ] })),
        &synthetic.models,
    )
    .expect("live models");
    assert_eq!(ids(&models), vec!["hf:zai-org/GLM-5.2"]);
    assert_eq!(
        (
            models[0].max_tokens,
            models[0].compat.get("supportsTools").cloned()
        ),
        (Some(131_072), Some(json!(true)))
    );
}

#[test]
fn arcees_list_projects_new_models_and_filters_unavailable_or_non_chat_rows() {
    let arcee = entry("arcee");
    let models = project(
        "openai-compatible",
        &rows(json!({ "data": [
            { "id": "trinity-large-thinking" },
            { "id": "new-model", "name": "New", "context_length": 64000,
              "max_output_tokens": 4096, "input_modalities": ["text", "image"], "reasoning": true },
            { "id": "trinity-mini", "active": false },
            { "id": "trinity-large-preview", "deprecated": true },
            { "id": "text-embedding-model" },
            { "id": "audio-model", "output_modalities": ["audio"] },
            { "id": "disabled", "capabilities": { "completion_chat": false } },
            { "id": "bad id" },
        ] })),
        &arcee.models,
    )
    .expect("listed models");
    assert_eq!(ids(&models), vec!["new-model", "trinity-large-thinking"]);
    assert_eq!(
        (
            models[0].name.as_str(),
            models[0].context_window,
            models[0].max_tokens,
            models[0].reasoning,
            models[0].input.clone()
        ),
        (
            "New",
            Some(64000),
            Some(4096),
            true,
            vec!["text".to_string(), "image".to_string()]
        )
    );
    assert_eq!(models[1].compat, arcee.models[2].compat);
}

#[test]
fn compatible_rows_inherit_a_matching_template_and_use_conservative_defaults() {
    let arcee = entry("arcee");
    let models = project(
        "openai-compatible",
        &rows(json!([
            { "model": "trinity-large-thinking-next" },
            { "id": "fresh-model" },
            { "id": "gpt-image-chat", "capabilities": { "completion_chat": true } },
            { "id": "fresh-model", "display_name": "Updated", "max_input_tokens": 32000 },
        ])),
        &arcee.models,
    )
    .expect("models");
    assert_eq!(
        ids(&models),
        vec![
            "fresh-model",
            "gpt-image-chat",
            "trinity-large-thinking-next"
        ]
    );
    assert_eq!(
        (
            models[0].name.as_str(),
            models[0].context_window,
            models[0].max_tokens,
            models[0].reasoning
        ),
        ("Updated", Some(32000), Some(8192), false)
    );
    assert_eq!(
        (
            models[2].context_window,
            models[2].max_tokens,
            models[2].reasoning,
            &models[2].compat
        ),
        (Some(262144), Some(80000), true, &arcee.models[2].compat)
    );
}

#[test]
fn openrouter_preserves_optional_mandatory_and_fixed_reasoning_declarations() {
    for (declaration, efforts, mandatory) in [
        (
            json!({ "mandatory": false, "supported_efforts": [" high ", "high"] }),
            Some(json!(["none", "high"])),
            false,
        ),
        (
            json!({ "mandatory": true, "supported_efforts": null }),
            Some(json!(["minimal", "low", "medium", "high", "xhigh", "max"])),
            true,
        ),
        (json!({ "mandatory": true }), None, true),
        (
            json!({ "mandatory": false, "supported_efforts": [] }),
            Some(json!([])),
            false,
        ),
    ] {
        let models = project(
            "openrouter",
            &rows(json!([{ "id": "test-model", "reasoning": declaration }])),
            &[],
        )
        .expect("models");
        let model = &models[0];
        assert!(model.reasoning);
        assert_eq!(
            model.compat.get("supportedReasoningEfforts"),
            efforts.as_ref()
        );
        assert_eq!(
            model.compat.get("supportsReasoningEffort"),
            Some(&json!(
                efforts
                    .as_ref()
                    .and_then(Value::as_array)
                    .is_some_and(|efforts| !efforts.is_empty())
            ))
        );
        assert_eq!(
            model.thinking_level_map.get("off"),
            mandatory.then_some(&None)
        );
    }
}

fn endpoint(id: &str, base_url: String, catalog: LiveCatalog) -> LiveCatalogEndpoint {
    let mut info = built_in_model_providers(/*openai_base_url*/ None)
        .remove(id)
        .expect("built in");
    info.base_url = Some(base_url);
    LiveCatalogEndpoint::new(info, entry(id), catalog, None)
}

#[tokio::test]
async fn the_endpoint_falls_back_to_the_static_models_when_the_list_fails() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let arcee = endpoint(
        "arcee",
        server.uri(),
        LiveCatalog {
            kind: "openai-compatible".to_string(),
            path: Some("/models".to_string()),
            url: None,
            api_key_header: None,
            versioned_path: None,
        },
    );
    let slugs: Vec<String> = arcee
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await
        .into_iter()
        .map(|model| model.slug)
        .collect();
    assert_eq!(
        slugs,
        vec![
            "trinity-mini",
            "trinity-large-preview",
            "trinity-large-thinking"
        ]
    );
}

#[tokio::test]
async fn synthetic_keeps_its_static_catalog_when_inference_uses_a_proxy() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/openai/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .mount(&server)
        .await;
    // Requests go to a proxy, not Synthetic's own API.
    let mut synthetic = endpoint(
        "synthetic",
        "https://proxy.example.test/anthropic".to_string(),
        LiveCatalog {
            kind: "synthetic".to_string(),
            path: None,
            url: Some(format!("{}/openai/v1/models", server.uri())),
            api_key_header: None,
            versioned_path: None,
        },
    );
    synthetic.info.experimental_bearer_token = Some("proxy-secret".into());
    synthetic.info.http_headers =
        Some([("x-proxy-key".to_string(), "header-secret".into())].into());
    assert!(!synthetic.sends_credential());
    let models = synthetic
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await;
    assert_eq!(models, synthetic.fallback());
    assert!(
        server
            .received_requests()
            .await
            .expect("requests")
            .is_empty()
    );
}

#[tokio::test]
async fn fixed_vendor_catalog_auth_normalizes_the_inference_base_url() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/openai/v1/models"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer provider-secret",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .expect(1)
        .mount(&server)
        .await;
    let mut synthetic = endpoint(
        "synthetic",
        " https://api.synthetic.new/anthropic/ ".to_string(),
        LiveCatalog {
            kind: "synthetic".to_string(),
            path: None,
            url: Some(format!("{}/openai/v1/models", server.uri())),
            api_key_header: None,
            versioned_path: None,
        },
    );
    synthetic.info.experimental_bearer_token = Some("provider-secret".into());
    synthetic
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await;
}

#[tokio::test]
async fn vercels_public_catalog_does_not_receive_proxy_credentials_or_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "data": [{ "id": "new-model" }] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut vercel = endpoint(
        "vercel-ai-gateway",
        "https://proxy.example.test".to_string(),
        LiveCatalog {
            kind: "vercel-ai-gateway".to_string(),
            path: None,
            url: Some(format!("{}/v1/models", server.uri())),
            api_key_header: None,
            versioned_path: None,
        },
    );
    vercel.info.experimental_bearer_token = Some("proxy-secret".into());
    vercel.info.http_headers = Some([("x-proxy-key".to_string(), "header-secret".into())].into());
    let models = vercel
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await;
    assert_eq!(models[0].slug, "new-model");
    let requests = server.received_requests().await.expect("requests");
    assert!(!requests[0].headers.contains_key("authorization"));
    assert!(!requests[0].headers.contains_key("x-proxy-key"));
}

#[tokio::test]
async fn live_models_reach_every_manager_and_the_request_adapter() {
    use codex_models_manager::manager::RefreshStrategy;
    use codex_protocol::openai_models::ReasoningEffort;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer catalog-key",
        ))
        .and(wiremock::matchers::header("x-tenant", "catalog-tenant"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [
            { "id": "new/plain", "supported_parameters": [] },
            { "id": "new/thinking", "supported_parameters": [],
              "reasoning": { "mandatory": true, "supported_efforts": ["low", "high"] } },
            { "id": "moonshotai/kimi-k2.6", "supported_parameters": [] },
        ] })))
        .expect(3)
        .mount(&server)
        .await;
    let mut info = built_in_model_providers(None)
        .remove("openrouter")
        .expect("provider");
    info.base_url = Some(server.uri());
    info.experimental_bearer_token = Some("catalog-key".into());
    info.http_headers = Some([("x-tenant".to_string(), "catalog-tenant".into())].into());
    let provider = crate::create_model_provider(info, None);
    let temp = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(MemoryCache::default());
    let managers = [
        provider.models_manager_without_cache(None),
        provider.models_manager(temp.path().join("models.json"), None),
        provider.models_manager_with_cache(None, cache.clone()),
    ];
    for manager in managers {
        assert_eq!(
            manager.get_remote_models().await,
            registry_models_response(
                &entry("openrouter"),
                codex_model_provider_info::WireApi::ChatCompletions
            )
            .models
        );
        let catalog = manager
            .raw_model_catalog(
                RefreshStrategy::Online,
                HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
            )
            .await;
        for slug in ["new/plain", "new/thinking", "moonshotai/kimi-k2.6"] {
            let model = catalog
                .models
                .iter()
                .find(|model| model.slug == slug)
                .expect("live model");
            let adapter = crate::completions_model("openrouter", &server.uri(), model);
            assert_eq!(adapter.compat.get("supportsTools"), Some(&json!(false)));
            assert_eq!(adapter.reasoning, slug == "new/thinking");
            if slug == "new/thinking" {
                assert!(
                    !model
                        .supported_reasoning_levels
                        .iter()
                        .any(|level| level.effort == ReasoningEffort::None)
                );
                assert_eq!(adapter.thinking_level_map.get("off"), Some(&None));
                assert_eq!(
                    adapter.compat.get("supportedReasoningEfforts"),
                    Some(&json!(["low", "high"]))
                );
            } else {
                assert!(model.supported_reasoning_levels.is_empty());
            }
        }
    }
    assert!(cache.0.lock().expect("cache lock").is_some());
    let manager = provider.models_manager_with_cache(None, cache.clone());
    let cached = manager
        .raw_model_catalog(
            RefreshStrategy::OnlineIfUncached,
            HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
        )
        .await;
    assert!(cached.models.iter().any(|model| model.slug == "new/plain"));
    // An explicit catalog stays authoritative, including with a populated cache.
    let configured = registry_models_response(
        &entry("arcee"),
        codex_model_provider_info::WireApi::ChatCompletions,
    );
    let manager = provider.models_manager_with_cache(Some(configured.clone()), cache);
    assert_eq!(
        manager
            .raw_model_catalog(
                RefreshStrategy::Online,
                HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault)
            )
            .await,
        configured
    );
}

#[tokio::test]
async fn a_regional_keys_list_is_asked_at_its_endpoint_in_the_providers_key_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/anthropic/v1/models"))
        .and(wiremock::matchers::header("x-api-key", "sk-cn"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "data": [{ "id": "MiniMax-M3" }] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
    manager
        .profiles()
        .upsert(
            "minimax:default",
            codex_login::profiles::ProfileCredential::ApiKey {
                provider: "minimax".to_string(),
                key: "sk-cn".to_string(),
                email: None,
                display_name: None,
                metadata: BTreeMap::from([(
                    codex_login::KEY_BASE_URL_METADATA.to_string(),
                    format!("{}/anthropic", server.uri()),
                )]),
            },
        )
        .expect("store");
    let info = built_in_model_providers(/*openai_base_url*/ None)
        .remove("minimax")
        .expect("built in");
    let minimax = entry("minimax");
    let catalog = minimax.live_catalog.clone().expect("live catalog");
    let endpoint = LiveCatalogEndpoint::new(info, minimax, catalog, Some(manager));
    let slugs: Vec<String> = endpoint
        .list(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .await
        .into_iter()
        .map(|model| model.slug)
        .collect();
    assert_eq!(slugs, vec!["MiniMax-M3"]);
}

#[tokio::test]
async fn qwens_live_catalog_uses_the_selected_keys_endpoint() {
    // Qwen Cloud and its Token Plan both list their models from the key's endpoint.
    for provider in ["qwen", "qwen-token-plan"] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer sk-plan",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": "qwen3.8-new" }],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let folder = tempfile::tempdir().expect("folder");
        let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
        manager
            .profiles()
            .upsert(
                &format!("{provider}:default"),
                codex_login::profiles::ProfileCredential::ApiKey {
                    provider: provider.to_string(),
                    key: "sk-plan".to_string(),
                    email: None,
                    display_name: None,
                    metadata: [(
                        codex_login::KEY_BASE_URL_METADATA.to_string(),
                        format!("{}/v1", server.uri()),
                    )]
                    .into_iter()
                    .collect(),
                },
            )
            .expect("store");
        let info = built_in_model_providers(None)
            .remove(provider)
            .expect("built in");
        let models = crate::create_model_provider(info, Some(manager))
            .models_manager_without_cache(None)
            .list_models(
                codex_models_manager::manager::RefreshStrategy::OnlineIfUncached,
                HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
            )
            .await;
        assert_eq!(
            models.into_iter().map(|model| model.id).collect::<Vec<_>>(),
            vec!["qwen3.8-new"],
            "{provider}"
        );
    }
}

#[tokio::test]
async fn litellms_list_is_asked_once_under_v1_whether_or_not_the_base_names_it() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "gpt-5.4", "object": "model" }]
        })))
        .mount(&server)
        .await;
    let catalog = entry("litellm").live_catalog.expect("live catalog");
    for base in [server.uri(), format!("{}/v1/", server.uri())] {
        let litellm = endpoint("litellm", base.clone(), catalog.clone());
        let slugs: Vec<String> = litellm
            .list(HttpClientFactory::new(
                codex_http_client::OutboundProxyPolicy::ReqwestDefault,
            ))
            .await
            .into_iter()
            .map(|model| model.slug)
            .collect();
        assert_eq!(slugs, vec!["gpt-5.4"], "base {base}");
    }
}
