//! Microsoft Foundry's request credential: an API key in `api-key`, or `x-api-key` for Claude's
//! Messages API; for Entra ID, a bearer token from the Azure CLI for the account the connection
//! named.

use std::sync::Arc;

use codex_api::AuthProvider;
use codex_api::SharedAuthProvider;
use codex_login::CodexAuth;
use codex_login::accounts::azure_cli::FOUNDRY_ANTHROPIC_SCOPE;
use codex_login::accounts::azure_cli::TokenRequest;
use codex_login::accounts::azure_cli::access_token;
use http::HeaderMap;
use http::HeaderName;
use http::HeaderValue;
use http::header::AUTHORIZATION;

use crate::microsoft_foundry::ENTRA_ID_KEY;
use crate::microsoft_foundry::SUBSCRIPTION_METADATA;
use crate::microsoft_foundry::TENANT_METADATA;

/// The header a Foundry request carries its credential in.
#[derive(Debug, Clone)]
pub struct FoundryAuthHeader {
    name: HeaderName,
    value: HeaderValue,
}

impl FoundryAuthHeader {
    /// Puts the credential on `headers` in place of any other.
    pub fn apply(&self, headers: &mut HeaderMap) {
        for name in [AUTHORIZATION.as_str(), "x-api-key", "api-key"] {
            headers.remove(name);
        }
        headers.insert(self.name.clone(), self.value.clone());
    }

    /// The credential as a request's auth provider.
    pub fn into_auth_provider(self) -> SharedAuthProvider {
        Arc::new(self)
    }
}

impl AuthProvider for FoundryAuthHeader {
    fn add_auth_headers(&self, headers: &mut HeaderMap) {
        self.apply(headers);
    }
}

/// The credential header for a request through Claude's Messages API (`anthropic`) or
/// Foundry's OpenAI APIs.
pub async fn foundry_auth_header(
    auth: Option<&CodexAuth>,
    anthropic: bool,
) -> Result<FoundryAuthHeader, String> {
    let key = auth
        .and_then(CodexAuth::api_key)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            "No credential for the `microsoft-foundry` provider: add one in Settings.".to_string()
        })?;
    let invalid = |_| "invalid Microsoft Foundry credential".to_string();
    if key == ENTRA_ID_KEY {
        let request = TokenRequest {
            scope: anthropic.then(|| FOUNDRY_ANTHROPIC_SCOPE.to_string()),
            subscription_id: auth
                .and_then(|auth| auth.metadata(SUBSCRIPTION_METADATA))
                .map(str::to_string),
            tenant_id: auth
                .and_then(|auth| auth.metadata(TENANT_METADATA))
                .map(str::to_string),
        };
        let token = access_token(&request)
            .await
            .map_err(|error| error.to_string())?;
        return Ok(FoundryAuthHeader {
            name: AUTHORIZATION,
            value: HeaderValue::from_str(&format!("Bearer {token}")).map_err(invalid)?,
        });
    }
    Ok(FoundryAuthHeader {
        name: HeaderName::from_static(if anthropic { "x-api-key" } else { "api-key" }),
        value: HeaderValue::from_str(key).map_err(invalid)?,
    })
}

#[cfg(all(test, unix))]
#[path = "microsoft_foundry_auth_tests.rs"]
mod tests;
