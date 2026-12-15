use std::sync::Arc;

use codex_api::AuthProvider;
use codex_api::SharedAuthProvider;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use http::HeaderMap;

use crate::bearer_auth_provider::BearerAuthProvider;

// Some providers are meant to send no auth headers, such as local servers that take no key.
#[derive(Clone, Debug)]
struct UnauthenticatedAuthProvider;

impl AuthProvider for UnauthenticatedAuthProvider {
    fn add_auth_headers(&self, _headers: &mut HeaderMap) {}
}

pub fn unauthenticated_auth_provider() -> SharedAuthProvider {
    Arc::new(UnauthenticatedAuthProvider)
}

/// Returns the provider-scoped auth manager when this provider uses command-backed auth.
///
/// Providers without custom auth continue using the caller-supplied base manager, when present.
pub(crate) fn auth_manager_for_provider(
    auth_manager: Option<Arc<AuthManager>>,
    provider: &ModelProviderInfo,
) -> Option<Arc<AuthManager>> {
    match provider.auth.clone() {
        Some(config) => Some(AuthManager::external_bearer_only(config)),
        None => auth_manager,
    }
}

/// Request auth from the provider's credential (its command's token or a profile), else
/// its environment key, else a token written in its settings; without any, none.
pub(crate) fn resolve_provider_auth(
    auth: Option<&CodexAuth>,
    provider: &ModelProviderInfo,
) -> codex_protocol::error::Result<SharedAuthProvider> {
    if let Some(auth) = auth {
        return Ok(auth_provider_from_auth(auth));
    }
    if let Some(auth) = bearer_auth_for_provider(provider)? {
        return Ok(Arc::new(auth));
    }
    Ok(unauthenticated_auth_provider())
}

fn bearer_auth_for_provider(
    provider: &ModelProviderInfo,
) -> codex_protocol::error::Result<Option<BearerAuthProvider>> {
    if let Some(api_key) = provider.api_key()? {
        return Ok(Some(BearerAuthProvider::new(api_key)));
    }

    if let Some(token) = provider.experimental_bearer_token.clone() {
        return Ok(Some(BearerAuthProvider::new(token.into_inner())));
    }

    Ok(None)
}

/// Builds request-header auth for a first-party Codex auth snapshot.
pub fn auth_provider_from_auth(auth: &CodexAuth) -> SharedAuthProvider {
    Arc::new(BearerAuthProvider {
        token: auth.get_token().ok(),
    })
}

#[cfg(test)]
mod tests {

    use codex_protocol::config_types::ModelProviderAuthInfo;

    use http::HeaderValue;
    use http::header::AUTHORIZATION;
    use pretty_assertions::assert_eq;

    use std::num::NonZeroU64;

    use super::*;

    #[test]
    fn unauthenticated_auth_provider_adds_no_headers() {
        let provider = ModelProviderInfo {
            name: "mock".to_string(),
            base_url: Some("http://localhost/v1".to_string()),
            requires_openai_auth: false,
            ..Default::default()
        };
        let auth = resolve_provider_auth(/*auth*/ None, &provider).expect("auth should resolve");

        assert!(auth.to_auth_headers().is_empty());
    }

    #[test]
    fn a_token_in_the_settings_is_used_only_without_a_credential() {
        let mut provider = ModelProviderInfo {
            name: "mock".to_string(),
            base_url: Some("http://localhost/v1".to_string()),
            requires_openai_auth: false,
            ..Default::default()
        };
        provider.experimental_bearer_token = Some("provider-token".into());

        let headers = resolve_provider_auth(/*auth*/ None, &provider)
            .expect("auth should resolve")
            .to_auth_headers();
        assert_eq!(
            headers.get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer provider-token"))
        );
        assert_eq!(headers.len(), 1);

        // The provider's credential (a profile or a command's token) comes first.
        let credential = CodexAuth::from_api_key("profile-key");
        let headers = resolve_provider_auth(Some(&credential), &provider)
            .expect("auth should resolve")
            .to_auth_headers();
        assert_eq!(
            headers.get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer profile-key"))
        );
    }

    #[test]
    fn custom_provider_uses_command_resolved_auth() {
        let mut provider = ModelProviderInfo {
            name: "mock".to_string(),
            base_url: Some("http://localhost/v1".to_string()),
            requires_openai_auth: false,
            ..Default::default()
        };
        provider.auth = Some(ModelProviderAuthInfo {
            command: "print-token".to_string(),
            args: Vec::new(),
            timeout_ms: NonZeroU64::new(5_000).expect("timeout should be non-zero"),
            refresh_interval_ms: 300_000,
            cwd: std::env::current_dir()
                .expect("current directory should be available")
                .try_into()
                .expect("current directory should be absolute"),
        });
        let command_auth = CodexAuth::from_api_key("command-token");

        let headers = resolve_provider_auth(Some(&command_auth), &provider)
            .expect("auth should resolve")
            .to_auth_headers();

        assert_eq!(
            headers.get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer command-token"))
        );
    }
}
