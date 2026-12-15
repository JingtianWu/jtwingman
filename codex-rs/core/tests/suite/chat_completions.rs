#![allow(clippy::unwrap_used)]
//! Chat Completions providers through JT's production client, against a local HTTP server.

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

fn reply_stream() -> String {
    [
        json!({ "id": "c1", "model": "deepseek-v4-flash", "choices": [{ "index": 0, "delta": { "role": "assistant", "reasoning_content": "Consider the greeting." } }] }).to_string(),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "content": "Hello" } }] }).to_string(),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        json!({ "id": "c1", "choices": [], "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 } }).to_string(),
        "[DONE]".to_string(),
    ]
    .into_iter()
    .map(|data| format!("data: {data}\n\n"))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_completions_provider_answers_and_replays_its_reasoning() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("authorization", "Bearer local-test-key"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply_stream()),
        )
        .expect(2)
        .mount(&server)
        .await;
    let codex = completions_codex(&server).await;
    for message in ["hello", "continue"] {
        submit_and_complete(&codex, message).await;
    }

    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<Value> = requests
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    for body in &bodies {
        assert_eq!(
            (&body["model"], &body["stream"], &body["reasoning_effort"]),
            (&json!("deepseek-v4-flash"), &json!(true), &json!("high"))
        );
        // DeepSeek's own wrapper switches V4 thinking on at the level's effort.
        assert_eq!(body["thinking"], json!({ "type": "enabled" }));
        assert_eq!(body["messages"][0]["role"], json!("system"));
        assert!(
            body["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
        );
    }
    // The second request replays the first answer with its reasoning.
    let replayed = bodies[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .cloned();
    assert_eq!(
        replayed,
        Some(json!({
            "role": "assistant",
            "content": "Hello",
            "reasoning_content": "Consider the greeting.",
        }))
    );
}

async fn completions_codex(server: &MockServer) -> TestCodex {
    let base_url = server.uri();
    test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("deepseek").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "deepseek".to_string();
            config.model_provider = provider;
            config.model = Some("deepseek-v4-flash".to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "deepseek:default",
                    ProfileCredential::ApiKey {
                        provider: "deepseek".to_string(),
                        key: "local-test-key".to_string(),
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

async fn submit_and_complete(codex: &TestCodex, message: &str) {
    submit_and_answer(codex, message, "Hello").await;
}

async fn submit_and_answer(codex: &TestCodex, message: &str, answer: &str) {
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: message.to_string(),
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
    assert_eq!(completed.last_agent_message.as_deref(), Some(answer));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_after_a_discarded_tool_call_is_recorded() {
    let server = MockServer::start().await;
    let body = format!(
        "data: {}\n\n{}",
        json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{ "index": 0, "id": "discarded", "function": { "name": "no_such_tool", "arguments": "{}" } }] } }] }),
        reply_stream(),
    );
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(2)
        .mount(&server)
        .await;
    let codex = completions_codex(&server).await;
    submit_and_complete(&codex, "hello").await;
    submit_and_complete(&codex, "continue").await;
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let replayed = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == json!("assistant"))
        .cloned();
    assert_eq!(
        replayed,
        Some(json!({
            "role": "assistant",
            "content": "Hello",
            "reasoning_content": "Consider the greeting.",
        }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_calls_encrypted_reasoning_is_saved_with_it() {
    let server = MockServer::start().await;
    let detail = json!({ "type": "reasoning.encrypted", "id": "call_1", "data": "opaque" });
    let body = [
        json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{ "index": 0, "id": "call_1", "function": { "name": "no_such_tool", "arguments": "{}" } }], "reasoning_details": [&detail] } }] }),
        json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
    ].into_iter().map(|frame| format!("data: {frame}\n\n")).collect::<String>() + "data: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let codex = completions_codex(&server).await;
    submit_and_complete(&codex, "use the tool").await;
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let replayed = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap();
    // Only OpenRouter-format routes take `reasoning_details` back; DeepSeek's replay contract is
    // `reasoning_content`.
    assert_eq!(replayed.get("reasoning_details"), None);
    // DeepSeek's replay policy keeps tool-call ids to letters and digits, results included.
    let tool_message = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap();
    assert_eq!(
        (
            &replayed["tool_calls"][0]["id"],
            &tool_message["tool_call_id"]
        ),
        (&json!("call1"), &json!("call1"))
    );
    codex.codex.ensure_rollout_materialized().await;
    codex.codex.flush_rollout().await.unwrap();
    let rollout =
        std::fs::read_to_string(codex.session_configured.rollout_path.as_ref().unwrap()).unwrap();
    let stored_call = rollout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| line["type"] == "entry" && line["payload"]["body"]["type"] == "tool_call")
        .unwrap();
    assert_eq!(
        stored_call["payload"]["body"]["thought_signature"],
        json!({ "kind": "thought_signature", "data": detail.to_string() })
    );
}

#[test_case::test_case("vllm")]
#[test_case::test_case("sglang")]
#[test_case::test_case("llama-cpp")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_self_hosted_server_without_a_key_lists_its_models_and_answers(
    provider_id: &'static str,
) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({ "data": [{ "id": "local-llama", "max_model_len": 32768 }] }),
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let base_url = if provider_id == "llama-cpp" {
        server.uri()
    } else {
        format!("{}/v1", server.uri())
    };
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove(provider_id).unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = provider_id.to_string();
            config.model_provider = provider;
            config.model = Some("local-llama".to_string());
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
    assert_eq!(completed.error, None);
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
    let requests = server.received_requests().await.unwrap();
    let chat = requests
        .iter()
        .find(|request| request.url.path() == "/v1/chat/completions")
        .expect("a chat request");
    assert_eq!(chat.headers.get("authorization"), None);
    let body: Value = serde_json::from_slice(&chat.body).unwrap();
    assert_eq!(body["model"], json!("local-llama"));
    if provider_id == "llama-cpp" {
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false)
        );
    }
}

#[test_case::test_case("")]
#[test_case::test_case("/v1")]
#[test_case::test_case("/api/v1")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lm_studio_loads_the_model_and_the_request_names_the_instance(api_path: &str) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "models": [{
            "type": "llm",
            "key": "qwen/qwen3",
            "display_name": "Qwen 3",
            "max_context_length": 32768,
            "loaded_instances": [],
        }] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/models/load"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "status": "loaded", "instance_id": "qwen-1" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let base_url = format!("{}{api_path}", server.uri());
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("lmstudio").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "lmstudio".to_string();
            config.model_provider = provider;
            config.model = Some("qwen/qwen3".to_string());
            config.model_catalog = None;
        })
        .build(&server)
        .await
        .unwrap();
    submit_and_complete(&codex, "hello").await;
    let requests = server.received_requests().await.unwrap();
    let load = requests
        .iter()
        .find(|request| request.url.path() == "/api/v1/models/load")
        .expect("a load request");
    assert_eq!(
        serde_json::from_slice::<Value>(&load.body).unwrap(),
        json!({ "model": "qwen/qwen3", "context_length": 32768 })
    );
    let chat = requests
        .iter()
        .find(|request| request.url.path() == "/v1/chat/completions")
        .expect("a chat request");
    let body: Value = serde_json::from_slice(&chat.body).unwrap();
    assert_eq!(
        (&body["model"], &body["stream_options"]),
        (&json!("qwen-1"), &json!({ "include_usage": true }))
    );
}

fn content_stream(chunks: &[&str]) -> String {
    chunks
        .iter()
        .map(|chunk| json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "content": chunk } }] }).to_string())
        .chain([
            json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
            "[DONE]".to_string(),
        ])
        .map(|data| format!("data: {data}\n\n"))
        .collect()
}

/// LM Studio's models may write a call as text; it still calls the tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lm_studio_runs_a_tool_call_written_as_text() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "models": [{
            "type": "llm",
            "key": "qwen/qwen3",
            "max_context_length": 32768,
            "loaded_instances": [{ "id": "qwen-1", "config": { "context_length": 32768 } }],
        }] })),
        )
        .mount(&server)
        .await;
    for (priority, chunks) in [
        (1, &["\n", "<function=wa", "it>\n</function>"][..]),
        (2, &["Done."]),
    ] {
        let mock = Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(content_stream(chunks)),
            )
            .with_priority(priority);
        let mock = if priority == 1 {
            mock.up_to_n_times(1)
        } else {
            mock
        };
        mock.mount(&server).await;
    }
    let base_url = server.uri();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None).remove("lmstudio").unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "lmstudio".to_string();
            config.model_provider = provider;
            config.model = Some("qwen/qwen3".to_string());
            config.model_catalog = None;
        })
        .build(&server)
        .await
        .unwrap();
    submit_and_answer(&codex, "wait for it", "Done.").await;
    let chats: Vec<Value> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == "/v1/chat/completions")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    let messages = chats[1]["messages"].as_array().unwrap();
    let calls: Vec<&Value> = messages
        .iter()
        .filter_map(|message| message["tool_calls"].as_array())
        .flatten()
        .map(|call| &call["function"]["name"])
        .collect();
    let tool_results = messages
        .iter()
        .filter(|message| message["role"] == json!("tool"))
        .count();
    assert_eq!(
        (chats.len(), calls, tool_results),
        (2, vec![&json!("wait")], 1)
    );
}
