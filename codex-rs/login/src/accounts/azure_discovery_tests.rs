use std::os::unix::fs::PermissionsExt;

use pretty_assertions::assert_eq;
use serial_test::serial;

use super::*;

const CLI_ENV: &str = "CODEX_AZURE_CLI";

/// An az running `script` (a shell `case` on its arguments).
fn fake_az(dir: &std::path::Path, script: &str) -> std::path::PathBuf {
    let path = dir.join("az");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))
        .unwrap_or_else(|error| panic!("{error}"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| panic!("{error}"));
    path
}

#[test]
fn the_device_code_is_read_from_azs_message() {
    assert_eq!(
        parse_device_code(
            "WARNING: To sign in, use a web browser to open the page https://microsoft.com/devicelogin and enter the code ABCD1234 to authenticate."
        ),
        Some((
            "https://microsoft.com/devicelogin".to_string(),
            "ABCD1234".to_string()
        ))
    );
    assert_eq!(
        parse_device_code("Retrieving tenants and subscriptions"),
        None
    );
}

#[test]
fn tenant_errors_and_the_tenants_they_name_are_recognized() {
    let message = "AADSTS50076: MFA required. Tenants: 11111111-2222-3333-4444-555555555555 'Contoso', 11111111-2222-3333-4444-555555555555";
    assert!(is_tenant_error(message));
    assert!(is_tenant_error(
        "No subscriptions found for user@contoso.com."
    ));
    assert!(!is_tenant_error("network unreachable"));
    assert_eq!(
        tenant_suggestions(message),
        vec!["11111111-2222-3333-4444-555555555555".to_string()]
    );
}

#[tokio::test]
#[serial(azure_cli)]
async fn resources_and_their_succeeded_deployments_are_listed() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let az = fake_az(
        dir.path(),
        r#"case "$*" in
  *"account deployment list"*"-n team-ai"*) echo '[{"name":"gpt","modelName":"gpt-5.4","modelVersion":"1","state":"Succeeded"},{"name":"new","modelName":"gpt-5.5","state":"Creating"}]';;
  *"account list --subscription sub-1"*) echo '[
    {"id":"/a","name":"team-ai","kind":"AIServices","location":"eastus","resourceGroup":"rg","endpoint":"https://ignored","customSubdomain":"team-ai"},
    {"id":"/b","name":"legacy","kind":"OpenAI","resourceGroup":"rg","endpoint":"https://legacy.openai.azure.com/"},
    {"id":"/c","name":"speech","kind":"SpeechServices","resourceGroup":"rg","endpoint":"https://speech"},
    {"id":"/d","name":"orphan","kind":"OpenAI","endpoint":"https://orphan.openai.azure.com/"}]';;
  *) exit 1;;
esac"#,
    );
    // SAFETY: the tests that change the environment run one at a time.
    unsafe { std::env::set_var(CLI_ENV, &az) };
    let resources = list_foundry_resources(Some("sub-1")).await;
    let deployments = match resources.first() {
        Some(resource) => list_resource_deployments(resource, Some("sub-1")).await,
        None => Vec::new(),
    };
    unsafe { std::env::remove_var(CLI_ENV) };
    let endpoints: Vec<_> = resources
        .iter()
        .map(|resource| resource.endpoint.as_str())
        .collect();
    assert_eq!(
        endpoints,
        vec![
            "https://team-ai.services.ai.azure.com",
            "https://legacy.openai.azure.com"
        ]
    );
    assert_eq!(
        deployments,
        vec![AzDeployment {
            name: "gpt".to_string(),
            model_name: Some("gpt-5.4".to_string()),
            model_version: Some("1".to_string()),
            state: Some("Succeeded".to_string()),
        }]
    );
}

#[tokio::test]
#[serial(azure_cli)]
async fn a_device_login_shows_its_code_then_waits_for_az() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let az = fake_az(
        dir.path(),
        r#"echo "args: $*" > "$(dirname "$0")/args"
echo "To sign in, use a web browser to open the page https://microsoft.com/devicelogin and enter the code XYZ98765 to authenticate." >&2
sleep 0.2
[ -n "$FAIL" ] && { echo "ERROR: AADSTS50020: user not found in tenant" >&2; exit 1; }
echo '[]'"#,
    );
    // SAFETY: the tests that change the environment run one at a time.
    unsafe { std::env::set_var(CLI_ENV, &az) };
    let login = start_device_login(Some("contoso.onmicrosoft.com")).await;
    let login = login.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        (login.verification_url.as_str(), login.user_code.as_str()),
        ("https://microsoft.com/devicelogin", "XYZ98765")
    );
    let finished = login.wait().await;
    unsafe { std::env::set_var("FAIL", "1") };
    let failed = match start_device_login(None).await {
        Ok(login) => login.wait().await,
        Err(error) => Err(error),
    };
    unsafe {
        std::env::remove_var("FAIL");
        std::env::remove_var(CLI_ENV);
    }
    assert!(finished.is_ok(), "{finished:?}");
    assert_eq!(
        failed.map_err(|error| error.to_string()),
        Err("az login exited with code 1: To sign in, use a web browser to open the page https://microsoft.com/devicelogin and enter the code XYZ98765 to authenticate.\nERROR: AADSTS50020: user not found in tenant".to_string())
    );
    let args = std::fs::read_to_string(dir.path().join("args")).unwrap_or_default();
    assert_eq!(args.trim(), "args: login --use-device-code");
}
