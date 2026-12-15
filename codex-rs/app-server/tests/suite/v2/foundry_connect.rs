//! Connecting Microsoft Foundry over `account/login/start`: Entra ID through a shell script
//! standing in for the Azure CLI (device-code login, subscription, resource and deployments),
//! with a local server standing in for the resource's connection test, and an API key with the
//! resource and deployment entered. The deployments are then the provider's models.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::LoginAccountResponse;
use codex_app_server_protocol::ModelListResponse;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// An az that is signed out until `az login` runs, with one subscription, one Azure OpenAI
/// resource at `endpoint` and two deployments.
fn stand_in_az(dir: &Path, endpoint: &str) -> Result<PathBuf> {
    let path = dir.join("az");
    let state = dir.join("signed-in");
    std::fs::write(
        &path,
        format!(
            r#"#!/bin/sh
case "$*" in
  "version --output none") exit 0;;
  login*) echo "To sign in, use a web browser to open the page https://microsoft.com/devicelogin and enter the code FOUNDRY42 to authenticate." >&2; sleep 0.2; touch '{state}'; echo '[]';;
  "account show"*) [ -f '{state}' ] || {{ echo "ERROR: Please run 'az login' to setup account." >&2; exit 1; }}; echo '{{"name":"Dev","id":"sub-1","tenantId":"tenant-1","user":{{"name":"dev@contoso.com"}},"state":"Enabled","isDefault":true}}';;
  "account list"*) echo '[{{"name":"Dev","id":"sub-1","tenantId":"tenant-1","state":"Enabled","isDefault":true}},{{"name":"Old","id":"sub-0","tenantId":"tenant-1","state":"Disabled"}}]';;
  *"deployment list"*) echo '[{{"name":"prod-gpt","modelName":"gpt-5.4","state":"Succeeded"}},{{"name":"team-claude","modelName":"claude-fable-5","state":"Succeeded"}}]';;
  "cognitiveservices account list"*) echo '[{{"id":"/r","name":"legacy","kind":"OpenAI","resourceGroup":"rg","endpoint":"{endpoint}/"}}]';;
  *get-access-token*) printf '{{"accessToken":"entra-token","expires_on":%s}}' $(( $(date +%s) + 3600 ));;
  *) echo "unexpected: $*" >&2; exit 1;;
esac
"#,
            state = state.display()
        ),
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

async fn server(codex_home: &Path, az: &Path) -> Result<TestAppServer> {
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
    let az = az.to_string_lossy().to_string();
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .with_env_overrides(&[("CODEX_AZURE_CLI", Some(az.as_str()))])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await
}

async fn completed(mcp: &mut TestAppServer) -> Result<(Option<String>, bool, Option<String>)> {
    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/login/completed"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountLoginCompleted(completed) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    Ok((completed.login_id, completed.success, completed.error))
}

fn foundry_metadata(codex_home: &Path, profile_id: &str) -> Result<(String, Value)> {
    let profiles = ProfileStore::new(codex_home).load()?;
    let Some(ProfileCredential::ApiKey { key, metadata, .. }) = profiles.profiles.get(profile_id)
    else {
        bail!("no {profile_id} profile");
    };
    let mut metadata = json!(metadata);
    if let Some(deployments) = metadata["deployments"].as_str() {
        metadata["deployments"] = serde_json::from_str(deployments)?;
    }
    Ok((key.clone(), metadata))
}

#[tokio::test]
async fn foundry_connects_through_the_azure_cli_or_a_key_and_lists_its_deployments() -> Result<()> {
    let resource = MockServer::start().await;
    // The connection test, signed with the Entra ID token.
    Mock::given(method("POST"))
        .and(path("/openai/v1/responses"))
        .and(header("authorization", "Bearer entra-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "resp" })))
        .expect(1)
        .mount(&resource)
        .await;
    let codex_home = TempDir::new()?;
    let tools = TempDir::new()?;
    let az = stand_in_az(tools.path(), &resource.uri())?;
    let mut mcp = server(codex_home.path(), &az).await?;

    let id = mcp
        .send_request("modelProvider/list", Some(json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let foundry = list
        .data
        .iter()
        .find(|provider| provider.id == "microsoft-foundry")
        .expect("Foundry is listed");
    assert_eq!(
        foundry
            .connect_methods
            .iter()
            .map(|method| (
                method.id.as_str(),
                method.kind,
                method
                    .fields
                    .iter()
                    .map(|field| (field.id.as_str(), field.optional))
                    .collect::<Vec<_>>()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "microsoft-foundry-entra",
                ModelProviderConnectKind::Cloud,
                vec![
                    ("endpoint", true),
                    ("deployment", true),
                    ("modelName", true),
                    ("subscription", true),
                    ("tenant", true)
                ]
            ),
            (
                "microsoft-foundry-apikey",
                ModelProviderConnectKind::ApiKey,
                vec![
                    ("endpoint", false),
                    ("deployment", false),
                    ("modelName", true)
                ]
            ),
        ]
    );

    // Entra ID: az is signed out, so the response carries its device code.
    let id = mcp
        .send_request(
            "account/login/start",
            Some(json!({
                "type": "cloud",
                "provider": "microsoft-foundry",
                "connectMethod": "microsoft-foundry-entra",
            })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let LoginAccountResponse::Cloud {
        login_id,
        verification_url,
        user_code,
    } = response
    else {
        bail!("unexpected login response: {response:?}");
    };
    assert_eq!(
        (verification_url.as_deref(), user_code.as_deref()),
        (Some("https://microsoft.com/devicelogin"), Some("FOUNDRY42"))
    );
    assert_eq!(completed(&mut mcp).await?, (Some(login_id), true, None));
    let (key, metadata) = foundry_metadata(codex_home.path(), "microsoft-foundry:entra")?;
    assert_eq!(key, "__entra_id_dynamic__");
    assert_eq!(
        metadata,
        json!({
            "authMethod": "entra-id",
            "endpoint": resource.uri(),
            "modelId": "prod-gpt",
            "api": "openai-responses",
            "modelName": "gpt-5.4",
            "deployments": [
                { "name": "prod-gpt", "modelName": "gpt-5.4", "api": "openai-responses" },
                { "name": "team-claude", "modelName": "claude-fable-5", "api": "anthropic-messages" },
            ],
            "subscriptionId": "sub-1",
            "subscriptionName": "Dev",
            "tenantId": "tenant-1",
        })
    );
    let id = mcp
        .send_request(
            "model/list",
            Some(json!({ "provider": "microsoft-foundry" })),
        )
        .await?;
    let models: ModelListResponse = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(
        models
            .data
            .iter()
            .map(|model| (model.id.as_str(), model.display_name.as_str()))
            .collect::<Vec<_>>(),
        vec![("prod-gpt", "gpt-5.4"), ("team-claude", "claude-fable-5")]
    );

    // An API key with its resource and deployment comes first after.
    let id = mcp
        .send_request(
            "account/login/start",
            Some(json!({
                "type": "apiKey",
                "provider": "microsoft-foundry",
                "apiKey": "azure-key",
                "connectMethod": "microsoft-foundry-apikey",
                "fields": { "endpoint": "https://team.services.ai.azure.com", "deployment": "llama", "modelName": "Llama-4-Maverick" },
            })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(response, LoginAccountResponse::ApiKey {});
    let (key, metadata) = foundry_metadata(codex_home.path(), "microsoft-foundry:default")?;
    assert_eq!(
        (
            key.as_str(),
            metadata["api"].clone(),
            metadata["deployments"].clone()
        ),
        (
            "azure-key",
            json!("openai-completions"),
            json!([{ "name": "llama", "modelName": "Llama-4-Maverick", "api": "openai-completions" }])
        )
    );
    let profiles = ProfileStore::new(codex_home.path()).load()?;
    assert_eq!(
        profiles.order.get("microsoft-foundry").cloned(),
        Some(vec![
            "microsoft-foundry:default".to_string(),
            "microsoft-foundry:entra".to_string()
        ])
    );
    Ok(())
}

#[tokio::test]
async fn a_foundry_key_without_its_deployment_is_refused() -> Result<()> {
    let codex_home = TempDir::new()?;
    let tools = TempDir::new()?;
    let az = stand_in_az(tools.path(), "https://unused.openai.azure.com")?;
    let mut mcp = server(codex_home.path(), &az).await?;
    let id = mcp
        .send_request(
            "account/login/start",
            Some(json!({
                "type": "apiKey",
                "provider": "microsoft-foundry",
                "apiKey": "azure-key",
                "fields": { "endpoint": "https://team.services.ai.azure.com" },
            })),
        )
        .await?;
    let error = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_error_message(codex_app_server_protocol::RequestId::Integer(id)),
    )
    .await??;
    assert_eq!(error.error.message, "Deployment name is required");
    Ok(())
}

#[tokio::test]
async fn manual_entra_deployments_keep_the_model_and_probe_its_api() -> Result<()> {
    for (model, api, request_path, thinking) in [
        ("gpt-5.4", "openai-responses", "/openai/v1/responses", false),
        (
            "claude-fable-5",
            "anthropic-messages",
            "/anthropic/v1/messages",
            true,
        ),
        (
            "claude-mythos-preview",
            "anthropic-messages",
            "/anthropic/v1/messages",
            true,
        ),
        (
            "claude-haiku-4-5",
            "anthropic-messages",
            "/anthropic/v1/messages",
            false,
        ),
    ] {
        let resource = MockServer::start().await;
        let mut body = if api == "openai-responses" {
            json!({ "model": "team-model", "input": "hi", "max_output_tokens": 16 })
        } else {
            json!({ "model": "team-model", "messages": [{ "role": "user", "content": "hi" }], "max_tokens": 1 })
        };
        if thinking {
            body["thinking"] = json!({ "type": "adaptive" });
        }
        Mock::given(method("POST"))
            .and(path(request_path))
            .and(header("authorization", "Bearer entra-token"))
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&resource)
            .await;
        let codex_home = TempDir::new()?;
        let tools = TempDir::new()?;
        let az = stand_in_az(tools.path(), &resource.uri())?;
        std::fs::write(
            &az,
            r#"#!/bin/sh
case "$*" in
  "version --output none") exit 0;;
  "account show"*) echo '{"name":"Tenant","id":"tenant","tenantId":"11111111-2222-3333-4444-555555555555"}';;
  "account list"*) echo '[]';;
  *get-access-token*"--tenant 11111111-2222-3333-4444-555555555555") printf '{"accessToken":"entra-token","expires_on":%s}' $(( $(date +%s) + 3600 ));;
  *) exit 1;;
esac
"#,
        )?;
        let mut mcp = server(codex_home.path(), &az).await?;
        let id = mcp.send_request("account/login/start", Some(json!({
            "type": "cloud", "provider": "microsoft-foundry",
            "fields": { "endpoint": resource.uri(), "deployment": "team-model", "modelName": model }
        }))).await?;
        let response: LoginAccountResponse =
            timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
        let LoginAccountResponse::Cloud {
            login_id,
            verification_url,
            user_code,
        } = response
        else {
            bail!("unexpected login response: {response:?}");
        };
        assert_eq!((verification_url, user_code), (None, None));
        assert_eq!(completed(&mut mcp).await?, (Some(login_id), true, None));
        let (_, metadata) = foundry_metadata(codex_home.path(), "microsoft-foundry:entra")?;
        assert_eq!(
            metadata["deployments"],
            json!([{ "name": "team-model", "modelName": model, "api": api }])
        );
    }
    Ok(())
}

#[tokio::test]
async fn tenant_login_errors_before_and_after_the_code_offer_a_scoped_retry() -> Result<()> {
    for emit_code in [false, true] {
        let codex_home = TempDir::new()?;
        let tools = TempDir::new()?;
        let az = stand_in_az(tools.path(), "https://unused.openai.azure.com")?;
        let code = if emit_code {
            "echo 'To sign in, open the page https://microsoft.com/devicelogin and enter the code RETRY123 to authenticate.' >&2"
        } else {
            "true"
        };
        std::fs::write(
            &az,
            format!(
                r#"#!/bin/sh
case "$*" in
  "version --output none") exit 0;;
  "account show"*) exit 1;;
  login*) {code}; echo "AADSTS50076: MFA required. Tenant 11111111-2222-3333-4444-555555555555 'Contoso'" >&2; exit 1;;
  *) exit 1;;
esac
"#
            ),
        )?;
        let mut mcp = server(codex_home.path(), &az).await?;
        let id = mcp
            .send_request(
                "account/login/start",
                Some(json!({
                    "type": "cloud", "provider": "microsoft-foundry"
                })),
            )
            .await?;
        let error = if emit_code {
            let response: LoginAccountResponse =
                timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
            let LoginAccountResponse::Cloud { login_id, .. } = response else {
                bail!("unexpected login response: {response:?}");
            };
            let (completed_id, success, error) = completed(&mut mcp).await?;
            assert_eq!((completed_id, success), (Some(login_id), false));
            error.expect("login error")
        } else {
            timeout(
                DEFAULT_READ_TIMEOUT,
                mcp.read_stream_until_error_message(codex_app_server_protocol::RequestId::Integer(
                    id,
                )),
            )
            .await??
            .error
            .message
        };
        assert_eq!(
            error,
            "Azure login needs a tenant-scoped retry. This often happens when your tenant requires MFA or your account has no Azure subscriptions. Enter your Azure tenant ID and connect again. Suggested tenants: 11111111-2222-3333-4444-555555555555."
        );
        assert!(
            ProfileStore::new(codex_home.path())
                .load()?
                .profiles
                .is_empty()
        );
    }
    Ok(())
}
