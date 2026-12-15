#![allow(clippy::unwrap_used)]
//! A JT turn through the Gemini adapter: the request goes to the model's
//! `streamGenerateContent` with the key in Google's header, and the streamed parts come back as
//! the reply, through JT's production client against a local server standing in for Gemini.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::TestCodex;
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
use wiremock::matchers::query_param;

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let body: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\r\n\r\n"))
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gemini_turn_streams_thoughts_and_text_back() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/gemini-3.6-flash:streamGenerateContent"))
        .and(query_param("alt", "sse"))
        .and(header("x-goog-api-key", "AIza-test"))
        .respond_with(sse(&[
            json!({ "candidates": [{ "content": { "parts": [{ "thought": true, "text": "plan" }] } }] }),
            json!({ "candidates": [{ "content": { "parts": [{ "text": "Hel" }] } }] }),
            json!({ "candidates": [{ "content": { "parts": [{ "text": "lo" }] }, "finishReason": "STOP" }],
                    "usageMetadata": { "promptTokenCount": 10, "candidatesTokenCount": 2 } }),
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let codex = gemini_codex(&server).await;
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

    let requests = server.received_requests().await.unwrap_or_default();
    // The model list is asked first; the turn is the request to the model.
    let turn = requests
        .iter()
        .find(|request| request.url.path().ends_with(":streamGenerateContent"))
        .unwrap();
    let body: Value = serde_json::from_slice(&turn.body).unwrap();
    // The model's default level (`medium`) goes out as Gemini 3's thinking level.
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({ "includeThoughts": true, "thinkingLevel": "MEDIUM" })
    );
    assert!(body["systemInstruction"]["parts"][0]["text"].is_string());
    let contents = body["contents"].as_array().unwrap();
    assert_eq!(contents.last().unwrap()["role"], json!("user"));
    let tools = &body["tools"][0]["functionDeclarations"];
    assert!(tools.as_array().is_some_and(|tools| !tools.is_empty()));
}

async fn gemini_codex(server: &MockServer) -> TestCodex {
    let base_url = format!("{}/v1beta", server.uri());
    test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("google").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "google".to_string();
            config.model_provider = provider;
            config.model = Some("gemini-3.6-flash".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "google:default",
                    ProfileCredential::ApiKey {
                        provider: "google".to_string(),
                        key: "AIza-test".to_string(),
                        email: None,
                        display_name: None,
                        metadata: Default::default(),
                    },
                )
                .unwrap();
        })
        .build(server)
        .await
        .unwrap()
}

#[test_case::test_case("STOP", true)]
#[test_case::test_case("MAX_TOKENS", false)]
#[test_case::test_case("SAFETY", false)]
#[test_case::test_case("STREAM_ERROR", false)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gemini_only_records_successful_calls_with_their_final_signature(
    reason: &str,
    succeeds: bool,
) {
    let server = MockServer::start().await;
    let mut chunks = vec![
        json!({ "candidates": [{ "content": { "parts": [
            { "functionCall": { "id": "c1", "name": "no_such_tool", "args": {} } }
        ] } }] }),
        json!({ "candidates": [{ "content": { "parts": [{ "thoughtSignature": "c2ln" }] }, "finishReason": if reason == "STREAM_ERROR" { "STOP" } else { reason } }] }),
    ];
    if reason == "STREAM_ERROR" {
        chunks.push(json!({ "error": { "message": "stream failed" } }));
    }
    Mock::given(method("POST"))
        .and(path(
            "/v1beta/models/gemini-3.6-flash:streamGenerateContent",
        ))
        .respond_with(sse(&chunks))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/gemini-3.6-flash:streamGenerateContent"))
        .respond_with(sse(&[json!({ "candidates": [{ "content": { "parts": [{ "text": "Done" }] }, "finishReason": "STOP" }] })]))
        .expect(if succeeds { 1 } else { 0 })
        .mount(&server)
        .await;
    let codex = gemini_codex(&server).await;
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "use the tool".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    codex.codex.ensure_rollout_materialized().await;
    codex.codex.flush_rollout().await.unwrap();
    let rollout =
        std::fs::read_to_string(codex.session_configured.rollout_path.as_ref().unwrap()).unwrap();
    let calls: Vec<Value> = rollout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "entry" && line["payload"]["body"]["type"] == "tool_call")
        .collect();
    assert_eq!(calls.len(), usize::from(succeeds));
    if succeeds {
        assert_eq!(
            calls[0]["payload"]["body"]["thought_signature"],
            json!({ "kind": "thought_signature", "data": "c2ln" })
        );
    }
}
