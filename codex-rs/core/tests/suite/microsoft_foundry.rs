#![allow(clippy::unwrap_used)]
//! Microsoft Foundry turns through JT's production client against a local server standing in
//! for the user's resource: each deployment at its own API (Responses and Chat Completions
//! under `/openai/v1`, Claude's Messages under `/anthropic`), with the key in Azure's header,
//! or for Entra ID a token from a stand-in Azure CLI.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const ENTRA_ID_KEY: &str = "__entra_id_dynamic__";

fn chat_reply() -> ResponseTemplate {
    let chunks = [
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hello" } }] }),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 1 } }),
    ];
    let mut body: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

fn claude_reply() -> ResponseTemplate {
    let frames = [
        json!({ "type": "message_start", "message": { "id": "m1", "model": "claude-fable-5", "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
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

/// A turn on `deployment` with a Foundry credential holding `key`; returns the request the
/// resource received.
async fn foundry_turn(
    resource: &MockServer,
    key: &str,
    metadata: BTreeMap<String, String>,
    deployment: &str,
) -> wiremock::Request {
    let key = key.to_string();
    let deployment = deployment.to_string();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("microsoft-foundry")
                .unwrap();
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "microsoft-foundry".to_string();
            config.model_provider = provider;
            config.model = Some(deployment);
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "microsoft-foundry:default",
                    ProfileCredential::ApiKey {
                        provider: "microsoft-foundry".to_string(),
                        key,
                        email: None,
                        display_name: None,
                        metadata,
                    },
                )
                .unwrap();
        })
        .build(resource)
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
    let requests = resource.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1, "{requests:?}");
    requests.into_iter().next().unwrap()
}

fn metadata(resource: &MockServer, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    let deployments = json!([
        { "name": "prod-gpt", "modelName": "gpt-5.4" },
        { "name": "llama", "modelName": "Llama-4-Maverick" },
        { "name": "team-claude", "modelName": "claude-fable-5" },
    ]);
    let mut metadata: BTreeMap<String, String> = [
        ("endpoint".to_string(), resource.uri()),
        ("deployments".to_string(), deployments.to_string()),
        ("modelId".to_string(), "prod-gpt".to_string()),
    ]
    .into();
    for (name, value) in extra {
        metadata.insert(name.to_string(), value.to_string());
    }
    metadata
}

fn header<'a>(request: &'a wiremock::Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_foundry_deployment_is_called_through_its_api_with_the_key() {
    // Responses, without storing, the key in Azure's header.
    let resource = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/responses"))
        .respond_with(sse_response(sse(vec![
            ev_response_created("resp_1"),
            ev_assistant_message("msg_1", "Hello"),
            ev_completed("resp_1"),
        ])))
        .mount(&resource)
        .await;
    let request = foundry_turn(&resource, "azure-key", metadata(&resource, &[]), "prod-gpt").await;
    assert_eq!(
        (
            header(&request, "api-key"),
            header(&request, "authorization")
        ),
        (Some("azure-key"), None)
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        (
            body["model"].clone(),
            body["store"].clone(),
            body["reasoning"]["effort"].clone()
        ),
        (json!("prod-gpt"), json!(false), json!("medium"))
    );

    // Chat Completions.
    let resource = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(chat_reply())
        .mount(&resource)
        .await;
    let request = foundry_turn(&resource, "azure-key", metadata(&resource, &[]), "llama").await;
    assert_eq!(
        (
            header(&request, "api-key"),
            header(&request, "authorization")
        ),
        (Some("azure-key"), None)
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], json!("llama"));
    assert!(body.get("max_completion_tokens").is_none());

    // Claude's Messages API under `/anthropic`, as the Claude model the deployment names.
    let resource = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(claude_reply())
        .mount(&resource)
        .await;
    let request = foundry_turn(
        &resource,
        "azure-key",
        metadata(&resource, &[]),
        "team-claude",
    )
    .await;
    assert_eq!(
        (
            header(&request, "x-api-key"),
            header(&request, "authorization")
        ),
        (Some("azure-key"), None)
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], json!("team-claude"));
    assert_eq!(body["thinking"]["type"], json!("adaptive"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entra_id_connection_signs_with_the_azure_clis_token() {
    let dir = tempfile::tempdir().unwrap();
    let az = dir.path().join("az");
    // The token names the scope or resource az was asked for.
    std::fs::write(
        &az,
        "#!/bin/sh\ncase \"$*\" in *ai.azure.com*) t=claude-token;; *) t=openai-token;; esac\nprintf '{\"accessToken\":\"%s\",\"expires_on\":%s}' \"$t\" $(( $(date +%s) + 3600 ))\n",
    )
    .unwrap();
    std::fs::set_permissions(&az, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: no other test in this binary reads the variable.
    unsafe { std::env::set_var("CODEX_AZURE_CLI", &az) };

    let resource = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/responses"))
        .respond_with(sse_response(sse(vec![
            ev_response_created("resp_1"),
            ev_assistant_message("msg_1", "Hello"),
            ev_completed("resp_1"),
        ])))
        .mount(&resource)
        .await;
    let entra = [
        ("authMethod", "entra-id"),
        ("subscriptionId", "sub-core-test"),
    ];
    let openai = foundry_turn(
        &resource,
        ENTRA_ID_KEY,
        metadata(&resource, &entra),
        "prod-gpt",
    )
    .await;

    let claude_resource = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(claude_reply())
        .mount(&claude_resource)
        .await;
    let claude = foundry_turn(
        &claude_resource,
        ENTRA_ID_KEY,
        metadata(&claude_resource, &entra),
        "team-claude",
    )
    .await;
    unsafe { std::env::remove_var("CODEX_AZURE_CLI") };

    assert_eq!(
        (header(&openai, "authorization"), header(&openai, "api-key")),
        (Some("Bearer openai-token"), None)
    );
    assert_eq!(
        (
            header(&claude, "authorization"),
            header(&claude, "x-api-key")
        ),
        (Some("Bearer claude-token"), None)
    );
}
