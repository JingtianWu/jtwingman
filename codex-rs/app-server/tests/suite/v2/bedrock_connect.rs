//! Connecting Amazon Bedrock Mantle over `account/login/start`: a Bedrock API key with its
//! region, AWS access keys, and this machine's AWS sign-in, here a profile in a stand-in AWS
//! credentials file, checked before it is kept.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(20);

async fn server(codex_home: &Path, aws: &Path) -> Result<TestAppServer> {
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
    std::fs::write(
        aws.join("config"),
        "[profile jt-test]\nregion = eu-west-1\n",
    )?;
    std::fs::write(
        aws.join("credentials"),
        "[jt-test]\naws_access_key_id = AKIDPROFILE\naws_secret_access_key = profile-secret\n",
    )?;
    let config = aws.join("config").to_string_lossy().to_string();
    let credentials = aws.join("credentials").to_string_lossy().to_string();
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .with_env_overrides(&[
            ("AWS_CONFIG_FILE", Some(config.as_str())),
            ("AWS_SHARED_CREDENTIALS_FILE", Some(credentials.as_str())),
            ("AWS_EC2_METADATA_DISABLED", Some("true")),
            ("AWS_PROFILE", None),
            ("AWS_REGION", None),
            ("AWS_DEFAULT_REGION", None),
            ("AWS_ACCESS_KEY_ID", None),
            ("AWS_SECRET_ACCESS_KEY", None),
            ("AWS_SESSION_TOKEN", None),
            ("AWS_BEARER_TOKEN_BEDROCK", None),
        ])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await
}

fn stored(codex_home: &Path, profile_id: &str) -> Result<(String, Value)> {
    let profiles = ProfileStore::new(codex_home).load()?;
    let Some(ProfileCredential::ApiKey { key, metadata, .. }) = profiles.profiles.get(profile_id)
    else {
        bail!("no {profile_id} profile");
    };
    Ok((key.clone(), json!(metadata)))
}

/// The end of the sign-in `login_id`, past the key logins' own notices.
async fn sign_in_end(
    mcp: &mut TestAppServer,
    login_id: &str,
) -> Result<codex_app_server_protocol::AccountLoginCompletedNotification> {
    loop {
        let note = timeout(
            DEFAULT_READ_TIMEOUT,
            mcp.read_stream_until_notification_message("account/login/completed"),
        )
        .await??;
        let parsed: ServerNotification = note.try_into()?;
        let ServerNotification::AccountLoginCompleted(completed) = parsed else {
            bail!("unexpected notification: {parsed:?}");
        };
        if completed.login_id.as_deref() == Some(login_id) {
            return Ok(completed);
        }
    }
}

async fn key_login(mcp: &mut TestAppServer, params: Value) -> Result<LoginAccountResponse> {
    let id = mcp
        .send_request("account/login/start", Some(params))
        .await?;
    timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await?
}

#[tokio::test]
async fn mantle_connects_with_a_key_access_keys_or_this_machines_aws_sign_in() -> Result<()> {
    let codex_home = TempDir::new()?;
    let aws = TempDir::new()?;
    let mut mcp = server(codex_home.path(), aws.path()).await?;

    let id = mcp
        .send_request("modelProvider/list", Some(json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let mantle = list
        .data
        .iter()
        .find(|provider| provider.id == "amazon-bedrock-mantle")
        .expect("Mantle is listed");
    assert_eq!(
        mantle
            .connect_methods
            .iter()
            .map(|method| (method.id.as_str(), method.kind))
            .collect::<Vec<_>>(),
        vec![
            ("amazon-bedrock-aws", ModelProviderConnectKind::Cloud),
            ("amazon-bedrock-api-key", ModelProviderConnectKind::ApiKey),
            (
                "amazon-bedrock-access-keys",
                ModelProviderConnectKind::ApiKey
            ),
        ]
    );

    let response = key_login(
        &mut mcp,
        json!({
            "type": "apiKey", "provider": "amazon-bedrock-mantle", "apiKey": "bedrock-api-key",
            "connectMethod": "amazon-bedrock-api-key", "fields": { "region": "us-west-2" },
        }),
    )
    .await?;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    assert_eq!(
        stored(codex_home.path(), "amazon-bedrock-mantle:default")?,
        (
            "bedrock-api-key".to_string(),
            json!({ "authMethod": "api-key", "region": "us-west-2" })
        )
    );

    let response = key_login(
        &mut mcp,
        json!({
            "type": "apiKey", "provider": "amazon-bedrock-mantle", "apiKey": "access-secret",
            "connectMethod": "amazon-bedrock-access-keys", "fields": { "accessKeyId": "AKIDKEYS" },
        }),
    )
    .await?;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    assert_eq!(
        stored(codex_home.path(), "amazon-bedrock-mantle:access-keys")?,
        (
            "access-secret".to_string(),
            json!({ "authMethod": "access-keys", "accessKeyId": "AKIDKEYS" })
        )
    );

    // This machine's AWS sign-in: the profile gives credentials and names its region.
    let response = key_login(
        &mut mcp,
        json!({
            "type": "cloud", "provider": "amazon-bedrock-mantle",
            "connectMethod": "amazon-bedrock-aws", "fields": { "profile": "jt-test" },
        }),
    )
    .await?;
    let LoginAccountResponse::Cloud {
        login_id,
        verification_url,
        user_code,
    } = response
    else {
        bail!("unexpected login response: {response:?}");
    };
    assert_eq!((verification_url, user_code), (None, None));
    let completed = sign_in_end(&mut mcp, &login_id).await?;
    assert_eq!(
        (completed.login_id, completed.success, completed.error),
        (Some(login_id), true, None)
    );
    assert_eq!(
        stored(codex_home.path(), "amazon-bedrock-mantle:aws")?,
        (
            "__amazon_bedrock_mantle_iam__".to_string(),
            json!({ "authMethod": "aws-sdk", "profile": "jt-test", "region": "eu-west-1" })
        )
    );
    // The newest connection is tried first.
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    assert_eq!(
        profiles
            .order
            .get("amazon-bedrock-mantle")
            .and_then(|order| order.first())
            .map(String::as_str),
        Some("amazon-bedrock-mantle:aws")
    );

    // A profile without credentials is refused.
    let response = key_login(
        &mut mcp,
        json!({
            "type": "cloud", "provider": "amazon-bedrock-mantle",
            "fields": { "profile": "missing", "region": "us-east-1" },
        }),
    )
    .await?;
    let LoginAccountResponse::Cloud { login_id, .. } = response else {
        bail!("unexpected login response: {response:?}");
    };
    let completed = sign_in_end(&mut mcp, &login_id).await?;
    assert!(!completed.success, "{completed:?}");
    Ok(())
}

#[tokio::test]
async fn bedrock_on_converse_connects_the_same_ways_in_any_aws_region() -> Result<()> {
    let codex_home = TempDir::new()?;
    let aws = TempDir::new()?;
    let mut mcp = server(codex_home.path(), aws.path()).await?;

    let id = mcp
        .send_request("modelProvider/list", Some(json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let bedrock = list
        .data
        .iter()
        .find(|provider| provider.id == "amazon-bedrock")
        .expect("Bedrock is listed");
    assert_eq!(
        bedrock
            .connect_methods
            .iter()
            .map(|method| (method.id.as_str(), method.kind))
            .collect::<Vec<_>>(),
        vec![
            ("amazon-bedrock-aws", ModelProviderConnectKind::Cloud),
            ("amazon-bedrock-api-key", ModelProviderConnectKind::ApiKey),
            (
                "amazon-bedrock-access-keys",
                ModelProviderConnectKind::ApiKey
            ),
        ]
    );

    // A region Mantle does not serve is fine for Converse.
    let response = key_login(
        &mut mcp,
        json!({
            "type": "apiKey", "provider": "amazon-bedrock", "apiKey": "bedrock-api-key",
            "connectMethod": "amazon-bedrock-api-key", "fields": { "region": "us-west-1" },
        }),
    )
    .await?;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    assert_eq!(
        stored(codex_home.path(), "amazon-bedrock:default")?,
        (
            "bedrock-api-key".to_string(),
            json!({ "authMethod": "api-key", "region": "us-west-1" })
        )
    );

    let response = key_login(
        &mut mcp,
        json!({
            "type": "cloud", "provider": "amazon-bedrock",
            "connectMethod": "amazon-bedrock-aws", "fields": { "profile": "jt-test" },
        }),
    )
    .await?;
    let LoginAccountResponse::Cloud { login_id, .. } = response else {
        bail!("unexpected login response: {response:?}");
    };
    let completed = sign_in_end(&mut mcp, &login_id).await?;
    assert!(completed.success, "{completed:?}");
    assert_eq!(
        stored(codex_home.path(), "amazon-bedrock:aws")?,
        (
            "__amazon_bedrock_mantle_iam__".to_string(),
            json!({ "authMethod": "aws-sdk", "profile": "jt-test", "region": "eu-west-1" })
        )
    );
    Ok(())
}
