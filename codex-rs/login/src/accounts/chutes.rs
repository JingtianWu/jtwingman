//! Signing in to Chutes in the browser with the user's own Chutes app: PKCE on a loopback return
//! address, the account from Chutes' userinfo, and the refresher.

use std::io;

use serde_json::Value;
use tracing::warn;

use super::BrowserSignIn;
use super::callback_server::BoundCallbackServer;
use super::callback_server::CallbackServerOptions;
use super::form::http_client;
use super::form::oauth_error;
use super::form::post_form;
use super::form::read_body;
use super::form::text_field;
use crate::oauth::generate_pkce;
use crate::oauth::generate_state;
use crate::profiles::EpochMs;
use crate::profiles::OAuthMetadata;
use crate::profiles::ProfileCredential;
use crate::profiles::ProfileStore;
use crate::profiles::now_ms;
use crate::profiles::sign_in::RefreshError;
use crate::profiles::sign_in::RefreshFuture;
use crate::profiles::sign_in::RefreshedSignIn;
use crate::profiles::sign_in::SignInRefresher;

pub const CHUTES_PROVIDER_ID: &str = "chutes";
const IDP: &str = "https://api.chutes.ai/idp";
const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:1456/oauth-callback";
const DEFAULT_SCOPES: &str = "openid profile chutes:invoke";
const CLIENT_ID_ENV_VAR: &str = "CHUTES_CLIENT_ID";
const CLIENT_SECRET_ENV_VAR: &str = "CHUTES_CLIENT_SECRET";
const REDIRECT_URI_ENV_VAR: &str = "CHUTES_OAUTH_REDIRECT_URI";
const SCOPES_ENV_VAR: &str = "CHUTES_OAUTH_SCOPES";
/// A token is stored as expiring this much before Chutes says, but with at least `MIN_REMAINING_MS`
/// left.
const EXPIRY_BUFFER_MS: EpochMs = 5 * 60 * 1000;
const MIN_REMAINING_MS: EpochMs = 30 * 1000;

/// Chutes' sign-in service; tests point it at a stand-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChutesEndpoints {
    pub idp: String,
}

impl Default for ChutesEndpoints {
    fn default() -> Self {
        Self {
            idp: IDP.to_string(),
        }
    }
}

impl ChutesEndpoints {
    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.idp.trim_end_matches('/'))
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The user's Chutes app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChutesApp {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub scopes: String,
}

impl ChutesApp {
    /// The app the user named, else `CHUTES_CLIENT_ID`, with the return address and scopes
    /// from the environment or Chutes' defaults.
    pub fn resolve(client_id: Option<String>) -> io::Result<Self> {
        let client_id = client_id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .or_else(|| env(CLIENT_ID_ENV_VAR))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Signing in to Chutes needs your Chutes OAuth app's client id.",
                )
            })?;
        Ok(Self {
            client_id,
            client_secret: env(CLIENT_SECRET_ENV_VAR),
            redirect_uri: env(REDIRECT_URI_ENV_VAR)
                .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string()),
            scopes: env(SCOPES_ENV_VAR).unwrap_or_else(|| DEFAULT_SCOPES.to_string()),
        })
    }
}

/// Where the return address listens; Chutes' must be plain HTTP on a loopback host.
fn callback_options(redirect_uri: &str) -> io::Result<CallbackServerOptions> {
    let url = url::Url::parse(redirect_uri).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("bad redirect URI: {error}"),
        )
    })?;
    if url.scheme() != "http" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("The Chutes redirect URI must be http:// (got {redirect_uri})."),
        ));
    }
    let host = url.host_str().unwrap_or("127.0.0.1").to_string();
    if !matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("The Chutes redirect host must be loopback (got {host})."),
        ));
    }
    Ok(CallbackServerOptions {
        port: url.port().unwrap_or(80),
        fallback_port: None,
        callback_path: url.path().to_string(),
        redirect_host: host,
        provider_name: "Chutes".to_string(),
    })
}

/// A token response's tokens.
fn tokens(json: &Value, label: &str) -> Result<(String, Option<String>, EpochMs), String> {
    let access = text_field(json, "access_token")
        .ok_or_else(|| format!("{label} returned no access token"))?
        .to_string();
    let seconds = json
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .ok_or_else(|| format!("{label} returned no valid expiry"))?;
    let lifetime = ((seconds * 1000.0) as EpochMs - EXPIRY_BUFFER_MS).max(MIN_REMAINING_MS);
    Ok((
        access,
        text_field(json, "refresh_token").map(str::to_string),
        now_ms() + lifetime,
    ))
}

async fn grant(
    endpoints: &ChutesEndpoints,
    form: &[(&str, &str)],
    label: &str,
) -> Result<(String, Option<String>, EpochMs), (Option<String>, String)> {
    let response = post_form(&endpoints.url("token"), form)
        .await
        .map_err(|error| (None, format!("{label} failed: {error}")))?;
    let status = response.status();
    let (_, json, _) = read_body(response)
        .await
        .map_err(|error| (None, format!("{label} failed: {error}")))?;
    if !status.is_success() {
        return Err((
            text_field(&json, "error").map(str::to_string),
            oauth_error(label, status.as_u16(), &json),
        ));
    }
    tokens(&json, label).map_err(|message| (None, message))
}

/// Chutes' account for a token, when its userinfo answers.
async fn userinfo(endpoints: &ChutesEndpoints, access: &str) -> (Option<String>, Option<String>) {
    let Ok(response) = http_client()
        .get(endpoints.url("userinfo"))
        .timeout(std::time::Duration::from_secs(30))
        .bearer_auth(access)
        .send()
        .await
    else {
        return (None, None);
    };
    if !response.status().is_success() {
        return (None, None);
    }
    let json: Value = response.json().await.unwrap_or_default();
    (
        text_field(&json, "username").map(str::to_string),
        text_field(&json, "sub").map(str::to_string),
    )
}

/// Exchanges the code and stores the sign-in.
async fn complete(
    store: &ProfileStore,
    endpoints: &ChutesEndpoints,
    app: &ChutesApp,
    code: &str,
    code_verifier: &str,
) -> Result<(), String> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("client_id", app.client_id.as_str()),
        ("code", code),
        ("redirect_uri", app.redirect_uri.as_str()),
        ("code_verifier", code_verifier),
    ];
    if let Some(secret) = &app.client_secret {
        form.push(("client_secret", secret));
    }
    let (access, refresh, expires) = grant(endpoints, &form, "Chutes token exchange")
        .await
        .map_err(|(_, message)| message)?;
    let refresh =
        refresh.ok_or_else(|| "Chutes token exchange returned no refresh token".to_string())?;
    // The account only names the sign-in; its absence does not undo it.
    let (username, subject) = userinfo(endpoints, &access).await;
    let profile_id = format!(
        "{CHUTES_PROVIDER_ID}:{}",
        username
            .as_deref()
            .or(subject.as_deref())
            .unwrap_or("default")
    );
    store
        .upsert(
            &profile_id,
            ProfileCredential::OAuth {
                provider: CHUTES_PROVIDER_ID.to_string(),
                access,
                refresh,
                expires,
                email: username,
                display_name: None,
                metadata: Box::new(OAuthMetadata {
                    client_id: Some(app.client_id.clone()),
                    account_id: subject,
                    authorization_scope: Some(app.scopes.clone()),
                    auth_flow: Some("browser".to_string()),
                    ..OAuthMetadata::default()
                }),
            },
        )
        .map_err(|error| format!("The sign-in could not be saved: {error}"))
}

/// Starts a browser sign-in returning to the app's address.
pub fn start_browser_sign_in(
    store: ProfileStore,
    endpoints: ChutesEndpoints,
    app: ChutesApp,
    open_browser: bool,
) -> io::Result<BrowserSignIn> {
    let server = BoundCallbackServer::bind(callback_options(&app.redirect_uri)?)?;
    let pkce = generate_pkce();
    let state = generate_state();
    let mut auth_url = url::Url::parse(&endpoints.url("authorize")).map_err(io::Error::other)?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", &app.client_id)
        .append_pair("redirect_uri", &app.redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", &app.scopes)
        .append_pair("state", &state)
        .append_pair("code_challenge", &pkce.code_challenge)
        .append_pair("code_challenge_method", "S256");
    let auth_url = auth_url.to_string();
    let server = server.serve(
        state,
        Box::new(move |code| {
            Box::pin(
                async move { complete(&store, &endpoints, &app, &code, &pkce.code_verifier).await },
            )
        }),
    );
    if open_browser && let Err(error) = webbrowser::open(&auth_url) {
        warn!("failed to open the sign-in page: {error}");
    }
    Ok(BrowserSignIn::new(auth_url, server))
}

/// Renews Chutes sign-ins with the app they were made with.
#[derive(Debug, Clone, Default)]
pub struct ChutesRefresher {
    endpoints: ChutesEndpoints,
}

impl ChutesRefresher {
    pub fn new(endpoints: ChutesEndpoints) -> Self {
        Self { endpoints }
    }
}

impl SignInRefresher for ChutesRefresher {
    fn refresh<'a>(&'a self, credential: &'a ProfileCredential) -> RefreshFuture<'a> {
        Box::pin(async move {
            let ProfileCredential::OAuth {
                refresh, metadata, ..
            } = credential
            else {
                return Err(RefreshError::Rejected("not a sign-in".to_string()));
            };
            let client_id = metadata
                .client_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .or_else(|| env(CLIENT_ID_ENV_VAR))
                .ok_or_else(|| {
                    RefreshError::Rejected(format!(
                        "the sign-in names no Chutes app; set {CLIENT_ID_ENV_VAR} or sign in again"
                    ))
                })?;
            let secret = env(CLIENT_SECRET_ENV_VAR);
            let mut form = vec![
                ("grant_type", "refresh_token"),
                ("client_id", client_id.as_str()),
                ("refresh_token", refresh.as_str()),
            ];
            if let Some(secret) = &secret {
                form.push(("client_secret", secret));
            }
            let (access, next_refresh, expires) =
                grant(&self.endpoints, &form, "Chutes token refresh")
                    .await
                    .map_err(|(code, message)| match code.as_deref() {
                        Some("invalid_grant") => RefreshError::Rejected(message),
                        _ => RefreshError::Failed(message),
                    })?;
            Ok(RefreshedSignIn {
                access,
                refresh: next_refresh,
                expires,
                ..RefreshedSignIn::default()
            })
        })
    }
}

#[cfg(test)]
#[path = "chutes_tests.rs"]
mod tests;
