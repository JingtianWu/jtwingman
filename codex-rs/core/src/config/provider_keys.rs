//! Provider key variables withheld from the commands JT runs. The keys of every provider JT knows
//! are withheld, configured or not, unless the user names them as passthrough.

use codex_login::CODEX_API_KEY_ENV_VAR;
use codex_login::OPENAI_API_KEY_ENV_VAR;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::registry;
use codex_protocol::config_types::EnvironmentVariablePattern;
use codex_protocol::config_types::ShellEnvironmentPolicy;
use std::collections::HashMap;

/// Key variables of JT's OpenAI credential, which also serves voice and web search.
const OPENAI_KEY_ENV_VARS: &[&str] = &[OPENAI_API_KEY_ENV_VAR, CODEX_API_KEY_ENV_VAR];

/// Excludes every known provider key variable from command environments, except
/// those the user named as passthrough.
pub(super) fn withhold_provider_keys(
    policy: &mut ShellEnvironmentPolicy,
    model_providers: &HashMap<String, ModelProviderInfo>,
    passthrough: &[String],
) {
    let mut names = OPENAI_KEY_ENV_VARS.to_vec();
    names.extend(
        registry()
            .providers
            .iter()
            .flat_map(|provider| provider.env_vars.iter().map(String::as_str)),
    );
    for provider in model_providers.values() {
        names.extend(provider.env_key.as_deref());
        names.extend(
            provider
                .env_http_headers
                .iter()
                .flat_map(|headers| headers.values().map(String::as_str)),
        );
    }
    names.sort_unstable();
    names.dedup();
    policy.exclude.extend(
        names
            .into_iter()
            .filter(|name| {
                !passthrough
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(name))
            })
            .map(EnvironmentVariablePattern::new_case_insensitive),
    );
}

#[cfg(test)]
#[path = "provider_keys_tests.rs"]
mod tests;
