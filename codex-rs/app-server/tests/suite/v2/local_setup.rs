//! Setting up a model that runs on this machine (Apple Foundation Models) over
//! `account/login/start` `local`, with a shell script standing in for the Swift helper.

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
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(10);

fn stand_in(dir: &Path, info: &str) -> Result<PathBuf> {
    let path = dir.join("helper");
    std::fs::write(&path, format!("#!/bin/sh\necho '{info}'\n"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

async fn server(codex_home: &Path, helper: &Path) -> Result<TestAppServer> {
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
    let helper = helper.to_string_lossy().to_string();
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .with_env_overrides(&[("CODEX_APPLE_FM_HELPER", Some(helper.as_str()))])
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await
}

/// Starts the setup and returns its end: whether it succeeded and its error.
async fn set_up(mcp: &mut TestAppServer) -> Result<(bool, Option<String>)> {
    let id = mcp
        .send_request(
            "account/login/start",
            Some(serde_json::json!({ "type": "local", "provider": "apple-fm" })),
        )
        .await?;
    let response: LoginAccountResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let LoginAccountResponse::Local { login_id } = response else {
        bail!("unexpected login response: {response:?}");
    };
    let note = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_notification_message("account/login/completed"),
    )
    .await??;
    let parsed: ServerNotification = note.try_into()?;
    let ServerNotification::AccountLoginCompleted(completed) = parsed else {
        bail!("unexpected notification: {parsed:?}");
    };
    assert_eq!(completed.login_id, Some(login_id));
    Ok((completed.success, completed.error))
}

#[tokio::test]
async fn the_on_device_model_is_set_up_on_this_mac_and_then_listed() -> Result<()> {
    let codex_home = TempDir::new()?;
    let helpers = TempDir::new()?;
    let helper = stand_in(
        helpers.path(),
        r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":16384}"#,
    )?;
    let mut mcp = server(codex_home.path(), &helper).await?;

    let id = mcp
        .send_request("modelProvider/list", Some(serde_json::json!({})))
        .await?;
    let list: ModelProviderListResponse =
        timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    let apple = list.data.iter().find(|provider| provider.id == "apple-fm");
    assert_eq!(
        apple.map(|provider| {
            provider
                .connect_methods
                .iter()
                .map(|method| (method.id.as_str(), method.kind, method.featured))
                .collect::<Vec<_>>()
        }),
        Some(vec![("apple-fm", ModelProviderConnectKind::Local, true)])
    );

    assert_eq!(set_up(&mut mcp).await?, (true, None));
    let id = mcp
        .send_request(
            "model/list",
            Some(serde_json::json!({ "provider": "apple-fm" })),
        )
        .await?;
    let models: ModelListResponse = timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
    assert_eq!(
        models
            .data
            .iter()
            .map(|model| (model.id.as_str(), model.display_name.as_str()))
            .collect::<Vec<_>>(),
        vec![("system", "Apple Intelligence")]
    );
    Ok(())
}

#[tokio::test]
async fn local_setup_is_offered_only_for_a_detected_usable_model() -> Result<()> {
    let codex_home = TempDir::new()?;
    let helpers = TempDir::new()?;
    let helper = stand_in(helpers.path(), "{}")?;
    let mut mcp = server(codex_home.path(), &helper).await?;

    for (info, offered) in [
        (
            r#"{"available":false,"modelName":"Apple Intelligence","contextWindow":8192}"#,
            false,
        ),
        (
            r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":8191}"#,
            false,
        ),
        (r#"{"error":"Model probe failed"}"#, false),
        (
            r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":8192}"#,
            true,
        ),
        (
            r#"{"available":false,"modelName":"Apple Intelligence","contextWindow":0}"#,
            false,
        ),
    ] {
        stand_in(helpers.path(), info)?;
        let id = mcp
            .send_request("modelProvider/list", Some(serde_json::json!({})))
            .await?;
        let list: ModelProviderListResponse =
            timeout(DEFAULT_READ_TIMEOUT, mcp.read_response(id)).await??;
        let apple = list
            .data
            .iter()
            .find(|provider| provider.id == "apple-fm")
            .expect("Apple provider");
        assert_eq!(
            apple
                .connect_methods
                .iter()
                .map(|method| method.kind)
                .collect::<Vec<_>>(),
            if offered {
                vec![ModelProviderConnectKind::Local]
            } else {
                Vec::new()
            },
            "{info}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_model_with_too_little_context_is_refused() -> Result<()> {
    let codex_home = TempDir::new()?;
    let helpers = TempDir::new()?;
    let helper = stand_in(
        helpers.path(),
        r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":4096}"#,
    )?;
    let mut mcp = server(codex_home.path(), &helper).await?;
    let (success, error) = set_up(&mut mcp).await?;
    assert!(!success);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("requires at least 8192")),
        "{error:?}"
    );
    Ok(())
}
