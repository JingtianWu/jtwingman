#![allow(clippy::unwrap_used)]
//! Account sign-ins as request credentials, through JT's production client against a local
//! HTTP server.

use codex_core::TurnInputRequest;
use codex_login::profiles::OAuthMetadata;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_login::profiles::now_ms;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::TestCodex;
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

fn reply_stream() -> String {
    [
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hello" } }] }).to_string(),
        json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        "[DONE]".to_string(),
    ]
    .into_iter()
    .map(|data| format!("data: {data}\n\n"))
    .collect()
}

async fn signed_in_codex(server: &MockServer, expires: i64) -> TestCodex {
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
                    "deepseek:me@example.com",
                    ProfileCredential::OAuth {
                        provider: "deepseek".to_string(),
                        access: "signed-in-access".to_string(),
                        refresh: "signed-in-refresh".to_string(),
                        expires,
                        email: Some("me@example.com".to_string()),
                        display_name: None,
                        metadata: Box::new(OAuthMetadata::default()),
                    },
                )
                .unwrap();
        })
        .build(server)
        .await
        .unwrap()
}

async fn submit(codex: &TestCodex) -> EventMsg {
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_in_account_sends_its_access_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("authorization", "Bearer signed-in-access"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let codex = signed_in_codex(&server, now_ms() + 60 * 60 * 1000).await;
    let EventMsg::TurnComplete(completed) = submit(&codex).await else {
        panic!("the turn should complete")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_sign_in_jt_cannot_refresh_asks_to_sign_in_again_without_a_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let codex = signed_in_codex(&server, now_ms() - 1).await;
    let EventMsg::Error(error) = submit(&codex).await else {
        panic!("the turn should fail")
    };
    assert_eq!(error.codex_error_info, Some(CodexErrorInfo::Unauthorized));
    assert!(error.message.contains("Sign in again"), "{}", error.message);
    wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
}
