//! Signing in to OpenAI with a ChatGPT account, in the browser or with a device code, through
//! Codex's registered client. The sign-in becomes an OpenAI sign-in profile; requests through it go
//! to ChatGPT's Codex backend.

use std::io;
use std::time::Duration;
use std::time::Instant;

use codex_http_client::HttpClient;
use http::StatusCode;
use serde::Deserialize;
use serde::Serialize;
use tracing::warn;

use super::BrowserSignIn;
use super::callback_server::BoundCallbackServer;
use super::callback_server::CallbackServerOptions;
use super::jwt;
use crate::default_client::originator;
use crate::oauth::AuthorizationCodeGrant;
use crate::oauth::AuthorizationRequest;
use crate::oauth::OAuthClient;
use crate::oauth::OAuthError;
use crate::oauth::PkceCodes;
use crate::oauth::RefreshTokenGrant;
use crate::oauth::TokenEncoding;
use crate::oauth::TokenEndpoint;
use crate::oauth::build_authorization_url;
use crate::oauth::generate_pkce;
use crate::oauth::generate_state;
use crate::oauth::sanitize_url_for_logging;
use crate::profiles::EpochMs;
use crate::profiles::OAuthMetadata;
use crate::profiles::ProfileCredential;
use crate::profiles::ProfileStore;
use crate::profiles::now_ms;
use crate::profiles::sign_in::RefreshError;
use crate::profiles::sign_in::RefreshFuture;
use crate::profiles::sign_in::RefreshedSignIn;
use crate::profiles::sign_in::SignInRefresher;

pub const OPENAI_PROVIDER_ID: &str = "openai";
pub const CHATGPT_ISSUER: &str = "https://auth.openai.com";
/// Codex CLI's client, whose redirect list names the callback ports below.
pub const CHATGPT_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CALLBACK_PORT: u16 = 1455;
const FALLBACK_PORT: u16 = 1457;
const CALLBACK_PATH: &str = "/auth/callback";
const SCOPE: &str = "openid profile email offline_access api.connectors.read api.connectors.invoke";
/// An access token without an `exp` claim is renewed after this long.
const ASSUMED_LIFETIME_MS: EpochMs = 60 * 60 * 1000;
const DEVICE_CODE_MAX_WAIT: Duration = Duration::from_secs(15 * 60);

/// Where a ChatGPT sign-in goes; tests point it at a stand-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatGptEndpoints {
    pub issuer: String,
    pub client_id: String,
}

impl Default for ChatGptEndpoints {
    fn default() -> Self {
        Self {
            issuer: CHATGPT_ISSUER.to_string(),
            client_id: CHATGPT_CLIENT_ID.to_string(),
        }
    }
}

impl ChatGptEndpoints {
    fn base(&self) -> &str {
        self.issuer.trim_end_matches('/')
    }

    fn token_url(&self) -> String {
        format!("{}/oauth/token", self.base())
    }
}

/// The tokens a code exchange returns.
#[derive(Deserialize)]
struct ExchangedTokens {
    id_token: String,
    access_token: String,
    refresh_token: String,
}

fn http_client() -> HttpClient {
    crate::default_client::create_client()
}

fn expires(access_token: &str) -> EpochMs {
    jwt::expires_at(access_token).unwrap_or_else(|| now_ms() + ASSUMED_LIFETIME_MS)
}

/// The sign-in profile a code exchange's tokens become: `openai:<email>`, with the workspace
/// requests name and the plan.
fn sign_in_profile(
    tokens: ExchangedTokens,
    endpoints: &ChatGptEndpoints,
    flow: &str,
) -> Result<(String, ProfileCredential), String> {
    let claims = jwt::chatgpt_claims(&tokens.id_token)
        .ok_or_else(|| "The sign-in returned an unreadable ID token.".to_string())?;
    let profile_id = format!(
        "{OPENAI_PROVIDER_ID}:{}",
        claims.email.as_deref().unwrap_or("default")
    );
    let credential = ProfileCredential::OAuth {
        provider: OPENAI_PROVIDER_ID.to_string(),
        expires: expires(&tokens.access_token),
        access: tokens.access_token,
        refresh: tokens.refresh_token,
        email: claims.email,
        display_name: None,
        metadata: Box::new(OAuthMetadata {
            id_token: Some(tokens.id_token),
            client_id: Some(endpoints.client_id.clone()),
            account_id: claims.account_id,
            chatgpt_plan_type: claims.plan_type,
            issuer: Some(endpoints.issuer.clone()),
            auth_flow: Some(flow.to_string()),
            ..OAuthMetadata::default()
        }),
    };
    Ok((profile_id, credential))
}

async fn exchange_code(
    endpoints: &ChatGptEndpoints,
    redirect_uri: &str,
    pkce: &PkceCodes,
    code: &str,
) -> Result<ExchangedTokens, String> {
    let client = http_client();
    let token_url = endpoints.token_url();
    OAuthClient::new(
        &client,
        TokenEndpoint {
            url: &token_url,
            client_id: &endpoints.client_id,
            encoding: TokenEncoding::Form,
            timeout: None,
        },
    )
    .exchange_code(AuthorizationCodeGrant {
        code,
        redirect_uri,
        pkce,
        resource: None,
    })
    .await
    .map_err(|error| format!("Exchanging the sign-in code failed: {error}"))
}

/// Exchanges the code and stores the sign-in; returns its profile id.
async fn complete(
    store: &ProfileStore,
    endpoints: &ChatGptEndpoints,
    redirect_uri: &str,
    pkce: &PkceCodes,
    code: &str,
    flow: &str,
) -> Result<String, String> {
    let tokens = exchange_code(endpoints, redirect_uri, pkce, code).await?;
    let (profile_id, credential) = sign_in_profile(tokens, endpoints, flow)?;
    store
        .upsert(&profile_id, credential)
        .map_err(|error| format!("The sign-in could not be saved: {error}"))?;
    Ok(profile_id)
}

/// Starts a browser sign-in on Codex's callback port. `port` overrides the port for tests;
/// `open_browser` opens the sign-in page.
pub fn start_browser_sign_in(
    store: ProfileStore,
    endpoints: ChatGptEndpoints,
    port: Option<u16>,
    open_browser: bool,
) -> io::Result<BrowserSignIn> {
    let server = BoundCallbackServer::bind(CallbackServerOptions {
        port: port.unwrap_or(CALLBACK_PORT),
        fallback_port: port.is_none().then_some(FALLBACK_PORT),
        callback_path: CALLBACK_PATH.to_string(),
        redirect_host: "127.0.0.1".to_string(),
        provider_name: "OpenAI".to_string(),
    })?;
    let redirect_uri = server.redirect_uri();
    tracing::info!(
        issuer = %sanitize_url_for_logging(&endpoints.issuer),
        %redirect_uri,
        "starting a ChatGPT sign-in"
    );
    let pkce = generate_pkce();
    let state = generate_state();
    let originator = originator().value;
    let auth_url = build_authorization_url(AuthorizationRequest {
        endpoint: &format!("{}/oauth/authorize", endpoints.base()),
        client_id: &endpoints.client_id,
        redirect_uri: &redirect_uri,
        scope: Some(SCOPE),
        resource: None,
        pkce: &pkce,
        state: &state,
        extra_parameters: &[
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("originator", originator.as_str()),
        ],
    })
    .map_err(io::Error::other)?
    .to_string();
    let server = server.serve(
        state,
        Box::new(move |code| {
            Box::pin(async move {
                complete(&store, &endpoints, &redirect_uri, &pkce, &code, "browser")
                    .await
                    .map(|_| ())
            })
        }),
    );
    if open_browser && let Err(error) = webbrowser::open(&auth_url) {
        warn!("failed to open the sign-in page: {error}");
    }
    Ok(BrowserSignIn::new(auth_url, server))
}

/// A device-code sign-in the user finishes on another device.
#[derive(Debug, Clone)]
pub struct DeviceCode {
    pub verification_url: String,
    pub user_code: String,
    device_auth_id: String,
    interval: u64,
}

#[derive(Serialize)]
struct UserCodeRequest<'a> {
    client_id: &'a str,
}

#[derive(Deserialize)]
struct UserCodeResponse {
    device_auth_id: String,
    #[serde(alias = "usercode")]
    user_code: String,
    #[serde(default, deserialize_with = "deserialize_interval")]
    interval: u64,
}

fn deserialize_interval<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Number(number) => number
            .as_u64()
            .ok_or_else(|| serde::de::Error::custom("interval")),
        serde_json::Value::String(text) => text.trim().parse().map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("interval")),
    }
}

#[derive(Serialize)]
struct TokenPollRequest<'a> {
    device_auth_id: &'a str,
    user_code: &'a str,
}

#[derive(Deserialize)]
struct CodeResponse {
    authorization_code: String,
    code_challenge: String,
    code_verifier: String,
}

/// Asks for a user code (`request_device_code`).
pub async fn request_device_code(endpoints: &ChatGptEndpoints) -> io::Result<DeviceCode> {
    let response = http_client()
        .post(format!(
            "{}/api/accounts/deviceauth/usercode",
            endpoints.base()
        ))
        .json(&UserCodeRequest {
            client_id: &endpoints.client_id,
        })
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Device-code sign-in is not available; sign in in the browser instead.",
        ));
    }
    if !status.is_success() {
        return Err(io::Error::other(format!(
            "The device code request failed with status {status}."
        )));
    }
    let code: UserCodeResponse = response.json().await.map_err(io::Error::other)?;
    Ok(DeviceCode {
        verification_url: format!("{}/codex/device", endpoints.base()),
        user_code: code.user_code,
        device_auth_id: code.device_auth_id,
        interval: code.interval,
    })
}

/// Waits until the user enters the code, then stores the sign-in; returns its profile id.
pub async fn complete_device_code(
    store: &ProfileStore,
    endpoints: &ChatGptEndpoints,
    device_code: DeviceCode,
) -> io::Result<String> {
    let client = http_client();
    let url = format!("{}/api/accounts/deviceauth/token", endpoints.base());
    let start = Instant::now();
    let code = loop {
        let response = client
            .post(&url)
            .json(&TokenPollRequest {
                device_auth_id: &device_code.device_auth_id,
                user_code: &device_code.user_code,
            })
            .send()
            .await
            .map_err(io::Error::other)?;
        let status = response.status();
        if status.is_success() {
            break response
                .json::<CodeResponse>()
                .await
                .map_err(io::Error::other)?;
        }
        // Not entered yet.
        if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
            let waited = start.elapsed();
            if waited >= DEVICE_CODE_MAX_WAIT {
                return Err(io::Error::other(
                    "The device code expired after 15 minutes.",
                ));
            }
            tokio::time::sleep(
                Duration::from_secs(device_code.interval).min(DEVICE_CODE_MAX_WAIT - waited),
            )
            .await;
            continue;
        }
        return Err(io::Error::other(format!(
            "The device-code sign-in failed with status {status}."
        )));
    };
    let pkce = PkceCodes {
        code_verifier: code.code_verifier,
        code_challenge: code.code_challenge,
    };
    let redirect_uri = format!("{}/deviceauth/callback", endpoints.base());
    complete(
        store,
        endpoints,
        &redirect_uri,
        &pkce,
        &code.authorization_code,
        "device_code",
    )
    .await
    .map_err(io::Error::other)
}

#[derive(Deserialize)]
struct RefreshResponse {
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
}

/// Renews ChatGPT sign-ins at the token endpoint.
#[derive(Debug, Clone, Default)]
pub struct ChatGptRefresher {
    endpoints: ChatGptEndpoints,
}

impl ChatGptRefresher {
    pub fn new(endpoints: ChatGptEndpoints) -> Self {
        Self { endpoints }
    }

    async fn refresh_token(&self, refresh_token: &str) -> Result<RefreshedSignIn, RefreshError> {
        let client = http_client();
        let token_url = self.endpoints.token_url();
        let response: RefreshResponse = OAuthClient::new(
            &client,
            TokenEndpoint {
                url: &token_url,
                client_id: &self.endpoints.client_id,
                encoding: TokenEncoding::Json,
                timeout: None,
            },
        )
        .refresh(RefreshTokenGrant {
            refresh_token,
            resource: None,
        })
        .await
        .map_err(refresh_error)?;
        let access = response
            .access_token
            .filter(|token| !token.is_empty())
            .ok_or_else(|| RefreshError::Failed("the refresh returned no access token".into()))?;
        let claims = response.id_token.as_deref().and_then(jwt::chatgpt_claims);
        Ok(RefreshedSignIn {
            expires: expires(&access),
            access,
            refresh: response.refresh_token,
            email: claims.as_ref().and_then(|claims| claims.email.clone()),
            display_name: None,
            account_id: claims.and_then(|claims| claims.account_id),
            id_token: response.id_token,
        })
    }
}

/// A refused refresh token is permanent: rejected outright, or a known invalid-grant code; other
/// failures may pass.
fn refresh_error(error: OAuthError) -> RefreshError {
    match error {
        OAuthError::Rejected(rejection) => {
            let code = rejection.detail.error_code().map(str::to_ascii_lowercase);
            let known = matches!(
                code.as_deref(),
                Some(
                    "refresh_token_expired" | "refresh_token_reused" | "refresh_token_invalidated"
                )
            );
            let invalid_grant = rejection.status == StatusCode::BAD_REQUEST
                && code.as_deref() == Some("invalid_grant");
            let message = match code.as_deref() {
                Some("refresh_token_expired") => "the sign-in has expired".to_string(),
                Some("refresh_token_reused") => "the sign-in was renewed elsewhere".to_string(),
                Some("refresh_token_invalidated") => "the sign-in was revoked".to_string(),
                _ => rejection.to_string(),
            };
            // An unread body leaves the refusal unproven unless the status itself is one.
            let proven =
                rejection.body_read_error.is_none() || rejection.status == StatusCode::UNAUTHORIZED;
            if proven && (rejection.status == StatusCode::UNAUTHORIZED || known || invalid_grant) {
                RefreshError::Rejected(message)
            } else {
                RefreshError::Failed(message)
            }
        }
        error => RefreshError::Failed(error.to_string()),
    }
}

impl SignInRefresher for ChatGptRefresher {
    fn refresh<'a>(&'a self, credential: &'a ProfileCredential) -> RefreshFuture<'a> {
        Box::pin(async move {
            let ProfileCredential::OAuth { refresh, .. } = credential else {
                return Err(RefreshError::Rejected("not a sign-in".to_string()));
            };
            self.refresh_token(refresh).await
        })
    }
}

#[cfg(test)]
#[path = "openai_tests.rs"]
mod tests;
