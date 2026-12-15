use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use app_test_support::to_response;

use app_test_support::store_provider_key;
use codex_app_server_protocol::Account;
use codex_app_server_protocol::AccountLoginCompletedNotification;
use codex_app_server_protocol::AccountUpdatedNotification;
use codex_app_server_protocol::AuthMode;
use codex_app_server_protocol::GetAccountParams;
use codex_app_server_protocol::GetAccountResponse;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::LogoutAccountResponse;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderConnectMethod;
use codex_app_server_protocol::ModelProviderCredential;
use codex_app_server_protocol::ModelProviderCredentialEndpoint;
use codex_app_server_protocol::ModelProviderCredentialKind;
use codex_app_server_protocol::ModelProviderCredentialState;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_app_server_protocol::ModelProviderSummary;
use codex_app_server_protocol::ModelProviderVoice;
use codex_app_server_protocol::RequestId;
use codex_login::profiles::FailureReason;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_login::profiles::now_ms;
use pretty_assertions::assert_eq;
use std::path::Path;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

// Helper to create a minimal config.toml for the app server
#[derive(Default)]
struct CreateConfigTomlParams {
    requires_openai_auth: Option<bool>,
    base_url: Option<String>,
}

fn create_config_toml(codex_home: &Path, params: CreateConfigTomlParams) -> std::io::Result<()> {
    let base_url = params
        .base_url
        .unwrap_or_else(|| "http://127.0.0.1:0/v1".to_string());
    let requires_openai_auth = params.requires_openai_auth.unwrap_or(false);
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            r#"
model = "gpt-5.6-terra"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "danger-full-access"
[features]
shell_snapshot = false
[model_providers.mock_provider]
name = "Mock provider for test"
base_url = "{base_url}"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
requires_openai_auth = {requires_openai_auth}
"#
        ),
    )
}

/// The API key stored as `provider`'s credential profile, if any.
fn stored_key(codex_home: &Path, provider: &str) -> Result<Option<String>> {
    let profiles = ProfileStore::new(codex_home).load()?;
    Ok(profiles
        .profiles
        .get(&format!("{provider}:default"))
        .and_then(|credential| match credential {
            ProfileCredential::ApiKey { key, .. } => Some(key.clone()),
            ProfileCredential::Token { .. } | ProfileCredential::OAuth { .. } => None,
        }))
}

async fn assert_account_updated(
    mcp: &mut TestAppServer,
    auth_mode: Option<AuthMode>,
) -> Result<()> {
    let payload: AccountUpdatedNotification = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_notification("account/updated"),
    )
    .await??;
    assert_eq!(payload, AccountUpdatedNotification { auth_mode });
    Ok(())
}

#[tokio::test]
async fn logout_account_removes_auth_and_notifies() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;

    store_provider_key(codex_home.path(), "openai", "sk-test-key")?;
    assert_eq!(
        stored_key(codex_home.path(), "openai")?,
        Some("sk-test-key".to_string())
    );

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("OPENAI_API_KEY", None)])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let id = mcp.send_logout_account_request("openai").await?;
    let _ok: LogoutAccountResponse = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;

    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/updated"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountUpdated(payload) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    assert!(
        payload.auth_mode.is_none(),
        "auth_method should be None after logout"
    );

    assert_eq!(stored_key(codex_home.path(), "openai")?, None);

    let get_id = mcp.send_get_account_request(GetAccountParams {}).await?;
    let account: GetAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(get_id)).await??;
    assert_eq!(account.account, None);
    Ok(())
}

#[tokio::test]
async fn logout_account_succeeds_when_config_reload_fails() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    store_provider_key(codex_home.path(), "openai", "sk-test-key")?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("OPENAI_API_KEY", None)])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    std::fs::write(codex_home.path().join("config.toml"), "invalid = [")?;

    let request_id = mcp.send_logout_account_request("openai").await?;
    let response = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_response_message(RequestId::Integer(request_id)),
    )
    .await??;
    assert_eq!(
        to_response::<LogoutAccountResponse>(response)?,
        LogoutAccountResponse {}
    );
    assert_eq!(stored_key(codex_home.path(), "openai")?, None);
    assert_account_updated(&mut mcp, /*auth_mode*/ None).await?;

    Ok(())
}

#[tokio::test]
async fn login_account_api_key_rejects_an_unknown_provider() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    for provider in ["unknown_provider"] {
        let request_id = mcp
            .send_login_account_request(serde_json::json!({
                "type": "apiKey",
                "provider": provider,
                "apiKey": "sk-test-key",
            }))
            .await?;
        let error = timeout(
            DEFAULT_READ_TIMEOUT,
            mcp.read_stream_until_error_message(RequestId::Integer(request_id)),
        )
        .await??;
        assert_eq!(
            error.error.message,
            format!("model provider `{provider}` has no credentials that JT stores")
        );
    }
    assert_eq!(stored_key(codex_home.path(), "openai")?, None);

    Ok(())
}

#[tokio::test]
async fn login_account_api_key_succeeds_and_notifies() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let req_id = mcp
        .send_login_account_api_key_request("sk-test-key")
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(req_id)).await??;
    assert_eq!(login, LoginAccountResponse::ApiKey {});

    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/login/completed"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountLoginCompleted(payload) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    pretty_assertions::assert_eq!(payload.login_id, None);
    pretty_assertions::assert_eq!(payload.success, true);
    pretty_assertions::assert_eq!(payload.error, None);

    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/updated"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountUpdated(payload) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    pretty_assertions::assert_eq!(payload.auth_mode, Some(AuthMode::ApiKey));

    assert_eq!(
        stored_key(codex_home.path(), "openai")?,
        Some("sk-test-key".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn get_account_no_auth() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        CreateConfigTomlParams {
            requires_openai_auth: Some(true),
            ..Default::default()
        },
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("OPENAI_API_KEY", None)])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let params = GetAccountParams {};
    let request_id = mcp.send_get_account_request(params).await?;

    let account: GetAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(request_id)).await??;

    assert_eq!(account.account, None, "expected no account");
    assert_eq!(account.requires_login, true);
    Ok(())
}

#[tokio::test]
async fn get_account_with_api_key() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        CreateConfigTomlParams {
            requires_openai_auth: Some(true),
            ..Default::default()
        },
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let req_id = mcp
        .send_login_account_api_key_request("sk-test-key")
        .await?;
    let _login_ok: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(req_id)).await??;

    let params = GetAccountParams {};
    let request_id = mcp.send_get_account_request(params).await?;

    let received: GetAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(request_id)).await??;

    let expected = GetAccountResponse {
        account: Some(Account::ApiKey {}),
        requires_login: true,
    };
    assert_eq!(received, expected);
    Ok(())
}

#[tokio::test]
async fn get_account_when_auth_not_required() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        CreateConfigTomlParams {
            requires_openai_auth: Some(false),
            ..Default::default()
        },
    )?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let params = GetAccountParams {};
    let request_id = mcp.send_get_account_request(params).await?;

    let received: GetAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(request_id)).await??;

    let expected = GetAccountResponse {
        account: None,
        requires_login: false,
    };
    assert_eq!(received, expected);
    Ok(())
}

async fn read_provider_list(mcp: &mut TestAppServer) -> Result<ModelProviderListResponse> {
    let id = mcp
        .send_request("modelProvider/list", Some(serde_json::json!({})))
        .await?;
    timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await?
}

#[tokio::test]
async fn provider_list_reports_how_to_connect_and_each_credentials_state() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    store_provider_key(codex_home.path(), "openai", "sk-test-key")?;
    let store = ProfileStore::new(codex_home.path());
    store.upsert(
        "openai:work",
        ProfileCredential::ApiKey {
            provider: "openai".to_string(),
            key: "sk-work".to_string(),
            email: Some("work@example.com".to_string()),
            display_name: None,
            metadata: Default::default(),
        },
    )?;
    let failed_at = now_ms();
    store.mark_failure("openai:default", FailureReason::Billing, None, failed_at)?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let list = read_provider_list(&mut mcp).await?;

    // Built-in providers come first, then the rest by id.
    let ids: Vec<&str> = list
        .data
        .iter()
        .map(|provider| provider.id.as_str())
        .collect();
    assert_eq!(ids[..2], ["anthropic", "openai"]);
    let mut rest = ids[2..].to_vec();
    rest.sort_unstable();
    assert_eq!(ids[2..], rest);
    assert!(ids.contains(&"mock_provider"));

    // A disabled key goes after the usable one, until the time it is tried again.
    let disabled_until = (failed_at + 10 * 60 * 1000 + 999).div_euclid(1000);
    let openai = list.data.iter().find(|provider| provider.id == "openai");
    assert_eq!(
        openai,
        Some(&ModelProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            // The common ways first, by the registry's priority; then the rest.
            connect_methods: vec![
                ModelProviderConnectMethod {
                    id: "openai-device-code".to_string(),
                    kind: ModelProviderConnectKind::DeviceCode,
                    label: "Codex login (device code)".to_string(),
                    hint: Some("Use a browser code when JT runs on a remote VM".to_string()),
                    featured: true,
                    fields: Vec::new(),
                },
                ModelProviderConnectMethod {
                    id: "openai-api-key".to_string(),
                    kind: ModelProviderConnectKind::ApiKey,
                    label: "OpenAI API Key".to_string(),
                    hint: Some("Use your OpenAI API key directly".to_string()),
                    featured: true,
                    fields: Vec::new(),
                },
                ModelProviderConnectMethod {
                    id: "openai".to_string(),
                    kind: ModelProviderConnectKind::SignIn,
                    label: "Codex login (browser)".to_string(),
                    hint: Some("Sign in to Codex locally with your ChatGPT account".to_string()),
                    featured: false,
                    fields: Vec::new(),
                },
                ModelProviderConnectMethod {
                    id: "paste-token".to_string(),
                    kind: ModelProviderConnectKind::Token,
                    label: "Paste a token".to_string(),
                    hint: Some("A token for this provider, kept until it expires".to_string()),
                    featured: false,
                    fields: Vec::new(),
                },
            ],
            credentials: vec![
                ModelProviderCredential {
                    profile_id: "openai:work".to_string(),
                    kind: ModelProviderCredentialKind::ApiKey,
                    label: Some("work@example.com".to_string()),
                    endpoint: None,
                    state: ModelProviderCredentialState::Ready,
                    unusable_until: None,
                },
                ModelProviderCredential {
                    profile_id: "openai:default".to_string(),
                    kind: ModelProviderCredentialKind::ApiKey,
                    label: None,
                    endpoint: None,
                    state: ModelProviderCredentialState::Disabled,
                    unusable_until: Some(disabled_until),
                },
            ],
            uses_command: false,
            // OpenAI's realtime models and their voices.
            voice: Some(ModelProviderVoice {
                models: codex_api::OPENAI_REALTIME_MODELS
                    .map(str::to_string)
                    .to_vec(),
                default_model: codex_api::OPENAI_DEFAULT_REALTIME_MODEL.to_string(),
                voices_by_model: codex_api::OPENAI_REALTIME_MODELS
                    .iter()
                    .map(|model| (
                        model.to_string(),
                        codex_api::OpenAiRealtimeVoice::voice_names()
                    ))
                    .collect(),
            }),
        })
    );
    // xAI takes an API key or a pasted token, not an account sign-in.
    let xai = list.data.iter().find(|provider| provider.id == "xai");
    assert_eq!(
        xai.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.kind))
                .collect::<Vec<_>>()
        }),
        Some(vec![
            ("xai-api-key", ModelProviderConnectKind::ApiKey),
            ("paste-token", ModelProviderConnectKind::Token),
        ])
    );
    // Chutes signs in in the browser through the user's own app.
    let chutes = list.data.iter().find(|provider| provider.id == "chutes");
    assert_eq!(
        chutes.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.kind))
                .collect::<Vec<_>>()
        }),
        Some(vec![
            ("chutes", ModelProviderConnectKind::SignIn),
            ("chutes-api-key", ModelProviderConnectKind::ApiKey),
            ("paste-token", ModelProviderConnectKind::Token),
        ])
    );
    // A provider the registry has no entry for connects with an API key.
    let mock = list
        .data
        .iter()
        .find(|provider| provider.id == "mock_provider");
    assert_eq!(
        mock.map(|provider| (&provider.connect_methods, provider.credentials.is_empty())),
        Some((
            &vec![
                ModelProviderConnectMethod {
                    id: "api-key".to_string(),
                    kind: ModelProviderConnectKind::ApiKey,
                    label: "API key".to_string(),
                    hint: None,
                    featured: true,
                    fields: Vec::new(),
                },
                ModelProviderConnectMethod {
                    id: "paste-token".to_string(),
                    kind: ModelProviderConnectKind::Token,
                    label: "Paste a token".to_string(),
                    hint: Some("A token for this provider, kept until it expires".to_string()),
                    featured: false,
                    fields: Vec::new(),
                },
            ],
            true
        ))
    );
    // A registry provider whose manifest offers no usable way takes a key among the others.
    let vllm = list.data.iter().find(|provider| provider.id == "vllm");
    assert_eq!(
        vllm.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.featured))
                .collect::<Vec<_>>()
        }),
        Some(vec![("api-key", false), ("paste-token", false)])
    );
    let id = mcp
        .send_login_account_request(serde_json::json!({
            "type": "apiKey",
            "provider": "mock_provider",
            "apiKey": "sk-custom",
            "connectMethod": "api-key",
        }))
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(login, LoginAccountResponse::ApiKey {});
    assert_eq!(
        stored_key(codex_home.path(), "mock_provider")?,
        Some("sk-custom".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn an_anthropic_key_is_kept_as_its_profile_and_removed_by_its_logout() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    store_provider_key(codex_home.path(), "openai", "sk-openai")?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let id = mcp
        .send_login_account_request(serde_json::json!({
            "type": "apiKey",
            "provider": "anthropic",
            "apiKey": "sk-ant-test",
        }))
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(login, LoginAccountResponse::ApiKey {});
    let completed: AccountLoginCompletedNotification = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_notification("account/login/completed"),
    )
    .await??;
    assert!(completed.success);

    assert_eq!(
        stored_key(codex_home.path(), "anthropic")?,
        Some("sk-ant-test".to_string())
    );
    let anthropic = |list: &ModelProviderListResponse| {
        list.data
            .iter()
            .find(|provider| provider.id == "anthropic")
            .map(|provider| {
                provider
                    .credentials
                    .iter()
                    .map(|credential| (credential.profile_id.clone(), credential.state))
                    .collect::<Vec<_>>()
            })
    };
    assert_eq!(
        anthropic(&read_provider_list(&mut mcp).await?),
        Some(vec![(
            "anthropic:default".to_string(),
            ModelProviderCredentialState::Ready
        )])
    );

    let id = mcp.send_logout_account_request("anthropic").await?;
    let _ok: LogoutAccountResponse = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(stored_key(codex_home.path(), "anthropic")?, None);
    assert_eq!(
        anthropic(&read_provider_list(&mut mcp).await?),
        Some(Vec::new())
    );
    // OpenAI's key is another provider's and stays.
    assert_eq!(
        stored_key(codex_home.path(), "openai")?,
        Some("sk-openai".to_string())
    );
    Ok(())
}

fn jwt(claims: serde_json::Value) -> String {
    use base64::Engine;
    let encode = |value: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    };
    format!(
        "{}.{}.signature",
        encode(serde_json::json!({ "alg": "none" })),
        encode(claims)
    )
}

async fn read_login_completed(
    mcp: &mut TestAppServer,
) -> Result<AccountLoginCompletedNotification> {
    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/login/completed"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountLoginCompleted(payload) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    Ok(payload)
}

#[tokio::test]
async fn a_device_code_sign_in_stores_the_chatgpt_account_and_notifies() -> Result<()> {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let issuer = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/deviceauth/usercode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_auth_id": "device-1", "user_code": "ABCD-EFGH", "interval": "0",
        })))
        .mount(&issuer)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/deviceauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "authorization_code": "code-1", "code_challenge": "c", "code_verifier": "v",
        })))
        .mount(&issuer)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id_token": jwt(serde_json::json!({
                "email": "me@example.com",
                "https://api.openai.com/auth": { "chatgpt_account_id": "acct-1", "chatgpt_plan_type": "plus" },
            })),
            "access_token": jwt(serde_json::json!({ "exp": now_ms() / 1000 + 3600 })),
            "refresh_token": "refresh-1",
        })))
        .mount(&issuer)
        .await;
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let issuer_uri = issuer.uri();
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("CODEX_APP_SERVER_LOGIN_ISSUER", Some(issuer_uri.as_str()))])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({ "type": "deviceCode", "provider": "openai" })),
        )
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let LoginAccountResponse::DeviceCode {
        login_id,
        verification_url,
        user_code,
    } = login
    else {
        bail!("unexpected login response: {login:?}");
    };
    assert_eq!(
        (verification_url, user_code.as_str()),
        (format!("{issuer_uri}/codex/device"), "ABCD-EFGH")
    );
    let completed = read_login_completed(&mut mcp).await?;
    assert_eq!(
        (completed.login_id, completed.success, completed.error),
        (Some(login_id), true, None)
    );
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    let Some(ProfileCredential::OAuth {
        email, metadata, ..
    }) = profiles.profiles.get("openai:me@example.com")
    else {
        bail!("no sign-in stored: {:?}", profiles.profiles.keys());
    };
    assert_eq!(
        (email.as_deref(), metadata.account_id.as_deref()),
        (Some("me@example.com"), Some("acct-1"))
    );
    Ok(())
}

/// Someone whose settings and credentials name a sign-in JT no longer makes still starts: both
/// are listed as unsupported, the provider's models say what to do, and it can be disconnected.
#[tokio::test]
async fn removed_sign_ins_are_listed_explained_and_disconnected() -> Result<()> {
    let codex_home = TempDir::new()?;
    std::fs::write(
        codex_home.path().join("config.toml"),
        "model = \"gpt-6\"\nmodel_provider = \"github-copilot\"\n",
    )?;
    let store = ProfileStore::new(codex_home.path());
    store.upsert(
        "github-copilot:default",
        ProfileCredential::OAuth {
            provider: "github-copilot".to_string(),
            access: "made-up-github-token".to_string(),
            refresh: "made-up-github-token".to_string(),
            expires: 8_640_000_000_000_000,
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    )?;
    store.upsert(
        "anthropic:default",
        ProfileCredential::Token {
            provider: "anthropic".to_string(),
            token: "sk-ant-oat01-made-up".to_string(),
            expires: None,
            email: None,
            display_name: None,
        },
    )?;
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
    let listed = |id: &str| {
        list.data
            .iter()
            .find(|provider| provider.id == id)
            .map(|provider| {
                let states: Vec<_> = provider.credentials.iter().map(|c| c.state).collect();
                (provider.connect_methods.len(), states)
            })
    };
    assert_eq!(
        [
            listed("github-copilot"),
            listed("anthropic"),
            listed("copilot-proxy")
        ],
        [
            Some((0, vec![ModelProviderCredentialState::Unsupported])),
            Some((1, vec![ModelProviderCredentialState::Unsupported])),
            None,
        ]
    );

    let id = mcp
        .send_request(
            "model/list",
            Some(serde_json::json!({ "provider": "github-copilot" })),
        )
        .await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(RequestId::Integer(id)),
    )
    .await??;
    assert!(
        error.error.message.contains("add its API key"),
        "{}",
        error.error.message
    );

    let id = mcp
        .send_request(
            "account/logout",
            Some(serde_json::json!({ "provider": "github-copilot" })),
        )
        .await?;
    let _: LogoutAccountResponse = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(
        store.load()?.profiles.into_keys().collect::<Vec<_>>(),
        vec!["anthropic:default".to_string()]
    );
    Ok(())
}

#[tokio::test]
async fn a_browser_sign_in_gives_its_page_and_can_be_cancelled() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[(
            "CODEX_APP_SERVER_LOGIN_ISSUER",
            Some("https://issuer.example.test"),
        )])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({ "type": "signIn", "provider": "openai" })),
        )
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let LoginAccountResponse::SignIn { login_id, auth_url } = login else {
        bail!("unexpected login response: {login:?}");
    };
    assert!(
        auth_url.starts_with("https://issuer.example.test/oauth/authorize?"),
        "{auth_url}"
    );

    let id = mcp
        .send_request(
            "account/login/cancel",
            Some(serde_json::json!({ "loginId": login_id })),
        )
        .await?;
    let cancelled: serde_json::Value =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(cancelled, serde_json::json!({ "status": "canceled" }));
    let completed = read_login_completed(&mut mcp).await?;
    assert_eq!(
        (completed.login_id, completed.success),
        (Some(login_id), false)
    );

    // A provider JT cannot sign in to is refused.
    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({ "type": "signIn", "provider": "mock_provider" })),
        )
        .await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(RequestId::Integer(id)),
    )
    .await??;
    assert!(
        error.error.message.contains("cannot sign in"),
        "{}",
        error.error.message
    );
    Ok(())
}

async fn assert_pending_sign_in_canceled_by(
    method: &str,
    params: serde_json::Value,
    expected_status: &str,
) -> Result<()> {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::path;

    let issuer = MockServer::start().await;
    Mock::given(path("/api/accounts/deviceauth/usercode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_auth_id": "pending", "user_code": "ABCD-EFGH", "interval": "1",
        })))
        .mount(&issuer)
        .await;
    Mock::given(path("/api/accounts/deviceauth/token"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&issuer)
        .await;
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let issuer_uri = issuer.uri();
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[("CODEX_APP_SERVER_LOGIN_ISSUER", Some(issuer_uri.as_str()))])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({ "type": "deviceCode", "provider": "openai" })),
        )
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let LoginAccountResponse::DeviceCode { login_id, .. } = login else {
        bail!("unexpected login response: {login:?}");
    };

    let id = mcp.send_request(method, Some(params)).await?;
    let _: serde_json::Value = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let id = mcp
        .send_request(
            "account/login/cancel",
            Some(serde_json::json!({ "loginId": login_id })),
        )
        .await?;
    let status: serde_json::Value = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(status, serde_json::json!({ "status": expected_status }));

    loop {
        let completed = read_login_completed(&mut mcp).await?;
        if completed.login_id.as_deref() == Some(&login_id) {
            assert!(!completed.success);
            assert!(completed.error.is_some());
            break;
        }
    }
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    assert!(
        profiles
            .profiles
            .values()
            .all(|profile| !matches!(profile, ProfileCredential::OAuth { .. }))
    );
    Ok(())
}

#[tokio::test]
async fn logout_cancels_a_pending_sign_in() -> Result<()> {
    assert_pending_sign_in_canceled_by(
        "account/logout",
        serde_json::json!({ "provider": "openai" }),
        "notFound",
    )
    .await?;
    assert_pending_sign_in_canceled_by(
        "account/logout",
        serde_json::json!({ "provider": "mock_provider" }),
        "canceled",
    )
    .await
}

#[tokio::test]
async fn an_api_key_login_cancels_a_pending_sign_in() -> Result<()> {
    assert_pending_sign_in_canceled_by(
        "account/login/start",
        serde_json::json!({ "type": "apiKey", "provider": "openai", "apiKey": "replacement-key" }),
        "notFound",
    )
    .await?;
    assert_pending_sign_in_canceled_by(
        "account/login/start",
        serde_json::json!({ "type": "apiKey", "provider": "mock_provider", "apiKey": "unrelated-key" }),
        "canceled",
    ).await
}

#[tokio::test]
async fn a_regional_key_keeps_the_endpoint_its_connect_method_names() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    // MiniMax offers a global and a China key.
    let list = read_provider_list(&mut mcp).await?;
    let minimax = list.data.iter().find(|provider| provider.id == "minimax");
    assert_eq!(
        minimax.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.kind))
                .collect::<Vec<_>>()
        }),
        Some(vec![
            ("minimax-global-api", ModelProviderConnectKind::ApiKey),
            ("minimax-cn-api", ModelProviderConnectKind::ApiKey),
            ("paste-token", ModelProviderConnectKind::Token),
        ])
    );

    let request_id = mcp
        .send_login_account_request(serde_json::json!({
            "type": "apiKey",
            "provider": "minimax",
            "apiKey": "sk-cn",
            "connectMethod": "minimax-cn-api",
        }))
        .await?;
    let login: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(request_id)).await??;
    assert_eq!(login, LoginAccountResponse::ApiKey {});
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    let Some(ProfileCredential::ApiKey { key, metadata, .. }) =
        profiles.profiles.get("minimax:default")
    else {
        bail!("no key stored");
    };
    assert_eq!(
        (key.as_str(), metadata.get("baseUrl").map(String::as_str)),
        ("sk-cn", Some("https://api.minimaxi.com/anthropic"))
    );

    // A method that is not one of the provider's key methods is refused.
    let request_id = mcp
        .send_login_account_request(serde_json::json!({
            "type": "apiKey",
            "provider": "minimax",
            "apiKey": "sk-x",
            "connectMethod": "openai-api-key",
        }))
        .await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(RequestId::Integer(request_id)),
    )
    .await??;
    assert!(
        error.error.message.contains("no key method"),
        "{}",
        error.error.message
    );
    Ok(())
}

/// A Qwen key says which plan and region it was saved for, by the way to connect that names
/// its endpoint; a token, which keeps no endpoint, says none was chosen and which one it uses.
#[tokio::test]
async fn a_regional_credential_names_its_plan_and_region() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let store = ProfileStore::new(codex_home.path());
    store.upsert(
        "qwen:china",
        ProfileCredential::ApiKey {
            provider: "qwen".to_string(),
            key: "sk-cn".to_string(),
            email: None,
            display_name: None,
            metadata: [(
                "baseUrl".to_string(),
                "https://coding.dashscope.aliyuncs.com/v1".to_string(),
            )]
            .into_iter()
            .collect(),
        },
    )?;
    store.upsert(
        "qwen:pasted",
        ProfileCredential::Token {
            provider: "qwen".to_string(),
            token: "pasted".to_string(),
            expires: None,
            email: None,
            display_name: None,
        },
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let list = read_provider_list(&mut mcp).await?;
    let endpoints = list
        .data
        .iter()
        .find(|provider| provider.id == "qwen")
        .map(|provider| {
            provider
                .credentials
                .iter()
                .map(|credential| (credential.profile_id.clone(), credential.endpoint.clone()))
                .collect::<std::collections::BTreeMap<_, _>>()
        });
    assert_eq!(
        endpoints,
        Some(
            [
                (
                    "qwen:china".to_string(),
                    Some(ModelProviderCredentialEndpoint {
                        label: "Coding Plan API Key for China (subscription)".to_string(),
                        chosen: true,
                    })
                ),
                (
                    "qwen:pasted".to_string(),
                    Some(ModelProviderCredentialEndpoint {
                        label: "Coding Plan API Key for Global/Intl (subscription)".to_string(),
                        chosen: false,
                    })
                ),
            ]
            .into_iter()
            .collect()
        )
    );
    Ok(())
}

#[tokio::test]
async fn regional_credentials_name_default_and_sign_in_endpoints() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let config_path = codex_home.path().join("config.toml");
    let mut config = std::fs::read_to_string(&config_path)?;
    config.push_str(
        r#"
[model_providers.qwen]
name = "Qwen Cloud"
base_url = "https://coding.dashscope.aliyuncs.com/v1"
wire_api = "chat_completions"
"#,
    );
    std::fs::write(config_path, config)?;
    let store = ProfileStore::new(codex_home.path());
    for provider in ["moonshot", "qwen"] {
        store.upsert(
            &format!("{provider}:key"),
            ProfileCredential::ApiKey {
                provider: provider.to_string(),
                key: "key".to_string(),
                email: None,
                display_name: None,
                metadata: Default::default(),
            },
        )?;
        store.upsert(
            &format!("{provider}:token"),
            ProfileCredential::Token {
                provider: provider.to_string(),
                token: "token".to_string(),
                expires: None,
                email: None,
                display_name: None,
            },
        )?;
    }
    store.upsert(
        "minimax:china",
        ProfileCredential::ApiKey {
            provider: "minimax".to_string(),
            key: "key".to_string(),
            email: None,
            display_name: None,
            metadata: std::collections::BTreeMap::from([(
                codex_login::KEY_BASE_URL_METADATA.to_string(),
                "https://api.minimaxi.com/anthropic".to_string(),
            )]),
        },
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let list = read_provider_list(&mut mcp).await?;
    for (provider, profile, label, chosen) in [
        ("moonshot", "moonshot:key", "Moonshot API key (.ai)", false),
        (
            "qwen",
            "qwen:key",
            "Coding Plan API Key for China (subscription)",
            false,
        ),
        (
            "qwen",
            "qwen:token",
            "Coding Plan API Key for China (subscription)",
            false,
        ),
        (
            "moonshot",
            "moonshot:token",
            "Moonshot API key (.ai)",
            false,
        ),
        ("minimax", "minimax:china", "MiniMax API key (CN)", true),
    ] {
        let endpoint = list
            .data
            .iter()
            .find(|entry| entry.id == provider)
            .and_then(|entry| {
                entry
                    .credentials
                    .iter()
                    .find(|entry| entry.profile_id == profile)
            })
            .and_then(|credential| credential.endpoint.clone());
        assert_eq!(
            endpoint,
            Some(ModelProviderCredentialEndpoint {
                label: label.to_string(),
                chosen,
            }),
            "{profile}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_cloudflare_key_keeps_its_account_and_gateway_and_the_endpoint_they_name() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    // The key method asks for the account and gateway IDs.
    let list = read_provider_list(&mut mcp).await?;
    let gateway = list
        .data
        .iter()
        .find(|provider| provider.id == "cloudflare-ai-gateway");
    assert_eq!(
        gateway.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| {
                    (
                        method.kind,
                        method
                            .fields
                            .iter()
                            .map(|field| field.id.as_str())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        }),
        Some(vec![
            (
                ModelProviderConnectKind::ApiKey,
                vec!["accountId", "gatewayId"]
            ),
            (ModelProviderConnectKind::Token, Vec::new()),
        ])
    );

    let login = |fields: serde_json::Value| {
        serde_json::json!({
            "type": "apiKey",
            "provider": "cloudflare-ai-gateway",
            "apiKey": "cf-key",
            "fields": fields,
        })
    };
    // A missing field, a value that is not one path segment, and a field the provider does not
    // take are each refused.
    for (fields, message) in [
        (
            serde_json::json!({ "accountId": "acc" }),
            "Gateway ID is required",
        ),
        (
            serde_json::json!({ "accountId": "acc/../x", "gatewayId": "gw" }),
            "may hold only",
        ),
        (
            serde_json::json!({ "accountId": "acc", "gatewayId": "gw", "baseUrl": "https://x" }),
            "takes no key field `baseUrl`",
        ),
    ] {
        let request_id = mcp.send_login_account_request(login(fields)).await?;
        let error = timeout(
            DEFAULT_READ_TIMEOUT,
            mcp.read_stream_until_error_message(RequestId::Integer(request_id)),
        )
        .await??;
        assert!(
            error.error.message.contains(message),
            "{}",
            error.error.message
        );
    }

    let request_id = mcp
        .send_login_account_request(login(
            serde_json::json!({ "accountId": " acc123 ", "gatewayId": "gw-1" }),
        ))
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(request_id)).await??;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    let Some(ProfileCredential::ApiKey { metadata, .. }) =
        profiles.profiles.get("cloudflare-ai-gateway:default")
    else {
        bail!("no key stored");
    };
    assert_eq!(
        metadata,
        &std::collections::BTreeMap::from([
            ("accountId".to_string(), "acc123".to_string()),
            (
                "baseUrl".to_string(),
                "https://gateway.ai.cloudflare.com/v1/acc123/gw-1/anthropic".to_string()
            ),
            ("gatewayId".to_string(), "gw-1".to_string()),
        ])
    );
    Ok(())
}

#[tokio::test]
async fn minimaxs_live_list_uses_its_key_header_for_a_configured_environment_key() -> Result<()> {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/anthropic/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{ "id": "MiniMax-live" }],
        })))
        .expect(1)
        .mount(&server)
        .await;
    let codex_home = TempDir::new()?;
    create_config_toml(codex_home.path(), CreateConfigTomlParams::default())?;
    let config_path = codex_home.path().join("config.toml");
    let mut config = std::fs::read_to_string(&config_path)?;
    config.push_str(&format!(
        r#"
[model_providers.minimax]
name = "MiniMax"
base_url = "{}/anthropic"
wire_api = "anthropic_messages"
env_key = "JT_MINIMAX_TEST_KEY"
"#,
        server.uri()
    ));
    std::fs::write(config_path, config)?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .with_env_overrides(&[
            ("MINIMAX_API_KEY", None),
            ("MINIMAX_CODE_PLAN_KEY", None),
            ("MINIMAX_CODING_API_KEY", None),
            ("JT_MINIMAX_TEST_KEY", Some("sk-configured")),
        ])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;
    let id = mcp
        .send_request(
            "model/list",
            Some(serde_json::json!({ "provider": "minimax" })),
        )
        .await?;
    let list: codex_app_server_protocol::ModelListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(
        list.data
            .into_iter()
            .map(|model| model.id)
            .collect::<Vec<_>>(),
        vec!["MiniMax-live"]
    );
    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        requests[0]
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("sk-configured")
    );
    assert!(!requests[0].headers.contains_key("authorization"));
    Ok(())
}
