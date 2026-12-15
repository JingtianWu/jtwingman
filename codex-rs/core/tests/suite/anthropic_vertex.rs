#![allow(clippy::unwrap_used)]
//! Vertex AI with Google Cloud credentials or an API key: a Claude turn goes to the model's
//! `streamRawPredict` with the Vertex `anthropic_version`, a Gemini turn to the publisher
//! model's `streamGenerateContent`, through JT's production client against local servers
//! standing in for Google's token endpoint and Vertex.

use std::ffi::OsString;

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

/// The credentials and project are read from the process's environment; the guard restores
/// it after.
struct EnvVarGuard {
    vars: Vec<(&'static str, Option<OsString>)>,
}

impl EnvVarGuard {
    fn set(vars: &[(&'static str, &std::ffi::OsStr)]) -> Self {
        let mut saved = Vec::new();
        for (key, value) in vars {
            saved.push((*key, std::env::var_os(key)));
            unsafe {
                std::env::set_var(key, value);
            }
        }
        Self { vars: saved }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        for (key, original) in &self.vars {
            unsafe {
                match original {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn reply() -> ResponseTemplate {
    let frames = [
        json!({ "type": "message_start", "message": { "id": "m1", "model": "claude-sonnet-4-6", "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hello" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 5 } }),
        json!({ "type": "message_stop" }),
    ];
    let body: String = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// One test: the machine's credentials are built once per process, so the ADC turns share one
/// token server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vertex_turns_use_adc_or_api_keys() {
    let google = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "ya29.vertex", "expires_in": 3600, "token_type": "Bearer",
        })))
        .mount(&google)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let adc = dir.path().join("adc.json");
    std::fs::write(
        &adc,
        json!({
            "type": "authorized_user", "client_id": "id", "client_secret": "secret",
            "refresh_token": "refresh", "token_uri": format!("{}/token", google.uri()),
            "quota_project_id": "adc-project",
        })
        .to_string(),
    )
    .unwrap();
    claude_turn(&adc).await;
    gemini_turn(&adc, "google-vertex").await;
    gemini_turn(&adc, "custom-vertex").await;
}

async fn claude_turn(adc: &std::path::Path) {
    let vertex = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(
            "/v1/projects/my-project/locations/global/publishers/anthropic/models/claude-sonnet-4-6:streamRawPredict",
        ))
        .and(header("authorization", "Bearer ya29.vertex"))
        .respond_with(reply())
        .expect(1)
        .mount(&vertex)
        .await;
    let _guard = EnvVarGuard::set(&[
        ("GOOGLE_APPLICATION_CREDENTIALS", adc.as_os_str()),
        (
            "ANTHROPIC_VERTEX_PROJECT_ID",
            std::ffi::OsStr::new("my-project"),
        ),
        ("GOOGLE_CLOUD_LOCATION", std::ffi::OsStr::new("global")),
    ]);

    let base_url = vertex.uri();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("anthropic-vertex")
                .unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "anthropic-vertex".to_string();
            config.model_provider = provider;
            config.model = Some("claude-sonnet-4-6".to_string());
            config.model_catalog = None;
        })
        .build(&vertex)
        .await
        .unwrap();
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{event:?}")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
    let requests = vertex.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        (body.get("model"), body["anthropic_version"].as_str()),
        (None, Some("vertex-2023-10-16"))
    );
    assert!(requests[0].headers.get("x-api-key").is_none());
    assert_eq!(
        (body["thinking"].clone(), body["output_config"].clone()),
        (
            json!({ "type": "adaptive", "display": "summarized" }),
            json!({ "effort": "high" })
        )
    );
}

async fn gemini_turn(adc: &std::path::Path, provider_id: &'static str) {
    let vertex = MockServer::start().await;
    let mock = Mock::given(method("POST"))
        .and(path(
            "/v1/projects/my-project/locations/us-central1/publishers/google/models/gemini-3.6-flash:streamGenerateContent",
        ));
    let mock = if provider_id == "google-vertex" {
        mock.and(header("authorization", "Bearer ya29.vertex"))
            .and(header("x-goog-user-project", "configured-project"))
    } else {
        mock.and(header("x-goog-api-key", "vertex-test-key"))
    };
    mock
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!(
                    "data: {}\r\n\r\n",
                    json!({ "candidates": [{ "content": { "parts": [{ "text": "Hello" }] }, "finishReason": "STOP" }] })
                )),
        )
        .expect(1)
        .mount(&vertex)
        .await;
    let _guard = EnvVarGuard::set(&[
        ("GOOGLE_APPLICATION_CREDENTIALS", adc.as_os_str()),
        ("GOOGLE_CLOUD_PROJECT", std::ffi::OsStr::new("my-project")),
        ("GOOGLE_CLOUD_LOCATION", std::ffi::OsStr::new("us-central1")),
    ]);

    let base_url = vertex.uri();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("google-vertex")
                .unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            provider.id = provider_id.to_string();
            provider.http_headers = Some(std::collections::HashMap::from([(
                "x-goog-user-project".to_string(),
                "configured-project".to_string().into(),
            )]));
            config.model_provider_id = provider_id.to_string();
            config.model_provider = provider;
            config.model = Some("gemini-3.6-flash".to_string());
            config.model_catalog = None;
            if provider_id == "custom-vertex" {
                let mut model = codex_models_manager::bundled_anthropic_models_response()
                    .unwrap()
                    .models
                    .remove(0);
                model.slug = "gemini-3.6-flash".to_string();
                model.wire_api = Some("google-vertex".to_string());
                config.model_catalog = Some(ModelsResponse {
                    models: vec![model],
                });
                ProfileStore::new(&config.codex_home)
                    .upsert(
                        "custom-vertex:default",
                        ProfileCredential::ApiKey {
                            provider: provider_id.to_string(),
                            key: "vertex-test-key".to_string(),
                            email: None,
                            display_name: None,
                            metadata: Default::default(),
                        },
                    )
                    .unwrap();
            }
        })
        .build(&vertex)
        .await
        .unwrap();
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{event:?}")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
}
