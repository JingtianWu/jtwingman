#![allow(clippy::unwrap_used)]
//! A service that publishes its models (OpenRouter): a model only its live list names is
//! offered and answers, through JT's production client against a local HTTP server.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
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

fn reply() -> ResponseTemplate {
    let body: String = [
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hello" } }] }).to_string(),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        "[DONE]".to_string(),
    ]
    .iter()
    .map(|data| format!("data: {data}\n\n"))
    .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_only_the_live_list_names_answers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer sk-or-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [{
            "id": "acme/live-only",
            "name": "Live Only",
            "architecture": { "modality": "text->text" },
            "supported_parameters": [],
            "context_length": 64000,
        }] })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("authorization", "Bearer sk-or-test"))
        .respond_with(reply())
        .expect(1)
        .mount(&server)
        .await;
    let base_url = server.uri();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("openrouter").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "openrouter".to_string();
            config.model_provider = provider;
            config.model = Some("acme/live-only".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "openrouter:default",
                    ProfileCredential::ApiKey {
                        provider: "openrouter".to_string(),
                        key: "sk-or-test".to_string(),
                        email: None,
                        display_name: None,
                        metadata: Default::default(),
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
    let requests = server.received_requests().await.unwrap();
    let chat = requests
        .iter()
        .find(|request| request.url.path() == "/chat/completions")
        .unwrap();
    let body: Value = serde_json::from_slice(&chat.body).unwrap();
    assert_eq!(body["model"], json!("acme/live-only"));
    assert!(body.get("tools").is_none());
    assert!(body.get("tool_choice").is_none());
}
