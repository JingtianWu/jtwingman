//! Keys stored before the credential profiles move into them when the app-server starts.

use std::time::Duration;

use anyhow::Result;
use anyhow::bail;
use app_test_support::TestAppServer;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn old_keys_are_in_the_profiles_after_start() -> Result<()> {
    let codex_home = TempDir::new()?;
    std::fs::write(
        codex_home.path().join("config.toml"),
        r#"
model = "gpt-5.6-terra"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "danger-full-access"
[model_providers.mock_provider]
name = "Mock provider for test"
base_url = "http://127.0.0.1:0/v1"
wire_api = "responses"
[model_providers.custom_a]
name = "Custom A"
base_url = "http://127.0.0.1:0/v1"
key = { kind = "api_key", credential = "work-key" }
[model_providers.custom_b]
name = "Custom B"
base_url = "http://127.0.0.1:0/v1"
key = { kind = "api_key", credential = "work-key" }
"#,
    )?;
    std::fs::write(
        codex_home.path().join("auth.json"),
        r#"{"OPENAI_API_KEY":"sk-old-openai"}"#,
    )?;
    std::fs::create_dir_all(codex_home.path().join("credentials"))?;
    std::fs::write(
        codex_home.path().join("credentials").join("anthropic.json"),
        r#"{"key":"sk-ant-old"}"#,
    )?;
    std::fs::write(
        codex_home.path().join("credentials").join("work-key.json"),
        r#"{"key":"sk-custom-old"}"#,
    )?;
    let _mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_READ_TIMEOUT)
        .await?;

    let profiles = ProfileStore::new(codex_home.path()).load()?;
    let key = |profile: &str| match profiles.profiles.get(profile) {
        Some(ProfileCredential::ApiKey { key, .. }) => Some(key.clone()),
        _ => None,
    };
    assert_eq!(
        (key("openai:default"), key("anthropic:default")),
        (
            Some("sk-old-openai".to_string()),
            Some("sk-ant-old".to_string())
        )
    );
    assert_eq!(
        (key("custom_a:default"), key("custom_b:default")),
        (
            Some("sk-custom-old".to_string()),
            Some("sk-custom-old".to_string())
        )
    );
    assert!(!profiles.profiles.contains_key("work-key:default"));
    assert!(!codex_home.path().join("credentials/work-key.json").exists());
    if codex_home.path().join("auth.json").exists() {
        bail!("auth.json was not removed after its key moved");
    }
    Ok(())
}
