//! Regional and plan key methods: each keeps the endpoint it names, and a Z.AI key is tried
//! on Z.AI's endpoints to find its own, against a local server standing in for Z.AI.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::time::timeout;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::method;
use wiremock::matchers::path;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

fn write_config(codex_home: &Path) -> Result<()> {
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
    Ok(())
}

async fn log_in(mcp: &mut TestAppServer, login: serde_json::Value) -> Result<()> {
    let id = mcp.send_request("account/login/start", Some(login)).await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    Ok(())
}

fn stored_base_url(codex_home: &Path, profile: &str) -> Result<Option<String>> {
    let profiles = ProfileStore::new(codex_home).load()?;
    let Some(ProfileCredential::ApiKey { metadata, .. }) = profiles.profiles.get(profile) else {
        bail!("no key stored for {profile}");
    };
    Ok(metadata.get("baseUrl").cloned())
}

#[tokio::test]
async fn regional_and_plan_keys_are_offered_and_keep_their_endpoints() -> Result<()> {
    let codex_home = TempDir::new()?;
    write_config(codex_home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let id = mcp
        .send_request("modelProvider/list", Some(serde_json::json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let methods = |provider: &str| {
        list.data
            .iter()
            .find(|entry| entry.id == provider)
            .map(|entry| {
                entry
                    .connect_methods
                    .iter()
                    .filter(|method| method.kind == ModelProviderConnectKind::ApiKey)
                    .map(|method| method.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(
        methods("moonshot"),
        vec!["moonshot-api-key", "moonshot-api-key-cn"]
    );
    assert_eq!(methods("arcee"), vec!["arceeai-api-key"]);
    assert_eq!(methods("xiaomi-token-plan").len(), 3);
    assert_eq!(methods("zai").len(), 5);

    log_in(
        &mut mcp,
        serde_json::json!({
            "type": "apiKey",
            "provider": "moonshot",
            "apiKey": "mk",
            "connectMethod": "moonshot-api-key-cn",
        }),
    )
    .await?;
    assert_eq!(
        stored_base_url(codex_home.path(), "moonshot:default")?.as_deref(),
        Some("https://api.moonshot.cn/v1")
    );
    Ok(())
}

#[tokio::test]
async fn a_zai_key_is_kept_with_the_endpoint_it_answers_on() -> Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/paas/v4/chat/completions"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/coding/paas/v4/chat/completions"))
        .and(body_partial_json(serde_json::json!({ "model": "glm-5.3" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .mount(&server)
        .await;
    let codex_home = TempDir::new()?;
    write_config(codex_home.path())?;
    let uri = server.uri();
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("CODEX_APP_SERVER_LOGIN_ISSUER", Some(uri.as_str()))])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    log_in(
        &mut mcp,
        serde_json::json!({ "type": "apiKey", "provider": "zai", "apiKey": "zk" }),
    )
    .await?;
    assert_eq!(
        stored_base_url(codex_home.path(), "zai:default")?.as_deref(),
        Some("https://api.z.ai/api/coding/paas/v4")
    );
    Ok(())
}
