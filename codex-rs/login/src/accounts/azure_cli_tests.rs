use std::os::unix::fs::PermissionsExt;

use pretty_assertions::assert_eq;
use serial_test::serial;

use super::*;

#[test]
fn token_arguments_name_the_scope_or_resource_and_the_account() {
    let to_strings = |args: &[&str]| args.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        access_token_args(&TokenRequest::default()),
        to_strings(&[
            "account",
            "get-access-token",
            "--resource",
            COGNITIVE_SERVICES_RESOURCE,
            "--output",
            "json",
        ])
    );
    // A subscription is named over a tenant.
    assert_eq!(
        access_token_args(&TokenRequest {
            scope: Some(FOUNDRY_ANTHROPIC_SCOPE.to_string()),
            subscription_id: Some("sub".to_string()),
            tenant_id: Some("tenant".to_string()),
        }),
        to_strings(&[
            "account",
            "get-access-token",
            "--scope",
            FOUNDRY_ANTHROPIC_SCOPE,
            "--output",
            "json",
            "--subscription",
            "sub",
        ])
    );
    assert_eq!(
        access_token_args(&TokenRequest {
            tenant_id: Some("tenant".to_string()),
            ..TokenRequest::default()
        })[6..],
        to_strings(&["--tenant", "tenant"])
    );
}

#[test]
fn az_errors_are_told_as_what_to_do() {
    assert_eq!(
        summarize_az_error("ERROR: Please run 'az login' to setup account."),
        "Azure CLI is not logged in. Run `az login --use-device-code`."
    );
    assert_eq!(
        summarize_az_error("ERROR: AADSTS50020: User account does not exist in tenant"),
        "Azure CLI could not use that tenant. Verify the tenant ID or tenant domain and try `az login --tenant <tenant>`."
    );
    assert_eq!(
        summarize_az_error("ERROR: AADSTS700016: application not found"),
        "Azure login failed for the selected tenant. Re-run `az login --use-device-code` and confirm the tenant is correct."
    );
    assert_eq!(summarize_az_error("  something\n  else "), "something else");
    assert_eq!(summarize_az_error(&"x".repeat(400)).len(), 300);
}

#[test]
fn a_token_expires_when_az_says_or_after_the_fallback_lifetime() {
    let token = |expires_on: Option<i64>, local: Option<&str>| AzAccessToken {
        access_token: "t".to_string(),
        expires_on_local: local.map(str::to_string),
        expires_on,
    };
    assert_eq!(
        expires_at(&token(Some(1_800_000_000), None), 0),
        1_800_000_000_000
    );
    let local = Local
        .with_ymd_and_hms(2026, 10, 13, 15, 4, 5)
        .earliest()
        .map(|time| time.timestamp_millis());
    assert_eq!(
        Some(expires_at(
            &token(None, Some("2026-10-13 15:04:05.000000")),
            0
        )),
        local
    );
    assert_eq!(
        expires_at(&token(None, Some("soon")), 1_000),
        1_000 + 55 * 60 * 1000
    );
}

/// An az that prints a token expiring `expires_in` seconds from now and counts its runs.
fn fake_az(dir: &std::path::Path, expires_in: i64) -> std::path::PathBuf {
    let script = dir.join("az");
    let count = dir.join("runs");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho run >> '{}'\nnow=$(date +%s)\nprintf '{{\"accessToken\":\"token-%s\",\"expires_on\":%s}}' \"$*\" $((now + {expires_in}))\n",
            count.display()
        ),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| panic!("{error}"));
    script
}

fn runs(dir: &std::path::Path) -> usize {
    std::fs::read_to_string(dir.join("runs"))
        .map(|text| text.lines().count())
        .unwrap_or_default()
}

#[tokio::test]
#[serial(azure_cli)]
async fn tokens_are_reused_until_five_minutes_before_they_expire() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let lasting = TokenRequest {
        subscription_id: Some("lasting".to_string()),
        ..TokenRequest::default()
    };
    let expiring = TokenRequest {
        subscription_id: Some("expiring".to_string()),
        ..TokenRequest::default()
    };
    // SAFETY: the tests that change the environment run one at a time.
    unsafe { std::env::set_var(AZURE_CLI_ENV, fake_az(dir.path(), 3600)) };
    let first = access_token(&lasting).await;
    let second = access_token(&lasting).await;
    unsafe { std::env::set_var(AZURE_CLI_ENV, fake_az(dir.path(), 60)) };
    let third = access_token(&expiring).await;
    let fourth = access_token(&expiring).await;
    unsafe { std::env::remove_var(AZURE_CLI_ENV) };

    let first = first.unwrap_or_else(|error| panic!("{error}"));
    assert!(first.contains("--subscription lasting"), "{first}");
    assert_eq!(second.ok(), Some(first));
    assert!(third.is_ok() && fourth.is_ok());
    // One run for the lasting token, two for the one inside the refresh margin.
    assert_eq!(runs(dir.path()), 3);
}

#[tokio::test]
#[serial(azure_cli)]
async fn a_failed_az_run_says_what_to_do() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let script = dir.path().join("az");
    std::fs::write(
        &script,
        "#!/bin/sh\necho \"ERROR: Please run 'az login' to setup account.\" >&2\nexit 1\n",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| panic!("{error}"));
    // SAFETY: the tests that change the environment run one at a time.
    unsafe { std::env::set_var(AZURE_CLI_ENV, &script) };
    let result = access_token(&TokenRequest {
        tenant_id: Some("failing".to_string()),
        ..TokenRequest::default()
    })
    .await;
    let account = logged_in_account().await;
    unsafe { std::env::remove_var(AZURE_CLI_ENV) };
    assert_eq!(
        result.map_err(|error| error.to_string()),
        Err("Failed to refresh Azure Entra ID token via az CLI: Azure CLI is not logged in. Run `az login --use-device-code`.".to_string())
    );
    assert_eq!(account, None);
}
