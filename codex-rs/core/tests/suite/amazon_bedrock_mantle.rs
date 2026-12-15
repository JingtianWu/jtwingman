#![allow(clippy::unwrap_used)]
//! Amazon Bedrock Mantle turns through JT's production client against a local server standing
//! in for Mantle at a configured base URL: a listed model on Chat Completions with a Bedrock API
//! key, Claude on Messages signed with AWS access keys, and an OpenAI model on Responses.

use std::collections::BTreeMap;

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::openai_models::ReasoningEffort;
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
        json!({ "type": "message_start", "message": { "id": "m1", "model": "claude-sonnet-5", "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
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

/// A turn on `model` with a Mantle credential holding `key` and `metadata`; returns the
/// requests Mantle received.
async fn mantle_turn(
    mantle: &MockServer,
    key: &str,
    metadata: &[(&str, &str)],
    model: &str,
    effort: Option<ReasoningEffort>,
) -> Vec<wiremock::Request> {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "zai.glm-5" }, { "id": "anthropic.claude-sonnet-5" }],
        })))
        .mount(mantle)
        .await;
    let base_url = format!("{}/v1", mantle.uri());
    let key = key.to_string();
    let metadata: BTreeMap<String, String> = metadata
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let model = model.to_string();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("amazon-bedrock-mantle")
                .unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "amazon-bedrock-mantle".to_string();
            config.model_provider = provider;
            config.model = Some(model);
            config.model_reasoning_effort = effort;
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "amazon-bedrock-mantle:default",
                    ProfileCredential::ApiKey {
                        provider: "amazon-bedrock-mantle".to_string(),
                        key,
                        email: None,
                        display_name: None,
                        metadata,
                    },
                )
                .unwrap();
        })
        .build(mantle)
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
    mantle.received_requests().await.unwrap_or_default()
}

fn header<'a>(request: &'a wiremock::Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
}

fn turn<'a>(requests: &'a [wiremock::Request], suffix: &str) -> &'a wiremock::Request {
    requests
        .iter()
        .find(|request| request.method.as_str() == "POST" && request.url.path().ends_with(suffix))
        .unwrap_or_else(|| panic!("no {suffix} request in {requests:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mantle_routes_each_model_and_signs_with_a_key_or_aws_credentials() {
    // A listed model on Chat Completions, with a Bedrock API key as the bearer.
    let mantle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(chat_reply())
        .mount(&mantle)
        .await;
    let requests = mantle_turn(
        &mantle,
        "bedrock-api-key",
        &[("authMethod", "api-key"), ("region", "us-west-2")],
        "zai.glm-5",
        /*effort*/ None,
    )
    .await;
    let list = requests
        .iter()
        .find(|request| request.url.path() == "/v1/models")
        .unwrap();
    assert_eq!(
        header(list, "authorization"),
        Some("Bearer bedrock-api-key")
    );
    let chat = turn(&requests, "/v1/chat/completions");
    assert_eq!(
        header(chat, "authorization"),
        Some("Bearer bedrock-api-key")
    );
    let body: Value = serde_json::from_slice(&chat.body).unwrap();
    assert_eq!(body["model"], json!("zai.glm-5"));

    // Claude on Messages, signed with access keys for the `bedrock-mantle` service.
    let mantle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(claude_reply())
        .mount(&mantle)
        .await;
    let requests = mantle_turn(
        &mantle,
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        &[
            ("authMethod", "access-keys"),
            ("accessKeyId", "AKIDEXAMPLE"),
            ("region", "us-west-2"),
        ],
        "anthropic.claude-sonnet-5",
        /*effort*/ None,
    )
    .await;
    let claude = turn(&requests, "/anthropic/v1/messages");
    let authorization = header(claude, "authorization").unwrap_or_default();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/")
            && authorization.contains("/us-west-2/bedrock-mantle/aws4_request"),
        "{authorization}"
    );
    assert_eq!(header(claude, "x-api-key"), None);
    assert!(
        header(claude, "anthropic-beta")
            .is_some_and(|betas| betas.contains("fine-grained-tool-streaming-2025-05-14"))
    );
    assert!(
        claude
            .headers
            .keys()
            .all(|name| !name.as_str().contains('_'))
    );
    let body: Value = serde_json::from_slice(&claude.body).unwrap();
    assert_eq!(body["model"], json!("anthropic.claude-sonnet-5"));

    // An OpenAI model on Responses.
    let mantle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/responses"))
        .respond_with(sse_response(sse(vec![
            ev_response_created("resp_1"),
            ev_assistant_message("msg_1", "Hello"),
            ev_completed("resp_1"),
        ])))
        .mount(&mantle)
        .await;
    let requests = mantle_turn(
        &mantle,
        "bedrock-api-key",
        &[("authMethod", "api-key"), ("region", "us-west-2")],
        "openai.gpt-6-sol",
        /*effort*/ None,
    )
    .await;
    let responses = turn(&requests, "/openai/v1/responses");
    assert_eq!(
        header(responses, "authorization"),
        Some("Bearer bedrock-api-key")
    );
    let body: Value = serde_json::from_slice(&responses.body).unwrap();
    assert_eq!(body["model"], json!("openai.gpt-6-sol"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mantle_opus_4_7_disables_configured_thinking() {
    let mantle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(claude_reply())
        .mount(&mantle)
        .await;
    let requests = mantle_turn(
        &mantle,
        "bedrock-api-key",
        &[("authMethod", "api-key"), ("region", "us-west-2")],
        "anthropic.claude-opus-4-7",
        Some(ReasoningEffort::High),
    )
    .await;
    let body: Value = serde_json::from_slice(&turn(&requests, "/v1/messages").body).unwrap();
    assert_eq!(body["thinking"], json!({ "type": "disabled" }));
    assert_eq!(body.get("output_config"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mantle_sonnet_5_maps_disabled_thinking_to_low() {
    let mantle = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/anthropic/v1/messages"))
        .respond_with(claude_reply())
        .mount(&mantle)
        .await;
    let requests = mantle_turn(
        &mantle,
        "bedrock-api-key",
        &[("authMethod", "api-key"), ("region", "us-west-2")],
        "anthropic.claude-sonnet-5",
        Some(ReasoningEffort::None),
    )
    .await;
    let body: Value = serde_json::from_slice(&turn(&requests, "/v1/messages").body).unwrap();
    assert_eq!(body["thinking"]["type"], json!("adaptive"));
    assert_eq!(body["output_config"], json!({ "effort": "low" }));
}
