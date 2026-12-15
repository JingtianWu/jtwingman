//! Stored sign-ins JT no longer uses: they worked only by presenting JT as another company's app.
//! They are skipped, so a saved one never shadows an API key, and the user is told what to add.

use codex_model_provider_info::removed_provider_message;

use super::ProfileCredential;

/// What someone with a Claude subscription token is told.
pub const CLAUDE_SUBSCRIPTION_REMOVED: &str =
    "JT doesn't use Claude subscription sign-ins. Add an Anthropic API key in Settings.";

/// Providers that still take an API key but whose account sign-ins JT no longer uses.
const REMOVED_ACCOUNT_SIGN_INS: [(&str, &str); 2] = [("xai", "xAI"), ("radius", "Radius")];

/// Whether a secret is a Claude subscription token (`claude setup-token`), wherever it was
/// entered.
pub fn is_claude_subscription_token(secret: &str) -> bool {
    secret.contains("sk-ant-oat")
}

/// Why a stored credential is no longer used, if it is one of the removed sign-ins.
pub fn removed_sign_in(credential: &ProfileCredential) -> Option<String> {
    let secret = match credential {
        ProfileCredential::ApiKey { key, .. } => key,
        ProfileCredential::Token { token, .. } => token,
        ProfileCredential::OAuth { access, .. } => access,
    };
    if is_claude_subscription_token(secret) {
        return Some(CLAUDE_SUBSCRIPTION_REMOVED.to_string());
    }
    match credential {
        ProfileCredential::OAuth { provider, .. } => {
            removed_provider_message(provider).or_else(|| {
                let (_, name) = REMOVED_ACCOUNT_SIGN_INS
                    .iter()
                    .find(|(removed, _)| removed == provider)?;
                Some(format!(
                    "JT doesn't use {name} account sign-ins. Add an API key for {name} in Settings."
                ))
            })
        }
        ProfileCredential::ApiKey { .. } | ProfileCredential::Token { .. } => None,
    }
}
