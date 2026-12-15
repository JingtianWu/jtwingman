#![allow(clippy::unwrap_used)]
//! A key that names its endpoint reaches it: a regional key (MiniMax's China key) and a
//! Cloudflare AI Gateway key with its account and gateway, through JT's production client
//! against a local HTTP server standing in for that endpoint.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn reply() -> ResponseTemplate {
    let frames = [
        json!({ "type": "message_start", "message": { "id": "m1", "model": "MiniMax-M2.7", "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_china_key_reaches_minimaxs_china_endpoint_with_a_bearer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/anthropic/v1/models"))
        .and(header("x-api-key", "sk-cn"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "MiniMax-M2.7" }],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .and(header("authorization", "Bearer sk-cn"))
        .respond_with(reply())
        .expect(1)
        .mount(&server)
        .await;
    let endpoint = format!("{}/anthropic", server.uri());
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("minimax").unwrap();
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "minimax".to_string();
            config.model_provider = provider;
            config.model = Some("MiniMax-M2.7".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "minimax:default",
                    ProfileCredential::ApiKey {
                        provider: "minimax".to_string(),
                        key: "sk-cn".to_string(),
                        email: None,
                        display_name: None,
                        metadata: [("baseUrl".to_string(), endpoint)].into_iter().collect(),
                    },
                )
                .unwrap();
        })
        .build(&server)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloudflare_key_reaches_its_gateway_with_the_anthropic_key_header() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/acc123/gw-1/anthropic/v1/messages"))
        .and(header("x-api-key", "cf-key"))
        .respond_with(reply())
        .expect(1)
        .mount(&server)
        .await;
    let gateway = format!("{}/v1/acc123/gw-1/anthropic", server.uri());
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("cloudflare-ai-gateway")
                .unwrap();
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "cloudflare-ai-gateway".to_string();
            config.model_provider = provider;
            config.model = Some("claude-sonnet-4-6".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "cloudflare-ai-gateway:default",
                    ProfileCredential::ApiKey {
                        provider: "cloudflare-ai-gateway".to_string(),
                        key: "cf-key".to_string(),
                        email: None,
                        display_name: None,
                        metadata: [
                            ("accountId".to_string(), "acc123".to_string()),
                            ("gatewayId".to_string(), "gw-1".to_string()),
                            ("baseUrl".to_string(), gateway),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .unwrap();
        })
        .build(&server)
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
