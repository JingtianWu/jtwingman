//! A JT turn through the Anthropic Messages adapter, against a local Messages server.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::ANTHROPIC_PROVIDER_ID;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::skip_if_no_network;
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

const MODEL: &str = "claude-sonnet-5-5";
const API_KEY: &str = "sk-ant-test";

fn sse(frames: Vec<Value>) -> String {
    frames
        .into_iter()
        .map(|frame| {
            let event = frame["type"].as_str().unwrap_or_default().to_string();
            format!("event: {event}\ndata: {frame}\n\n")
        })
        .collect()
}

fn message_start(id: &str) -> Value {
    json!({
        "type": "message_start",
        "message": { "id": id, "model": MODEL, "usage": { "input_tokens": 10, "output_tokens": 0 } },
    })
}

fn message_end(stop_reason: &str) -> [Value; 2] {
    [
        json!({ "type": "message_delta", "delta": { "stop_reason": stop_reason }, "usage": { "output_tokens": 5 } }),
        json!({ "type": "message_stop" }),
    ]
}

fn thinking_block(index: u64, text: &str, signature: &str) -> [Value; 4] {
    [
        json!({ "type": "content_block_start", "index": index, "content_block": { "type": "thinking", "thinking": "" } }),
        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "thinking_delta", "thinking": text } }),
        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "signature_delta", "signature": signature } }),
        json!({ "type": "content_block_stop", "index": index }),
    ]
}

fn text_block(index: u64, text: &str) -> [Value; 3] {
    [
        json!({ "type": "content_block_start", "index": index, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "content_block_stop", "index": index }),
    ]
}

fn reply(frames: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(sse(frames))
}

async fn anthropic_codex(server: &MockServer) -> TestCodex {
    let base_url = server.uri();
    test_codex()
        .with_config(move |config| {
            config.model_provider_id = ANTHROPIC_PROVIDER_ID.to_string();
            config.model_provider = ModelProviderInfo {
                base_url: Some(base_url),
                http_headers: Some(std::collections::HashMap::from([(
                    "x-jt-gateway".to_string(),
                    "test-route".to_string().into(),
                )])),
                query_params: Some(std::collections::HashMap::from([(
                    "api-version".to_string(),
                    "test-version".to_string().into(),
                )])),
                request_max_retries: Some(0),
                stream_max_retries: Some(0),
                ..ModelProviderInfo::create_anthropic_provider()
            };
            config.model = Some(MODEL.to_string());
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "anthropic:default",
                    ProfileCredential::ApiKey {
                        provider: "anthropic".to_string(),
                        key: API_KEY.to_string(),
                        email: None,
                        display_name: None,
                        metadata: Default::default(),
                    },
                )
                .expect("store the key");
        })
        .build(server)
        .await
        .expect("build codex")
}

async fn submit(codex: &TestCodex, text: &str) {
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: text.to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .expect("submit");
}

async fn request_bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).expect("json body"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn billing_rejection_uses_another_anthropic_profile() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    let codex = anthropic_codex(&server).await;
    let store = ProfileStore::new(&codex.config.codex_home);
    store
        .upsert(
            "anthropic:second",
            ProfileCredential::ApiKey {
                provider: "anthropic".to_string(),
                key: "sk-ant-good".to_string(),
                email: None,
                display_name: None,
                metadata: Default::default(),
            },
        )
        .expect("store second key");
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", API_KEY))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "type": "error",
            "error": {"type": "invalid_request_error", "message": "Your credit balance is too low to access the Anthropic API."}
        })))
        .expect(1)
        .mount(&server).await;
    let mut frames = vec![message_start("msg_good")];
    frames.extend(text_block(0, "Hello"));
    frames.extend(message_end("end_turn"));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "sk-ant-good"))
        .respond_with(reply(frames))
        .expect(1)
        .mount(&server)
        .await;
    submit(&codex, "hello").await;
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)), "{event:?}");
    let profiles = store.load().expect("profiles");
    assert_eq!(
        profiles.usage_stats["anthropic:default"].disabled_reason,
        Some(codex_login::profiles::FailureReason::Billing)
    );
    assert_eq!(
        profiles.last_good.get("anthropic").map(String::as_str),
        Some("anthropic:second")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_streams_claude_s_reply() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    let mut frames = vec![message_start("msg_1")];
    frames.extend(thinking_block(0, "Consider the greeting.", "sig_1"));
    frames.extend(text_block(1, "Hello from Claude."));
    frames.extend(message_end("end_turn"));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", API_KEY))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(reply(frames))
        .expect(1)
        .mount(&server)
        .await;

    let codex = anthropic_codex(&server).await;
    submit(&codex, "say hello").await;
    let EventMsg::TurnComplete(completed) = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await
    else {
        unreachable!("predicate guarantees a turn complete event");
    };
    assert_eq!(completed.error, None);
    assert_eq!(
        completed.last_agent_message.as_deref(),
        Some("Hello from Claude.")
    );

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        (
            requests[0]
                .headers
                .get("x-jt-gateway")
                .and_then(|value| value.to_str().ok()),
            requests[0].url.query(),
        ),
        (Some("test-route"), Some("api-version=test-version")),
    );

    let bodies = request_bodies(&server).await;
    let body = &bodies[0];
    assert_eq!(body["model"], json!(MODEL));
    assert_eq!(body["stream"], json!(true));
    assert!(
        body["system"][0]["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    let last_user = body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .expect("a message");
    assert_eq!(last_user["role"], json!("user"));
    assert!(last_user.to_string().contains("say hello"));
    assert!(
        body["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_round_trip_replays_signed_thinking() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    let mut first = vec![message_start("msg_1")];
    first.extend(thinking_block(0, "Call the tool.", "sig_tool"));
    first.extend([
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "no_such_tool", "input": {} } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"x\":1}" } }),
        json!({ "type": "content_block_stop", "index": 1 }),
    ]);
    first.extend(message_end("tool_use"));
    let mut second = vec![message_start("msg_2")];
    second.extend(text_block(0, "Done."));
    second.extend(message_end("end_turn"));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(reply(first))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(reply(second))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let codex = anthropic_codex(&server).await;
    submit(&codex, "use the tool").await;
    let EventMsg::TurnComplete(completed) = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await
    else {
        unreachable!("predicate guarantees a turn complete event");
    };
    assert_eq!(completed.error, None);
    assert_eq!(completed.last_agent_message.as_deref(), Some("Done."));

    let bodies = request_bodies(&server).await;
    assert_eq!(bodies.len(), 2);
    let messages = bodies[1]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let assistant = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "assistant")
        .expect("the tool turn");
    assert_eq!(
        assistant["content"],
        json!([
            { "type": "thinking", "thinking": "Call the tool.", "signature": "sig_tool" },
            { "type": "tool_use", "id": "toolu_1", "name": "no_such_tool", "input": { "x": 1 } },
        ])
    );
    let result = messages.last().expect("the tool result");
    assert_eq!(result["role"], json!("user"));
    assert_eq!(result["content"][0]["type"], json!("tool_result"));
    assert_eq!(result["content"][0]["tool_use_id"], json!("toolu_1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_usage_record_names_claude() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    let mut frames = vec![message_start("msg_usage")];
    frames.extend(text_block(0, "Counted."));
    frames.extend(message_end("end_turn"));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(reply(frames))
        .mount(&server)
        .await;

    let codex = anthropic_codex(&server).await;
    submit(&codex, "count").await;
    wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    let rollout_path = codex
        .session_configured
        .rollout_path
        .clone()
        .expect("rollout path");
    codex.codex.ensure_rollout_materialized().await;
    codex.codex.flush_rollout().await.expect("flush rollout");
    let rollout = std::fs::read_to_string(&rollout_path).expect("rollout");
    let record = rollout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| line["type"] == "token_usage_record")
        .expect("a usage record");
    assert_eq!(record["payload"]["provider"], json!(ANTHROPIC_PROVIDER_ID));
    assert_eq!(record["payload"]["api"], json!("anthropic-messages"));
    assert_eq!(record["payload"]["model"], json!(MODEL));
    assert_eq!(record["payload"]["response_id"], json!("msg_usage"));
    assert_eq!(record["payload"]["usage"]["output_tokens"], json!(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_credential_asks_for_one_in_settings() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    let codex = anthropic_codex(&server).await;
    ProfileStore::new(&codex.config.codex_home)
        .remove("anthropic:default")
        .expect("remove credential");
    submit(&codex, "hello").await;
    let EventMsg::Error(error) =
        wait_for_event(&codex.codex, |event| matches!(event, EventMsg::Error(_))).await
    else {
        unreachable!("predicate guarantees an error event");
    };
    assert_eq!(
        error.message,
        "No credential for the `anthropic` provider: add one in Settings."
    );
    assert!(
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty()
    );
}
