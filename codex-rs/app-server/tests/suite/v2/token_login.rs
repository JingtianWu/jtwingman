//! Pasted tokens over `account/login/start` `token`: the paste-token method every provider but
//! Anthropic offers.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_app_server_protocol::RequestId;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_login::profiles::now_ms;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

async fn server(codex_home: &Path) -> Result<TestAppServer> {
    std::fs::write(
        codex_home.join("config.toml"),
        r#"
model = "gpt-5.6-terra"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "danger-full-access"
[features]
shell_snapshot = false
[model_providers.mock_provider]
name = "Mock provider for test"
base_url = "http://127.0.0.1:0/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
"#,
    )?;
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await
}

async fn refused(mcp: &mut TestAppServer, login: serde_json::Value) -> Result<String> {
    let id = mcp.send_request("account/login/start", Some(login)).await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(RequestId::Integer(id)),
    )
    .await??;
    Ok(error.error.message)
}

#[tokio::test]
async fn tokens_are_kept_by_method_and_until_they_expire() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut mcp = server(codex_home.path()).await?;
    let id = mcp
        .send_request("modelProvider/list", Some(serde_json::json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let anthropic = list.data.iter().find(|provider| provider.id == "anthropic");
    assert_eq!(
        anthropic.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.kind))
                .collect::<Vec<_>>()
        }),
        Some(vec![("apiKey", ModelProviderConnectKind::ApiKey)])
    );

    // A Claude subscription token is refused however it is entered, and the user is told what to
    // add instead.
    let subscription = format!("sk-ant-oat01-{}", "a".repeat(80));
    for login in [
        serde_json::json!({ "type": "apiKey", "provider": "anthropic", "apiKey": subscription }),
        serde_json::json!({ "type": "token", "provider": "openrouter", "token": subscription }),
    ] {
        let message = refused(&mut mcp, login).await?;
        assert!(message.contains("Add an Anthropic API key"), "{message}");
    }

    // A pasted token is kept apart, with its expiry.
    let before = now_ms();
    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({
                "type": "token", "provider": "openrouter", "token": " or-token ",
                "expiresIn": "12h",
            })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(response, LoginAccountResponse::Token {});

    let profiles = ProfileStore::new(codex_home.path()).load()?;
    assert_eq!(profiles.profiles.len(), 1);
    let Some(ProfileCredential::Token { token, expires, .. }) =
        profiles.profiles.get("openrouter:manual")
    else {
        bail!("no pasted token stored");
    };
    assert_eq!(token, "or-token");
    let expires = expires.unwrap_or_default();
    assert!(
        (before + 12 * 3_600_000..=now_ms() + 12 * 3_600_000).contains(&expires),
        "{expires}"
    );

    // An OpenAI API key is not a token, and a duration must read as one.
    let message = refused(
        &mut mcp,
        serde_json::json!({ "type": "token", "provider": "openai", "token": "sk-proj-abcdefgh12" }),
    )
    .await?;
    assert!(message.contains("API key"), "{message}");
    let message = refused(
        &mut mcp,
        serde_json::json!({
            "type": "token", "provider": "openrouter", "token": "t", "expiresIn": "1w",
        }),
    )
    .await?;
    assert!(message.contains("Invalid duration"), "{message}");
    Ok(())
}

#[tokio::test]
async fn pasted_tokens_are_normalized_before_validation_and_storage() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut mcp = server(codex_home.path()).await?;
    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({
                "type": "token", "provider": "openrouter",
                "token": "  or-\r\nto\u{0000}ken\u{200b}\u{007f}\u{0085} café  ",
            })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(response, LoginAccountResponse::Token {});
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    assert_eq!(
        profiles.profiles.get("openrouter:manual"),
        Some(&ProfileCredential::Token {
            provider: "openrouter".to_string(),
            token: "or-token café".to_string(),
            expires: None,
            email: None,
            display_name: None,
        })
    );

    for (token, expected) in [
        ("sk-proj-\nabcdefgh12", "API key"),
        ("\u{200b}\u{0000}", "empty"),
    ] {
        let message = refused(
            &mut mcp,
            serde_json::json!({ "type": "token", "provider": "openai", "token": token }),
        )
        .await?;
        assert!(message.contains(expected), "{message}");
    }
    assert_eq!(ProfileStore::new(codex_home.path()).load()?, profiles);
    Ok(())
}

#[tokio::test]
async fn token_expiry_validation_preserves_existing_credentials() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut mcp = server(codex_home.path()).await?;
    let store = ProfileStore::new(codex_home.path());
    store.upsert(
        "openrouter:manual",
        ProfileCredential::Token {
            provider: "openrouter".to_string(),
            token: "working-token".to_string(),
            expires: None,
            email: None,
            display_name: None,
        },
    )?;
    let before = store.load()?;
    for expires_in in ["0", "0.1ms", "8640000000000000ms"] {
        let message = refused(
            &mut mcp,
            serde_json::json!({
                "type": "token", "provider": "openrouter", "token": "replacement",
                "expiresIn": expires_in,
            }),
        )
        .await?;
        assert!(message.contains("Invalid expiry duration"), "{message}");
        assert_eq!(store.load()?, before);
    }
    Ok(())
}
