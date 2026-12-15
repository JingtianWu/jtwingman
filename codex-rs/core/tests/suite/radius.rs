#![allow(clippy::unwrap_used)]
//! Radius: its `/config` catalog lists the model and a turn streams Pi's own events back,
//! through JT's production client against a local HTTP server standing in for Radius.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn usage() -> serde_json::Value {
    json!({
        "input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 15,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
    })
}

fn reply() -> ResponseTemplate {
    let events = [
        json!({ "type": "start" }),
        json!({ "type": "text_start", "contentIndex": 0 }),
        json!({ "type": "text_delta", "contentIndex": 0, "delta": "Hel" }),
        json!({ "type": "text_delta", "contentIndex": 0, "delta": "lo" }),
        json!({ "type": "text_end", "contentIndex": 0, "content": "Hello", "contentSignature": "signed-text" }),
        json!({ "type": "done", "reason": "stop", "usage": usage() }),
    ];
    let body: String = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

#[test_case::test_case(ReasoningEffort::Max, "max"; "max")]
#[test_case::test_case(ReasoningEffort::XHigh, "xhigh"; "xhigh")]
#[test_case::test_case(ReasoningEffort::Minimal, "low"; "disabled_minimal")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_radius_model_from_its_catalog_answers_in_pis_events(
    effort: ReasoningEffort,
    expected_reasoning: &str,
) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/config"))
        .and(header("authorization", "Bearer rk-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "baseUrl": "https://gw.radius.test/v1",
            "models": [{
                "id": "balanced", "name": "Balanced", "reasoning": true, "input": ["text"],
                "contextWindow": 200000, "maxTokens": 32000,
                "thinkingLevelMap": { "minimal": null, "xhigh": "xhigh", "max": "max" },
                "cost": { "input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0 },
            }],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer rk-1"))
        .and(header("accept", "text/event-stream"))
        .and(body_partial_json(json!({
            "model": "balanced",
            "options": { "reasoning": expected_reasoning },
        })))
        .respond_with(reply())
        .expect(2)
        .mount(&server)
        .await;
    let base_url = format!("{}/v1", server.uri());
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("radius").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "radius".to_string();
            config.model_provider = provider;
            config.model = Some("balanced".to_string());
            config.model_reasoning_effort = Some(effort);
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "radius:default",
                    ProfileCredential::ApiKey {
                        provider: "radius".to_string(),
                        key: "rk-1".to_string(),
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
    for text in ["hello", "continue"] {
        codex
            .codex
            .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                text: text.to_string(),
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
    let requests = server.received_requests().await.unwrap();
    let body: serde_json::Value = requests
        .iter()
        .rfind(|request| request.method == "POST")
        .unwrap()
        .body_json()
        .unwrap();
    let assistant = body["context"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap();
    assert_eq!(
        assistant["content"],
        json!([{ "type": "text", "text": "Hello", "textSignature": "signed-text" }])
    );
}
