#![allow(clippy::unwrap_used)]
//! A saved sign-in JT no longer uses is never sent, and its turn ends with what to add instead.
//! Claude takes an API key and JT's own identity.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::ANTHROPIC_PROVIDER_ID;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;

fn reply() -> ResponseTemplate {
    let frames = [
        json!({ "type": "message_start", "message": { "id": "m1", "model": "claude-sonnet-5-5", "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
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

fn subscription_token() -> ProfileCredential {
    ProfileCredential::Token {
        provider: "anthropic".to_string(),
        token: format!("sk-ant-oat01-{}", "a".repeat(80)),
        expires: None,
        email: None,
        display_name: None,
    }
}

fn api_key(key: &str) -> ProfileCredential {
    ProfileCredential::ApiKey {
        provider: "anthropic".to_string(),
        key: key.to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    }
}

/// One turn with `credentials` saved; its reply, or its error, and the requests it made.
async fn turn(
    provider: &str,
    credentials: Vec<ProfileCredential>,
) -> (Result<String, String>, Vec<wiremock::Request>) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply())
        .mount(&server)
        .await;
    let base_url = server.uri();
    let provider = provider.to_string();
    let built = test_codex()
        .with_config(move |config| {
            let mut info = config.model_providers[&provider].clone();
            // A provider JT no longer serves has no base URL of its own.
            if info.base_url.is_some() {
                info.base_url = Some(base_url);
            }
            config.model = Some(
                match provider.as_str() {
                    "radius" => "balanced",
                    "xai" => "grok-4.7",
                    _ => "claude-sonnet-5-5",
                }
                .to_string(),
            );
            config.model_provider = info;
            config.model_provider_id = provider;
            let store = ProfileStore::new(&config.codex_home);
            for (index, credential) in credentials.into_iter().enumerate() {
                let id = format!("{}:{index}", credential.provider());
                store.upsert(&id, credential).unwrap();
            }
        })
        .build(&server)
        .await;
    let codex = match built {
        Ok(codex) => codex,
        Err(error) => return (Err(error.to_string()), Vec::new()),
    };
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
    let outcome = match event {
        EventMsg::Error(error) => {
            // The turn ends after its one error.
            wait_for_event(&codex.codex, |event| {
                matches!(event, EventMsg::TurnComplete(_))
            })
            .await;
            Err(error.message)
        }
        EventMsg::TurnComplete(completed) => Ok(completed.last_agent_message.unwrap_or_default()),
        event => panic!("{event:?}"),
    };
    let requests = server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.method.as_str() == "POST")
        .collect();
    (outcome, requests)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_anthropic_key_is_sent_as_jt_even_beside_a_saved_subscription_token() {
    let (outcome, requests) = turn(
        ANTHROPIC_PROVIDER_ID,
        vec![subscription_token(), api_key("sk-ant-api03-made-up")],
    )
    .await;
    assert_eq!(outcome, Ok("Hello".to_string()));
    let header = |name: &str| {
        requests[0]
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    assert_eq!(
        (
            requests.len(),
            header("x-api-key"),
            header("authorization"),
            header("x-app")
        ),
        (1, Some("sk-ant-api03-made-up".to_string()), None, None)
    );
    let sent = format!(
        "{:?} {}",
        requests[0].headers,
        String::from_utf8_lossy(&requests[0].body)
    );
    for claim in [
        "claude-cli",
        "claude-code-",
        "You are Claude Code",
        "x-anthropic-billing",
    ] {
        assert!(!sent.contains(claim), "{claim}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_subscription_token_alone_asks_for_an_api_key() {
    let pasted_as_key = api_key(&format!("sk-ant-oat01-{}", "b".repeat(80)));
    for credential in [subscription_token(), pasted_as_key] {
        let (outcome, requests) = turn(ANTHROPIC_PROVIDER_ID, vec![credential]).await;
        let message = outcome.unwrap_err();
        assert!(message.contains("Add an Anthropic API key"), "{message}");
        assert_eq!(requests.len(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_account_sign_in_asks_for_an_api_key() {
    for (provider, expected) in [
        ("github-copilot", "Choose another provider"),
        ("minimax-portal", "Choose MiniMax in Settings"),
        // Radius lists its models only to a key, so the conversation does not open.
        ("radius", "Add or check the provider's API key in Settings"),
        ("xai", "Add an API key for xAI"),
    ] {
        let sign_in = ProfileCredential::OAuth {
            provider: provider.to_string(),
            access: "made-up-access".to_string(),
            refresh: "made-up-refresh".to_string(),
            expires: 8_640_000_000_000_000,
            email: None,
            display_name: None,
            metadata: Default::default(),
        };
        let (outcome, requests) = turn(provider, vec![sign_in]).await;
        let message = outcome.unwrap_err();
        assert!(message.contains(expected), "{provider}: {message}");
        assert_eq!(requests.len(), 0);
    }
}
