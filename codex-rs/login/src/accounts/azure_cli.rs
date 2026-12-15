//! The Azure CLI (`az`) as Microsoft Foundry's Entra ID sign-in uses it: the signed-in account and
//! its subscriptions, and access tokens for Foundry, cached and refreshed five minutes before they
//! expire.

use std::ffi::OsString;
use std::io;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::Local;
use chrono::NaiveDateTime;
use chrono::TimeZone;
use serde::Deserialize;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::profiles::now_ms;

/// The resource Foundry's OpenAI APIs take tokens for.
pub const COGNITIVE_SERVICES_RESOURCE: &str = "https://cognitiveservices.azure.com";
/// The scope Foundry's Anthropic API takes tokens for.
pub const FOUNDRY_ANTHROPIC_SCOPE: &str = "https://ai.azure.com/.default";
/// Another `az` to run, for tests.
const AZURE_CLI_ENV: &str = "CODEX_AZURE_CLI";
const AZ_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;
/// How long a token lasts when az names no expiry.
const TOKEN_FALLBACK_LIFETIME_MS: i64 = 55 * 60 * 1000;
/// Settled tokens kept across accounts.
const TOKEN_CACHE_MAX_ENTRIES: usize = 128;

/// An Azure subscription the signed-in account can use.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzAccount {
    pub name: String,
    pub id: String,
    #[serde(default)]
    pub tenant_id: Option<String>,
    #[serde(default)]
    pub user: Option<AzUser>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AzUser {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Deserialize)]
struct AzAccessToken {
    #[serde(rename = "accessToken")]
    access_token: String,
    /// Local time, as az prints it.
    #[serde(default, rename = "expiresOn")]
    expires_on_local: Option<String>,
    /// Seconds since the epoch, in newer releases.
    #[serde(default, rename = "expires_on")]
    expires_on: Option<i64>,
}

/// Which token to ask for: Foundry's Anthropic scope or its OpenAI resource, for a
/// subscription or a tenant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TokenRequest {
    pub scope: Option<String>,
    pub subscription_id: Option<String>,
    pub tenant_id: Option<String>,
}

pub(super) fn az_program() -> OsString {
    std::env::var_os(AZURE_CLI_ENV)
        .filter(|program| !program.is_empty())
        .unwrap_or_else(|| OsString::from("az"))
}

/// What went wrong with az, in words the user can act on.
pub fn summarize_az_error(raw: &str) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = normalized.to_ascii_lowercase();
    if normalized.is_empty() {
        return String::new();
    }
    if lower.contains("not recognized")
        || lower.contains("enoent")
        || lower.contains("no such file")
    {
        return "Azure CLI (az) is not installed or not on PATH.".to_string();
    }
    if lower.contains("az login") {
        return "Azure CLI is not logged in. Run `az login --use-device-code`.".to_string();
    }
    if lower.contains("subscription")
        && ["could not be found", "does not exist", "no subscriptions"]
            .iter()
            .any(|marker| lower.contains(marker))
    {
        return "Azure CLI could not find an accessible subscription. Check the selected subscription or tenant access.".to_string();
    }
    if lower.contains("tenant")
        && ["not found", "invalid", "doesn't exist", "does not exist"]
            .iter()
            .any(|marker| lower.contains(marker))
    {
        return "Azure CLI could not use that tenant. Verify the tenant ID or tenant domain and try `az login --tenant <tenant>`.".to_string();
    }
    if lower.contains("aadsts")
        && lower
            .split("aadsts")
            .skip(1)
            .any(|rest| rest.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
    {
        return "Azure login failed for the selected tenant. Re-run `az login --use-device-code` and confirm the tenant is correct.".to_string();
    }
    normalized.chars().take(300).collect()
}

/// Runs az with `args` and returns what it printed.
pub async fn run_az(args: &[String]) -> io::Result<String> {
    let mut command = Command::new(az_program());
    command.args(args).kill_on_drop(true);
    let output = match tokio::time::timeout(AZ_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::other(
                "Azure CLI (az) is not installed. Install it from https://learn.microsoft.com/cli/azure/install-azure-cli",
            ));
        }
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err(io::Error::other("az timed out after 30 seconds")),
    };
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let details = summarize_az_error(&format!("{stderr} {stdout}"));
    Err(io::Error::other(if details.is_empty() {
        format!(
            "az {} failed",
            args.first().map(String::as_str).unwrap_or_default()
        )
    } else {
        details
    }))
}

fn parse_json<T: for<'de> Deserialize<'de>>(raw: &str, label: &str) -> io::Result<T> {
    serde_json::from_str(raw)
        .map_err(|_| io::Error::other(format!("Azure CLI returned malformed {label} JSON.")))
}

/// Whether az is installed.
pub async fn is_installed() -> bool {
    run_az(&["version", "--output", "none"].map(String::from))
        .await
        .is_ok()
}

/// The account az is signed in to, when it is.
pub async fn logged_in_account() -> Option<AzAccount> {
    let args = ["account", "show", "--output", "json"].map(String::from);
    let raw = run_az(&args).await.ok()?;
    parse_json(&raw, "account").ok()
}

/// The enabled subscriptions of the signed-in account.
pub async fn list_subscriptions() -> Vec<AzAccount> {
    let args = ["account", "list", "--output", "json", "--all"].map(String::from);
    let Ok(raw) = run_az(&args).await else {
        return Vec::new();
    };
    parse_json::<Vec<AzAccount>>(&raw, "subscriptions")
        .map(|subscriptions| {
            subscriptions
                .into_iter()
                .filter(|subscription| subscription.state.as_deref() == Some("Enabled"))
                .collect()
        })
        .unwrap_or_default()
}

/// `az account get-access-token`'s arguments for `request`.
pub fn access_token_args(request: &TokenRequest) -> Vec<String> {
    let mut args = vec!["account".to_string(), "get-access-token".to_string()];
    match &request.scope {
        Some(scope) => args.extend(["--scope".to_string(), scope.clone()]),
        None => args.extend([
            "--resource".to_string(),
            COGNITIVE_SERVICES_RESOURCE.to_string(),
        ]),
    }
    args.extend(["--output".to_string(), "json".to_string()]);
    if let Some(subscription) = &request.subscription_id {
        args.extend(["--subscription".to_string(), subscription.clone()]);
    } else if let Some(tenant) = &request.tenant_id {
        args.extend(["--tenant".to_string(), tenant.clone()]);
    }
    args
}

/// When a token az printed expires, in epoch milliseconds: its epoch seconds, else its local
/// time, else the fallback lifetime from `now`.
fn expires_at(token: &AzAccessToken, now: i64) -> i64 {
    if let Some(seconds) = token.expires_on {
        return seconds.saturating_mul(1000);
    }
    token
        .expires_on_local
        .as_deref()
        .and_then(|text| {
            NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .and_then(|local| Local.from_local_datetime(&local).earliest())
                .map(|time| time.timestamp_millis())
                .or_else(|| {
                    chrono::DateTime::parse_from_rfc3339(text.trim())
                        .ok()
                        .map(|time| time.timestamp_millis())
                })
        })
        .unwrap_or(now + TOKEN_FALLBACK_LIFETIME_MS)
}

struct CachedToken {
    token: String,
    expires_at: i64,
}

/// Settled tokens, in the order they were last used.
static TOKENS: LazyLock<std::sync::Mutex<Vec<(TokenRequest, CachedToken)>>> =
    LazyLock::new(|| std::sync::Mutex::new(Vec::new()));
/// One az run at a time, so concurrent requests share the token it fetches.
static REFRESH: Semaphore = Semaphore::const_new(1);

/// The cached token for `request` while it has more than five minutes left; a hit becomes the
/// most recently used.
fn cached_token(request: &TokenRequest, now: i64) -> Option<String> {
    let mut tokens = TOKENS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = tokens.iter().position(|(key, _)| key == request)?;
    let (key, cached) = tokens.remove(index);
    if cached.expires_at <= now + TOKEN_REFRESH_MARGIN_MS {
        return None;
    }
    let token = cached.token.clone();
    tokens.push((key, cached));
    Some(token)
}

/// An access token for `request`, from the cache while it has more than five minutes left,
/// else from az.
pub async fn access_token(request: &TokenRequest) -> io::Result<String> {
    if let Some(token) = cached_token(request, now_ms()) {
        return Ok(token);
    }
    let _permit = REFRESH
        .acquire()
        .await
        .map_err(|_| io::Error::other("Azure token refresh stopped"))?;
    // Another request may have fetched it meanwhile.
    let now = now_ms();
    if let Some(token) = cached_token(request, now) {
        return Ok(token);
    }
    let raw = run_az(&access_token_args(request)).await.map_err(|error| {
        io::Error::other(format!(
            "Failed to refresh Azure Entra ID token via az CLI: {error}"
        ))
    })?;
    let parsed: AzAccessToken = parse_json(&raw, "access token")?;
    let expires_at = expires_at(&parsed, now);
    let mut tokens = TOKENS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    tokens.retain(|(_, cached)| cached.expires_at > now);
    tokens.push((
        request.clone(),
        CachedToken {
            token: parsed.access_token.clone(),
            expires_at,
        },
    ));
    let excess = tokens.len().saturating_sub(TOKEN_CACHE_MAX_ENTRIES);
    tokens.drain(..excess);
    Ok(parsed.access_token)
}

#[cfg(all(test, unix))]
#[path = "azure_cli_tests.rs"]
mod tests;
