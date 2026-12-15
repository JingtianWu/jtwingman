//! The provider in the settings reaches conversations and model lists while JT runs: a loaded
//! conversation nothing holds reloads on the new provider, a held one keeps running on its own,
//! a cold resume reads the settings as they are now, and a credential added for a provider with
//! a live list refreshes that list.

use std::time::Duration;

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_fake_rollout;
use app_test_support::create_mock_responses_server_repeating_assistant;
use codex_app_server_protocol::LocalThreadResumeParams as ThreadResumeParams;
use codex_app_server_protocol::LocalThreadResumeResponse as ThreadResumeResponse;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ModelListResponse;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadUnsubscribeParams;
use codex_app_server_protocol::UserInput;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// A second provider beside the mock one, on the same stand-in server.
fn two_providers(server_uri: &str) -> MockResponsesConfig {
    MockResponsesConfig::new(server_uri).with_extra_config(&format!(
        r#"[model_providers.other_provider]
name = "Other provider"
base_url = "{server_uri}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
"#
    ))
}

fn choose_provider(codex_home: &std::path::Path, provider: &str) -> Result<()> {
    let path = codex_home.join("config.toml");
    let config = std::fs::read_to_string(&path)?;
    std::fs::write(
        path,
        config.replace(
            "model_provider = \"mock_provider\"",
            &format!("model_provider = \"{provider}\""),
        ),
    )?;
    Ok(())
}

async fn resume(mcp: &mut TestAppServer, thread_id: &str) -> Result<ThreadResumeResponse> {
    let id = mcp
        .send_thread_resume_request(ThreadResumeParams {
            thread_id: thread_id.to_string(),
            ..Default::default()
        })
        .await?;
    timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await?
}

#[tokio::test]
async fn a_loaded_conversation_nothing_holds_reloads_on_the_chosen_provider() -> Result<()> {
    let server = create_mock_responses_server_repeating_assistant("Done").await;
    let codex_home = TempDir::new()?;
    two_providers(&server.uri()).write(codex_home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    let start_id = mcp
        .send_thread_start_request(ThreadStartParams::default())
        .await?;
    let ThreadStartResponse { thread, .. } =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(start_id)).await??;
    let turn_id = mcp
        .send_turn_start_request(TurnStartParams {
            thread_id: thread.id.clone(),
            client_user_message_id: None,
            input: vec![UserInput::Text {
                text: "hello".to_string(),
                text_elements: Vec::new(),
            }],
            ..Default::default()
        })
        .await?;
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_response_message(RequestId::Integer(turn_id)),
    )
    .await??;
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("turn/completed"),
    )
    .await??;

    choose_provider(codex_home.path(), "other_provider")?;
    // Still held by this client: it keeps running on its own provider.
    let held = resume(&mut mcp, &thread.id).await?;
    assert_eq!(held.model_provider, "mock_provider");

    let unsubscribe_id = mcp
        .send_thread_unsubscribe_request(ThreadUnsubscribeParams {
            thread_id: thread.id.clone(),
        })
        .await?;
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_response_message(RequestId::Integer(unsubscribe_id)),
    )
    .await??;
    let reloaded = resume(&mut mcp, &thread.id).await?;
    assert_eq!(
        (
            reloaded.thread.id.as_str(),
            reloaded.model_provider.as_str()
        ),
        (thread.id.as_str(), "other_provider")
    );
    Ok(())
}

#[tokio::test]
async fn a_cold_resume_reads_the_settings_as_they_are_now() -> Result<()> {
    let server = create_mock_responses_server_repeating_assistant("Done").await;
    let codex_home = TempDir::new()?;
    two_providers(&server.uri())
        .with_root_config("model_reasoning_effort = \"high\"")
        .write(codex_home.path())?;
    let thread_id = create_fake_rollout(
        codex_home.path(),
        "2025-01-05T12-00-00",
        "2025-01-05T12:00:00Z",
        "Saved user message",
        Some("mock_provider"),
        /*git_info*/ None,
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    // The settings change after JT started: the saved provider is no longer the current one,
    // so the conversation takes the current settings, effort included.
    choose_provider(codex_home.path(), "other_provider")?;
    let resumed = resume(&mut mcp, &thread_id).await?;
    assert_eq!(
        (resumed.model_provider.as_str(), resumed.reasoning_effort),
        (
            "other_provider",
            Some(codex_protocol::openai_models::ReasoningEffort::High)
        )
    );
    Ok(())
}

async fn gmi_models(mcp: &mut TestAppServer) -> Result<Vec<String>> {
    let id = mcp
        .send_request("model/list", Some(json!({ "provider": "gmi" })))
        .await?;
    let response: ModelListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    Ok(response.data.into_iter().map(|model| model.id).collect())
}

#[tokio::test]
async fn a_new_key_refreshes_its_providers_live_list() -> Result<()> {
    let server = create_mock_responses_server_repeating_assistant("Done").await;
    let gmi = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer gmi-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "public/model" }, { "id": "private/model" }],
        })))
        .with_priority(1)
        .mount(&gmi)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "public/model" }],
        })))
        .with_priority(2)
        .mount(&gmi)
        .await;
    let codex_home = TempDir::new()?;
    MockResponsesConfig::new(&server.uri())
        .with_extra_config(&format!(
            r#"[model_providers.gmi]
name = "GMI"
base_url = "{}/v1"
wire_api = "chat_completions"
"#,
            gmi.uri()
        ))
        .write(codex_home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized()
        .await?;
    let before = gmi_models(&mut mcp).await?;
    let id = mcp
        .send_request(
            "account/login/start",
            Some(json!({ "type": "apiKey", "provider": "gmi", "apiKey": "gmi-key" })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/updated"),
    )
    .await??;
    let after = gmi_models(&mut mcp).await?;
    assert!(!before.contains(&"private/model".to_string()), "{before:?}");
    assert!(after.contains(&"private/model".to_string()), "{after:?}");
    Ok(())
}
