use codex_http_client::ReqwestTransport;
use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

fn transport() -> ReqwestTransport {
    ReqwestTransport::new(reqwest::Client::new())
}

fn tag(name: &str, capabilities: Option<&[&str]>, remote: bool) -> TagModel {
    TagModel {
        name: name.to_string(),
        remote,
        capabilities: capabilities
            .map(|capabilities| capabilities.iter().map(ToString::to_string).collect()),
        context_length: None,
    }
}

#[test]
fn the_api_base_drops_an_openai_path() {
    assert_eq!(api_base(""), "http://127.0.0.1:11434");
    assert_eq!(api_base("http://gpu-box:11434/v1/"), "http://gpu-box:11434");
    assert_eq!(api_base("http://gpu-box:11434/V1"), "http://gpu-box:11434");
    assert_eq!(api_base("http://gpu-box:11434"), "http://gpu-box:11434");
}

#[test]
fn inspection_reads_the_context_parameters_and_capabilities() {
    let info = show_info(&json!({
        "model_info": { "general.architecture": "qwen3", "qwen3.context_length": 40960.0 },
        "parameters": "temperature 0.6\nnum_ctx 8192\nnum_ctx 65536",
        "capabilities": ["completion", "tools", 7, "thinking"],
    }));
    assert_eq!(
        info,
        ShowInfo {
            context_window: Some(65536),
            capabilities: Some(vec![
                "completion".to_string(),
                "tools".to_string(),
                "thinking".to_string()
            ]),
            failed: false,
        }
    );
    // A smaller `num_ctx`, a cut number and a negative one leave the model's own context.
    let info = show_info(&json!({
        "model_info": { "llama.context_length": 131072 },
        "parameters": "num_ctx 4096\nnum_ctx 9000x\nnum_ctx -1",
    }));
    assert_eq!(
        (info.context_window, info.capabilities),
        (Some(131072), None)
    );
}

#[test]
fn a_remote_stub_without_inspected_capabilities_keeps_the_listed_ones() {
    let merged = merge(
        &tag("deepseek-r1:671b-cloud", Some(&["completion"]), true),
        ShowInfo::default(),
    );
    assert_eq!(
        (merged.capabilities, merged.capabilities_from_list),
        (
            Some(vec![
                "completion".to_string(),
                "tools".to_string(),
                "thinking".to_string()
            ]),
            true
        )
    );
    // A failed inspection does not claim tools.
    let merged = merge(
        &tag("glm-4.6:cloud", Some(&["completion"]), true),
        ShowInfo {
            failed: true,
            ..ShowInfo::default()
        },
    );
    assert_eq!(merged.capabilities, Some(vec!["completion".to_string()]));
}

#[test]
fn embedding_and_non_chat_models_are_left_out() {
    let inspected = |capabilities: Option<&[&str]>| {
        merge(
            &tag("m", None, false),
            ShowInfo {
                capabilities: capabilities
                    .map(|capabilities| capabilities.iter().map(ToString::to_string).collect()),
                ..ShowInfo::default()
            },
        )
    };
    assert!(!completes(&inspected(Some(&["embedding"]))));
    assert!(!completes(&inspected(Some(&["insert"]))));
    assert!(completes(&inspected(Some(&["completion", "embedding"]))));
    assert!(completes(&inspected(None)));
}

#[test]
fn local_models_cap_their_context_and_cloud_models_keep_theirs() {
    let local = catalog_model(
        &merge(
            &tag("qwen3:8b", None, false),
            ShowInfo {
                context_window: Some(40960),
                capabilities: Some(vec![
                    "completion".to_string(),
                    "tools".to_string(),
                    "thinking".to_string(),
                    "vision".to_string(),
                ]),
                failed: false,
            },
        ),
        "http://127.0.0.1:11434",
    );
    assert_eq!(
        (
            local.reasoning,
            local.input,
            local.context_window,
            local.context_tokens,
            local.max_tokens,
        ),
        (
            true,
            vec![InputModality::Text, InputModality::Image],
            40960,
            Some(32768),
            8192
        )
    );
    let compat = local.compat.unwrap_or_default();
    assert_eq!(
        (
            &compat["supportsTools"],
            &compat["supportsJsonSchemaResponseFormat"]
        ),
        (&json!(true), &json!(true))
    );

    // A cloud model takes its known context, uncapped, and its name decides reasoning.
    let cloud = catalog_model(
        &merge(&tag("kimi-k3:cloud", None, true), ShowInfo::default()),
        "http://127.0.0.1:11434",
    );
    assert_eq!(
        (cloud.context_window, cloud.context_tokens, cloud.reasoning),
        (1_048_576, None, false)
    );
    assert_eq!(
        cloud.compat.unwrap_or_default()["supportsJsonSchemaResponseFormat"],
        json!(false)
    );

    // Without inspection, a reasoning-named model reasons and the default context applies.
    let named = catalog_model(
        &merge(
            &tag("deepseek-r1:8b", None, false),
            ShowInfo {
                failed: true,
                ..ShowInfo::default()
            },
        ),
        "http://127.0.0.1:11434",
    );
    assert_eq!(
        (named.reasoning, named.context_window, named.context_tokens),
        (true, 128_000, Some(32768))
    );
    assert_eq!(
        named.compat.unwrap_or_default()["supportsTools"],
        json!(false)
    );
}

#[tokio::test]
async fn discovery_lists_and_inspects_the_servers_chat_models() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                { "name": "qwen3:8b", "details": { "context_length": 4096 } },
                { "name": "nomic-embed-text" },
                { "name": "" },
                { "name": "llama3.2" },
            ],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/show"))
        .and(body_json(json!({ "model": "qwen3:8b" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model_info": { "qwen3.context_length": 40960 },
            "capabilities": ["completion", "tools", "thinking"],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/show"))
        .and(body_json(json!({ "model": "nomic-embed-text" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "capabilities": ["embedding"],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/show"))
        .and(body_json(json!({ "model": "llama3.2" })))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let models = discover(&transport(), &server.uri(), &HeaderMap::new())
        .await
        .expect("discovery");
    let summary: Vec<(String, i64, Option<i64>, bool)> = models
        .iter()
        .map(|model| {
            (
                model.id.clone(),
                model.context_window,
                model.context_tokens,
                model.reasoning,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("qwen3:8b".to_string(), 40960, Some(32768), true),
            ("llama3.2".to_string(), 128_000, Some(32768), false),
        ]
    );
}

#[tokio::test]
async fn a_list_without_models_fails_discovery() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "error": "no" })))
        .mount(&server)
        .await;
    let error = discover(&transport(), &server.uri(), &HeaderMap::new())
        .await
        .expect_err("no models[]");
    assert!(error.to_string().contains("models[]"), "{error}");
}

#[test]
fn an_ambient_key_reaches_only_a_remote_server() {
    let key = |base_url: &str, key: &str| {
        server_auth(
            Some(CodexAuth::from_api_key(key)),
            base_url,
            &ModelProviderInfo::default(),
        )
        .and_then(|auth| auth.api_key().map(str::to_string))
    };
    assert_eq!(key("http://127.0.0.1:11434", "sk-cloud"), None);
    assert_eq!(key("http://localhost.:11434", "sk-cloud"), None);
    assert_eq!(key("http://gpu-box:11434", "sk-cloud"), None);
    assert_eq!(
        key("https://ollama.example.com", "sk-cloud"),
        Some("sk-cloud".to_string())
    );
    assert_eq!(key("https://ollama.example.com", "ollama-local"), None);
    assert_eq!(
        server_auth(None, "https://ollama.com", &ModelProviderInfo::default()),
        None
    );
}
