use super::*;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;

fn transport() -> ReqwestTransport {
    ReqwestTransport::new(reqwest::Client::new())
}

#[test]
fn llama_server_is_asked_at_its_origin_and_others_at_their_api() {
    assert_eq!(
        discovery("llama-cpp", "http://127.0.0.1:8080/v1/").expect("endpoint"),
        Discovery {
            inference_base_url: "http://127.0.0.1:8080/v1".to_string(),
            server_base_url: "http://127.0.0.1:8080".to_string(),
            health_path: Some("/health"),
            server_first: true,
            router_model_props: true,
            runtime_context: true,
        }
    );
    let vllm = discovery("vllm", "http://127.0.0.1:8000/v1").expect("endpoint");
    assert_eq!(
        (
            vllm.inference_base_url.as_str(),
            vllm.health_path,
            vllm.runtime_context
        ),
        ("http://127.0.0.1:8000/v1", None, false)
    );
}

#[tokio::test]
async fn an_openai_compatible_server_lists_its_models_with_their_context() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer sk-local"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [
            { "id": "meta-llama/Llama-3", "max_model_len": 32768 },
            { "id": "lora-adapter", "parent": "meta-llama/Llama-3" },
            { "id": "deepseek-r1-distill" },
        ]})))
        .expect(1)
        .mount(&server)
        .await;
    let rows = discover_rows(
        &transport(),
        &discovery("vllm", &format!("{}/v1", server.uri())).expect("endpoint"),
        &HeaderMap::from_iter([(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-local"),
        )]),
        "vLLM",
    )
    .await
    .expect("discovers");
    let models = map_rows(&rows);
    assert_eq!(
        models
            .iter()
            .map(|model| (
                model.id.as_str(),
                model.reasoning,
                model.context_window,
                model.max_tokens
            ))
            .collect::<Vec<_>>(),
        vec![
            ("meta-llama/Llama-3", false, 32768, DEFAULT_MAX_TOKENS),
            ("lora-adapter", false, 32768, DEFAULT_MAX_TOKENS),
            (
                "deepseek-r1-distill",
                true,
                DEFAULT_CONTEXT_WINDOW,
                DEFAULT_MAX_TOKENS
            ),
        ]
    );
}

#[tokio::test]
async fn llama_server_reports_each_models_runtime_properties() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [
            { "id": "qwen3", "object": "model", "status": { "value": "loaded" },
              "architecture": { "input_modalities": ["text", "image"] } },
            { "id": "big", "status": { "value": "unloaded" } },
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/props"))
        .and(query_param("model", "qwen3"))
        .and(query_param("autoload", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "default_generation_settings": { "n_ctx": 16384, "params": { "n_predict": 4096 } },
            "chat_template_caps": { "supports_reasoning_effort": true, "supports_tool_calls": true },
        })))
        .expect(1)
        .mount(&server)
        .await;
    let rows = discover_rows(
        &transport(),
        &discovery("llama-cpp", &format!("{}/v1", server.uri())).expect("endpoint"),
        &HeaderMap::new(),
        "llama-server",
    )
    .await
    .expect("discovers");
    let models = map_llama_server_rows(&rows);
    let qwen = &models[0];
    assert_eq!(
        (
            qwen.id.as_str(),
            qwen.reasoning,
            qwen.context_window,
            qwen.max_tokens,
            qwen.input.clone()
        ),
        (
            "qwen3",
            true,
            16384,
            4096,
            vec![InputModality::Text, InputModality::Image]
        )
    );
    let compat = qwen.compat.clone().expect("compat");
    assert_eq!(
        (
            compat["supportsReasoningEffort"].clone(),
            compat["requiresStringContent"].clone()
        ),
        (json!(true), json!(true))
    );
    // An unloaded model is not woken for its properties.
    assert_eq!(
        (models[1].context_window, models[1].reasoning),
        (DEFAULT_CONTEXT_WINDOW, false)
    );
}

#[tokio::test]
async fn a_missing_server_list_falls_back_to_the_api_list() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [{ "id": "m" }] })))
        .mount(&server)
        .await;
    let rows = discover_rows(
        &transport(),
        &discovery("llama-cpp", &server.uri()).expect("endpoint"),
        &HeaderMap::new(),
        "llama-server",
    )
    .await
    .expect("discovers");
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn an_unreachable_server_is_an_error() {
    let error = discover_rows(
        &transport(),
        &discovery("vllm", "http://127.0.0.1:9/v1").expect("endpoint"),
        &HeaderMap::new(),
        "vLLM",
    )
    .await
    .expect_err("unreachable");
    assert!(error.to_string().contains("vLLM model discovery failed"));
}

#[test]
fn listed_models_carry_their_levels_and_flags() {
    let model = |id: &str, reasoning: bool| DiscoveredModel {
        id: id.to_string(),
        name: None,
        reasoning,
        input: vec![InputModality::Text],
        context_window: 32768,
        context_tokens: None,
        max_tokens: 4096,
        compat: None,
    };
    let info = self_hosted_model_info(
        "vllm",
        "http://127.0.0.1:8000/v1",
        &model("deepseek-r1", true),
        0,
    )
    .expect("info");
    assert_eq!(
        (
            info.context_window,
            info.max_output_tokens,
            info.default_reasoning_level
        ),
        (Some(32768), Some(4096), Some(ReasoningEffort::Medium))
    );
    let nemotron = self_hosted_model_info(
        "vllm",
        "http://127.0.0.1:8000/v1",
        &model("nvidia/Nemotron-3-Nano-reasoning", true),
        1,
    )
    .expect("info");
    assert_eq!(
        (
            nemotron
                .supported_reasoning_levels
                .iter()
                .map(|preset| preset.effort.clone())
                .collect::<Vec<_>>(),
            nemotron.default_reasoning_level
        ),
        (
            vec![ReasoningEffort::None, ReasoningEffort::Low],
            Some(ReasoningEffort::None)
        )
    );
    let plain = self_hosted_model_info(
        "sglang",
        "http://127.0.0.1:30000/v1",
        &model("llama", false),
        2,
    )
    .expect("info");
    assert!(plain.supported_reasoning_levels.is_empty());
}

#[tokio::test]
async fn discovery_uses_configured_headers_and_fallback_credentials() {
    use codex_http_client::OutboundProxyPolicy;
    use codex_model_provider_info::built_in_model_providers;
    use codex_models_manager::manager::RefreshStrategy;

    for provider_id in ["vllm", "llama-cpp"] {
        for explicit_authorization in [false, true] {
            let server = MockServer::start().await;
            let token = if explicit_authorization {
                "Bearer header-token"
            } else {
                "Bearer fallback-token"
            };
            for (route, response) in [
                ("/health", json!({})),
                ("/models", json!({"data": [{"id": "local-model"}]})),
                ("/v1/models", json!({"data": [{"id": "local-model"}]})),
                ("/props", json!({"n_ctx": 16384})),
            ] {
                Mock::given(method("GET"))
                    .and(path(route))
                    .and(header("authorization", token))
                    .and(header("x-model-route", "private"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(response))
                    .mount(&server)
                    .await;
            }
            let mut info = built_in_model_providers(None)
                .remove(provider_id)
                .expect("provider");
            info.base_url = Some(format!("{}/v1", server.uri()));
            info.experimental_bearer_token = Some("fallback-token".into());
            let mut headers =
                std::collections::HashMap::from([("x-model-route".to_string(), "private".into())]);
            if explicit_authorization {
                headers.insert("authorization".to_string(), "Bearer header-token".into());
            }
            info.http_headers = Some(headers);
            let provider = crate::create_model_provider(info, None);
            let catalog = provider
                .models_manager_without_cache(None)
                .raw_model_catalog(
                    RefreshStrategy::Online,
                    HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
                )
                .await;
            assert_eq!(
                catalog.models.len(),
                1,
                "{provider_id}: {explicit_authorization}"
            );
            assert_eq!(catalog.models[0].slug, "local-model");
            if provider_id == "llama-cpp" {
                assert_eq!(catalog.models[0].context_window, Some(16384));
            }
        }
    }
}

#[tokio::test]
async fn llama_discovery_and_inference_share_the_normalized_endpoint() {
    use codex_model_provider_info::built_in_model_providers;

    for base_url in [
        "http://127.0.0.1:8080",
        "127.0.0.1:8080/proxy/v1/",
        "http://127.0.0.1:8080/proxy/V1/?ignored=true#fragment",
    ] {
        let mut info = built_in_model_providers(None)
            .remove("llama-cpp")
            .expect("provider");
        info.base_url = Some(base_url.to_string());
        let provider = crate::create_model_provider(info, None);
        let api = provider.api_provider().await.expect("api provider");
        let expected = if base_url.contains("proxy") {
            "http://127.0.0.1:8080/proxy/v1/chat/completions"
        } else {
            "http://127.0.0.1:8080/v1/chat/completions"
        };
        assert_eq!(api.url_for_path("chat/completions"), expected);
    }
}

#[tokio::test]
async fn lmstudio_discovery_and_inference_share_the_normalized_endpoint() {
    use codex_model_provider_info::built_in_model_providers;

    for base_url in [
        "http://127.0.0.1:1234",
        "127.0.0.1:1234/proxy/v1/",
        "http://127.0.0.1:1234/proxy/API/V1/?ignored=true#fragment",
    ] {
        let mut info = built_in_model_providers(None)
            .remove("lmstudio")
            .expect("provider");
        info.base_url = Some(base_url.to_string());
        let provider = crate::create_model_provider(info, None);
        let api = provider.api_provider().await.expect("api provider");
        let expected = if base_url.contains("proxy") {
            "http://127.0.0.1:1234/proxy/v1/chat/completions"
        } else {
            "http://127.0.0.1:1234/v1/chat/completions"
        };
        assert_eq!(api.url_for_path("chat/completions"), expected);
        assert_eq!(
            api.base_url,
            discovery("lmstudio", base_url)
                .expect("endpoint")
                .inference_base_url
        );
    }
}
