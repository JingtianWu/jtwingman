//! The model providers JT knows: each one's endpoint, wire API, environment keys, the ways a user
//! connects to it and its models, as `scripts/write_registry.py` writes them; and the endpoint
//! classes that tell a provider's family from its base URL.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::LazyLock;

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    serde_json::from_str(include_str!("registry.json"))
        .unwrap_or_else(|err| panic!("the bundled provider registry must parse: {err}"))
});

/// Every provider the registry knows, and the endpoint rules.
pub fn registry() -> &'static Registry {
    &REGISTRY
}

/// A registry provider, by id.
pub fn registry_provider(id: &str) -> Option<&'static RegistryProvider> {
    registry()
        .providers
        .iter()
        .find(|provider| provider.id == id)
}

#[derive(Debug, Deserialize)]
pub struct Registry {
    /// The release of the manifests the registry was written from.
    pub source: String,
    pub providers: Vec<RegistryProvider>,
    pub endpoints: Vec<EndpointRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryProvider {
    pub id: String,
    pub name: String,
    /// The wire API its models speak unless a model names another.
    #[serde(default)]
    pub api: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub default_model: Option<String>,
    /// Environment variables that hold its API key, in order.
    pub env_vars: Vec<String>,
    /// Its request family, which picks request quirks.
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub compatibility_family: Option<String>,
    /// Whether its Chat Completions stream reports usage.
    #[serde(default)]
    pub supports_streaming_usage: bool,
    /// Other provider ids that use this provider's credentials.
    pub auth_aliases: Vec<AuthAlias>,
    /// The ways a user connects to it.
    pub connect: Vec<ConnectMethod>,
    /// Its models; empty for a provider that lists them at run time.
    pub models: Vec<RegistryModel>,
    /// How its model list stays current: `static`, `refreshable` or `runtime`.
    #[serde(default)]
    pub discovery: Option<String>,
    /// A server the user runs, whose models its OpenAI-compatible `/models` lists.
    #[serde(default)]
    pub self_hosted: bool,
    /// Where the service lists its current models, which replace or filter `models`.
    #[serde(default)]
    pub live_catalog: Option<LiveCatalog>,
    /// The API a key entered through a connect method is for, by the method's `method`
    /// (regional and plan keys: MiniMax's global and China keys, Qwen's).
    #[serde(default)]
    pub method_base_urls: BTreeMap<String, String>,
    /// What else its API key needs, entered with the key and kept with it (Cloudflare AI
    /// Gateway's account and gateway IDs).
    #[serde(default)]
    pub key_fields: Vec<KeyField>,
    /// The API a key is for, with each key field's `{id}` filled in.
    #[serde(default)]
    pub key_base_url: Option<String>,
    /// Its models and their endpoints come from the user's credential (Microsoft Foundry's
    /// resource and deployments).
    #[serde(default)]
    pub models_from_credential: bool,
    /// JT lists its models from the service with code of its own (Amazon Bedrock's
    /// foundation models and inference profiles).
    #[serde(default)]
    pub models_from_service: bool,
}

/// A value entered with a provider's API key.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyField {
    pub id: String,
    pub label: String,
}

/// A service's model list and how its rows become models.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveCatalog {
    /// `openrouter`, `vercel-ai-gateway`, `synthetic`, or `openai-compatible`.
    pub kind: String,
    /// The list's path under the provider's base URL.
    #[serde(default)]
    pub path: Option<String>,
    /// The list's own URL, for a service that lists models apart from its API.
    #[serde(default)]
    pub url: Option<String>,
    /// The header an API key goes in on the list request, when not `Authorization: Bearer`
    /// (MiniMax's `X-Api-Key`).
    #[serde(default)]
    pub api_key_header: Option<String>,
    /// The list's path when the base URL already ends in `/v1` (LiteLLM serves both).
    #[serde(default)]
    pub versioned_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthAlias {
    pub alias: String,
    /// When given, the alias uses these credentials only on these base URLs.
    #[serde(default)]
    pub base_urls: Vec<String>,
}

/// One way to connect to a provider.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectMethod {
    pub id: String,
    /// What the user does: `api-key`, `oauth`, `device-code`, `local`, ...
    pub method: String,
    pub label: String,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    /// One of the common ways, shown first.
    pub featured: bool,
    /// Lower comes first among the common ways.
    pub priority: i64,
}

impl ConnectMethod {
    /// Whether the user enters the provider's own API key for its default endpoint. Regional
    /// and plan keys (`api-key-cn`, `coding-global`, ...) are for other endpoints.
    pub fn is_api_key(&self) -> bool {
        self.method == "api-key"
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryModel {
    pub id: String,
    /// The underlying model when `id` names a deployment or routing profile.
    #[serde(default)]
    pub canonical_model_id: Option<String>,
    pub name: String,
    /// The model's wire API when it is not its provider's.
    #[serde(default)]
    pub api: Option<String>,
    /// The base URL the model is served at when it is not its provider's.
    #[serde(default)]
    pub base_url: Option<String>,
    pub reasoning: bool,
    pub input: Vec<String>,
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub max_tokens: Option<i64>,
    /// `deprecated` for a model kept for existing users.
    #[serde(default)]
    pub status: Option<String>,
    /// The model's request compatibility flags (`supportsReasoningEffort`, `maxTokensField`,
    /// `thinkingFormat`, ...), as the provider manifest gives them.
    #[serde(default)]
    pub compat: serde_json::Map<String, serde_json::Value>,
    /// The provider's value for each thinking level; `None` turns a level off.
    #[serde(default)]
    pub thinking_level_map: BTreeMap<String, Option<String>>,
}

/// Which endpoint class a base URL belongs to.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointRule {
    pub endpoint_class: String,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub host_suffixes: Vec<String>,
    #[serde(default)]
    pub base_urls: Vec<String>,
}

/// The endpoint class of a provider's base URL: `default` without one, `invalid` for one
/// without a host, a registry class for a known host, host suffix or base URL, `local` for
/// this machine, else `custom`.
pub fn endpoint_class(base_url: Option<&str>) -> String {
    let Some(base_url) = base_url.map(str::trim).filter(|url| !url.is_empty()) else {
        return "default".to_string();
    };
    let Some(host) = url_host(base_url) else {
        return "invalid".to_string();
    };
    let normalized = normalize_base_url(base_url);
    for rule in &registry().endpoints {
        let matches = rule.hosts.contains(&host)
            || rule
                .host_suffixes
                .iter()
                .any(|suffix| host_matches_suffix(&host, suffix))
            || normalized.as_ref().is_some_and(|normalized| {
                rule.base_urls.iter().any(|url| {
                    url == normalized || normalize_base_url(url).as_ref() == Some(normalized)
                })
            });
        if matches {
            return rule.endpoint_class.clone();
        }
    }
    if is_local_host(&host) {
        "local".to_string()
    } else {
        "custom".to_string()
    }
}

/// A base URL's host, lowercased; a bare host (with an optional port and path) counts as
/// `https`.
fn url_host(value: &str) -> Option<String> {
    let bare = value
        .chars()
        .take_while(|c| !matches!(c, '/' | '?' | '#'))
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '[' | ']' | '-' | ':'));
    let candidate = if bare && !value.contains("://") {
        format!("https://{value}")
    } else {
        value.to_string()
    };
    let (_, rest) = candidate.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        format!("[{}]", rest.split(']').next()?)
    } else {
        host_port.split(':').next()?.to_string()
    };
    let host = host.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// An http(s) base URL without its query, fragment or trailing slashes, lowercased.
fn normalize_base_url(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let (scheme, _) = candidate.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let without_fragment = candidate.split('#').next()?;
    let without_query = without_fragment.split('?').next()?;
    Some(without_query.trim_end_matches('/').to_ascii_lowercase())
}

fn host_matches_suffix(host: &str, suffix: &str) -> bool {
    if suffix.is_empty() {
        return false;
    }
    if suffix.starts_with('.') || suffix.starts_with('-') {
        host.ends_with(suffix)
    } else {
        host == suffix || host.ends_with(&format!(".{suffix}"))
    }
}

/// This machine by name or loopback address, or a `.localhost`, `.local` or `.internal` name.
fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
