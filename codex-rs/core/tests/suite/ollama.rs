#![allow(clippy::unwrap_used)]
//! Ollama's native chat through JT's production client, against a local HTTP server.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::config_types::ModelProviderAuthInfo;
use codex_protocol::protocol::CodexErrorInfo;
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
use wiremock::matchers::body_json;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn records() -> String {
    [
        json!({ "model": "kimi-k3", "message": { "role": "assistant", "content": "", "thinking": "Consider." }, "done": false }),
        json!({ "model": "kimi-k3", "message": { "role": "assistant", "content": "Hello" }, "done": false }),
        json!({ "model": "kimi-k3", "message": { "role": "assistant", "content": "" }, "done": true, "done_reason": "stop", "prompt_eval_count": 12, "eval_count": 3 }),
    ]
    .iter()
    .map(|record| format!("{record}\n"))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ollama_cloud_answers_over_native_chat() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(header("authorization", "Bearer cloud-test-key"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/x-ndjson")
                .set_body_string(records()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let codex = ollama_codex(&server).await;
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
    assert_eq!(completed.error, None);
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        (
            &body["model"],
            &body["stream"],
            &body["options"],
            body.get("truncate"),
            &body["think"]
        ),
        (
            &json!("kimi-k3"),
            &json!(true),
            &json!({}),
            None,
            &json!(false)
        )
    );
    assert_eq!(body["messages"][0]["role"], json!("system"));
}

async fn ollama_codex(server: &MockServer) -> TestCodex {
    let base_url = server.uri();
    test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("ollama-cloud")
                .unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(1);
            config.model_provider_id = "ollama-cloud".to_string();
            config.model_provider = provider;
            config.model = Some("kimi-k3".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "ollama-cloud:default",
                    ProfileCredential::ApiKey {
                        provider: "ollama-cloud".to_string(),
                        key: "cloud-test-key".to_string(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ollama_context_overflow_is_not_retried() {
    for status in [400, 200] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("content-type", "application/x-ndjson")
                    .set_body_string("{\"error\":\"Ollama: context length exceeded\"}\n"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let codex = ollama_codex(&server).await;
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
        let EventMsg::Error(error) = event else {
            panic!("{event:?}")
        };
        assert_eq!(
            error.codex_error_info,
            Some(CodexErrorInfo::ContextWindowExceeded)
        );
        wait_for_event(&codex.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
    }
}

#[test_case::test_case(None; "anonymous")]
#[test_case::test_case(Some("local-command-key"); "command")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_ollama_lists_its_models_and_holds_the_chat_to_the_capped_context(
    command_key: Option<&'static str>,
) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "qwen3:8b" }, { "name": "nomic-embed-text" }],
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
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/x-ndjson")
                .set_body_string(records()),
        )
        .expect(1)
        .mount(&server)
        .await;
    // The OpenAI-compatible path a user may paste is dropped for the native API.
    let base_url = format!("{}/v1", server.uri());
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("ollama").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            provider.auth = command_key.map(|key| ModelProviderAuthInfo {
                command: "/bin/echo".to_string(),
                args: vec![key.into()],
                timeout_ms: std::num::NonZeroU64::new(5_000).unwrap(),
                refresh_interval_ms: 300_000,
                cwd: config.cwd.clone(),
            });
            config.model_provider_id = "ollama".to_string();
            config.model_provider = provider;
            config.model = Some("qwen3:8b".to_string());
            config.model_catalog = None;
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
        .find(|request| request.url.path() == "/api/chat")
        .expect("a chat request");
    let expected_auth = command_key.map(|key| format!("Bearer {key}"));
    for request in &requests {
        assert_eq!(
            request
                .headers
                .get("authorization")
                .map(|value| value.to_str().unwrap()),
            expected_auth.as_deref(),
            "{}",
            request.url.path()
        );
    }
    let body: Value = serde_json::from_slice(&chat.body).unwrap();
    assert_eq!(
        (
            &body["model"],
            &body["options"]["num_ctx"],
            &body["truncate"],
            &body["shift"],
        ),
        (
            &json!("qwen3:8b"),
            &json!(32768),
            &json!(false),
            &json!(false)
        )
    );
    assert_eq!(body["tools"].as_array().map(Vec::is_empty), Some(false));
}

fn content_records(content: &str) -> String {
    [
        json!({ "model": "kimi-k3", "message": { "role": "assistant", "content": content }, "done": false }),
        json!({ "model": "kimi-k3", "message": { "role": "assistant", "content": "" }, "done": true, "done_reason": "stop", "prompt_eval_count": 12, "eval_count": 3 }),
    ]
    .iter()
    .map(|record| format!("{record}\n"))
    .collect()
}

/// A model that writes its call as text, as some local models do, still calls the tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_written_as_text_runs() {
    let server = MockServer::start().await;
    // Code mode's `wait` with no cell: whatever it answers, the call gets a result.
    let call = "[tool:wait]{}";
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/x-ndjson")
                .set_body_string(content_records(call)),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/x-ndjson")
                .set_body_string(content_records("Planned.")),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let codex = ollama_codex(&server).await;
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "wait for it".to_string(),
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
    assert_eq!(completed.last_agent_message.as_deref(), Some("Planned."));
    let requests = server.received_requests().await.unwrap();
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let messages = second["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .unwrap();
    let result = messages
        .iter()
        .find(|message| message["role"] == json!("tool"))
        .unwrap();
    assert_eq!(
        (
            &assistant["content"],
            &assistant["tool_calls"][0]["function"]["name"],
            &result["tool_name"],
        ),
        (&json!(""), &json!("wait"), &json!("wait"))
    );
}
