//! Signing in to OpenRouter in the browser: OpenRouter's PKCE sign-in returns a code that its key
//! endpoint exchanges for an API key, stored as OpenRouter's key profile. OpenRouter needs no
//! registered client.

use std::io;

use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use super::BrowserSignIn;
use super::callback_server::BoundCallbackServer;
use super::callback_server::CallbackServerOptions;
use super::form::http_client;
use crate::oauth::generate_pkce;
use crate::oauth::generate_state;
use crate::profiles::ProfileCredential;
use crate::profiles::ProfileStore;

pub const OPENROUTER_PROVIDER_ID: &str = "openrouter";
const PROFILE_ID: &str = "openrouter:default";
const AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const KEYS_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
/// The return address OpenRouter's sign-in uses.
const CALLBACK_PORT: u16 = 3000;
const CALLBACK_PATH: &str = "/openrouter-oauth/callback";

/// Where an OpenRouter sign-in goes; tests point it at a stand-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRouterEndpoints {
    pub authorize_url: String,
    pub keys_url: String,
}

impl Default for OpenRouterEndpoints {
    fn default() -> Self {
        Self {
            authorize_url: AUTHORIZE_URL.to_string(),
            keys_url: KEYS_URL.to_string(),
        }
    }
}

impl OpenRouterEndpoints {
    /// Endpoints under a stand-in's origin.
    pub fn stand_in(origin: &str) -> Self {
        let origin = origin.trim_end_matches('/');
        Self {
            authorize_url: format!("{origin}/auth"),
            keys_url: format!("{origin}/api/v1/auth/keys"),
        }
    }
}

#[derive(Deserialize)]
struct KeyResponse {
    key: Option<String>,
    #[serde(alias = "userId")]
    user_id: Option<String>,
}

/// The error a failed exchange names.
fn error_message(body: &serde_json::Value) -> Option<String> {
    let error = body.get("error")?;
    error
        .as_str()
        .or_else(|| error.get("message").and_then(serde_json::Value::as_str))
        .map(str::to_string)
}

/// Exchanges the code for an API key and stores it.
async fn store_key(
    store: &ProfileStore,
    endpoints: &OpenRouterEndpoints,
    code: &str,
    code_verifier: &str,
) -> Result<(), String> {
    let response = http_client()
        .post(&endpoints.keys_url)
        .timeout(std::time::Duration::from_secs(30))
        .header("Accept", "application/json")
        .json(&json!({
            "code": code,
            "code_verifier": code_verifier,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .map_err(|error| format!("OpenRouter's key exchange failed: {error}"))?;
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        return Err(match error_message(&body) {
            Some(message) => format!("OpenRouter's key exchange failed ({status}): {message}"),
            None => format!("OpenRouter's key exchange failed ({status})"),
        });
    }
    let reply: KeyResponse = serde_json::from_value(body)
        .map_err(|_| "OpenRouter's key exchange returned an unexpected response.".to_string())?;
    let key = reply
        .key
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .ok_or_else(|| "OpenRouter's key exchange returned no API key.".to_string())?;
    let user_id = reply.user_id.filter(|id| !id.trim().is_empty());
    let mut metadata =
        std::collections::BTreeMap::from([("authFlow".to_string(), "oauth-pkce".to_string())]);
    if let Some(user_id) = &user_id {
        metadata.insert("userId".to_string(), user_id.clone());
    }
    store
        .upsert(
            PROFILE_ID,
            ProfileCredential::ApiKey {
                provider: OPENROUTER_PROVIDER_ID.to_string(),
                key,
                email: None,
                display_name: Some(match &user_id {
                    Some(user_id) => format!("OpenRouter {user_id}"),
                    None => "OpenRouter OAuth".to_string(),
                }),
                metadata,
            },
        )
        .map_err(|error| format!("The key could not be saved: {error}"))
}

/// Starts a browser sign-in returning to OpenRouter's registered address (`port` overrides it
/// for tests).
pub fn start_browser_sign_in(
    store: ProfileStore,
    endpoints: OpenRouterEndpoints,
    port: Option<u16>,
    open_browser: bool,
) -> io::Result<BrowserSignIn> {
    let server = BoundCallbackServer::bind(CallbackServerOptions {
        port: port.unwrap_or(CALLBACK_PORT),
        fallback_port: None,
        callback_path: CALLBACK_PATH.to_string(),
        redirect_host: "localhost".to_string(),
        provider_name: "OpenRouter".to_string(),
    })?;
    let pkce = generate_pkce();
    let state = generate_state();
    // OpenRouter returns to the callback URL as given, so the state rides in it.
    let mut callback_url = url::Url::parse(&server.redirect_uri()).map_err(io::Error::other)?;
    callback_url.query_pairs_mut().append_pair("state", &state);
    let mut auth_url = url::Url::parse(&endpoints.authorize_url).map_err(io::Error::other)?;
    auth_url
        .query_pairs_mut()
        .append_pair("callback_url", callback_url.as_str())
        .append_pair("code_challenge", &pkce.code_challenge)
        .append_pair("code_challenge_method", "S256");
    let auth_url = auth_url.to_string();
    let server = server.serve(
        state,
        Box::new(move |code| {
            Box::pin(async move { store_key(&store, &endpoints, &code, &pkce.code_verifier).await })
        }),
    );
    if open_browser && let Err(error) = webbrowser::open(&auth_url) {
        warn!("failed to open the sign-in page: {error}");
    }
    Ok(BrowserSignIn::new(auth_url, server))
}

/// The S256 challenge of a verifier, for tests that check the exchange matches the sign-in.
#[cfg(test)]
fn challenge(verifier: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
#[path = "openrouter_tests.rs"]
mod tests;
