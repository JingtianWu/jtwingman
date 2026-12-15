//! Registry of model providers supported by Codex.
//!
//! Providers can be defined in two places:
//!   1. Built-in defaults compiled into the binary so Codex works out-of-the-box.
//!   2. User-defined entries inside `~/.jtwingman/config.toml` under the `model_providers`
//!      key. These override or extend the defaults at runtime.

pub mod registry;

use codex_api::Provider as ApiProvider;
use codex_api::RetryConfig as ApiRetryConfig;
use codex_protocol::config_types::ModelProviderAuthInfo;
use codex_protocol::error::CodexErr;
use codex_protocol::error::EnvVarError;
use codex_protocol::error::Result as CodexResult;
use codex_utils_redacted_string::RedactedString;
use http::HeaderMap;
use http::header::HeaderName;
use http::header::HeaderValue;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_STREAM_MAX_RETRIES: u64 = 5;
const DEFAULT_REQUEST_MAX_RETRIES: u64 = 4;
pub const DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS: u64 = 15_000;
/// Hard cap for user-configured `stream_max_retries`.
const MAX_STREAM_MAX_RETRIES: u64 = 100;
/// Hard cap for user-configured `request_max_retries`.
const MAX_REQUEST_MAX_RETRIES: u64 = 100;

const OPENAI_PROVIDER_NAME: &str = "OpenAI";
/// ChatGPT's Codex backend, where requests through a ChatGPT sign-in go.
pub const CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
pub const OPENAI_PROVIDER_ID: &str = "openai";
const ANTHROPIC_PROVIDER_NAME: &str = "Anthropic";
pub const ANTHROPIC_PROVIDER_ID: &str = "anthropic";
const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
const CHAT_WIRE_API_REMOVED_ERROR: &str = "`wire_api = \"chat\"` is no longer supported.\nHow to fix: set `wire_api = \"chat_completions\"` for a Chat Completions endpoint, or `wire_api = \"responses\"`, in your provider config.";

/// Wire protocol that the provider speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WireApi {
    /// The Responses API exposed by OpenAI at `/v1/responses`.
    #[default]
    Responses,
    /// Anthropic's Messages API at `/v1/messages`.
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
    /// The Chat Completions API at `/chat/completions`, which OpenAI and many other providers
    /// speak.
    #[serde(rename = "chat_completions")]
    ChatCompletions,
    /// Ollama's native chat API at `/api/chat`.
    #[serde(rename = "ollama")]
    Ollama,
    /// Pi's native message protocol at `/messages`, which Radius speaks.
    #[serde(rename = "pi_messages")]
    PiMessages,
    /// Apple's on-device model, through the Swift helper JT builds on the Mac.
    #[serde(rename = "apple_fm")]
    AppleFm,
    /// The Gemini API's `streamGenerateContent`.
    #[serde(rename = "google_generative_ai")]
    GoogleGenerativeAi,
    /// Amazon Bedrock's Converse API at `/model/<id>/converse-stream`.
    #[serde(rename = "bedrock_converse")]
    BedrockConverse,
}

impl fmt::Display for WireApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Responses => "responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::ChatCompletions => "chat_completions",
            Self::Ollama => "ollama",
            Self::PiMessages => "pi_messages",
            Self::AppleFm => "apple_fm",
            Self::GoogleGenerativeAi => "google_generative_ai",
            Self::BedrockConverse => "bedrock_converse",
        };
        f.write_str(value)
    }
}

impl<'de> Deserialize<'de> for WireApi {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "responses" => Ok(Self::Responses),
            "anthropic_messages" => Ok(Self::AnthropicMessages),
            "chat_completions" => Ok(Self::ChatCompletions),
            "ollama" => Ok(Self::Ollama),
            "pi_messages" => Ok(Self::PiMessages),
            "apple_fm" => Ok(Self::AppleFm),
            "google_generative_ai" => Ok(Self::GoogleGenerativeAi),
            "bedrock_converse" => Ok(Self::BedrockConverse),
            "chat" => Err(serde::de::Error::custom(CHAT_WIRE_API_REMOVED_ERROR)),
            _ => Err(serde::de::Error::unknown_variant(
                &value,
                &[
                    "responses",
                    "anthropic_messages",
                    "chat_completions",
                    "ollama",
                    "pi_messages",
                    "apple_fm",
                    "google_generative_ai",
                    "bedrock_converse",
                ],
            )),
        }
    }
}

/// Serializable representation of a provider definition.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ModelProviderInfo {
    /// Friendly display name.
    #[serde(default)]
    pub name: String,
    /// Base URL for the provider's OpenAI-compatible API.
    pub base_url: Option<String>,
    /// Environment variable that stores the user's API key for this provider.
    pub env_key: Option<String>,

    /// Optional instructions to help the user get a valid value for the
    /// variable and set it.
    pub env_key_instructions: Option<String>,
    /// Value to use with `Authorization: Bearer <token>` header. Use of this
    /// config is discouraged in favor of `env_key` for security reasons, but
    /// this may be necessary when using this programmatically.
    pub experimental_bearer_token: Option<RedactedString>,
    /// Command-backed bearer-token configuration for this provider.
    pub auth: Option<ModelProviderAuthInfo>,
    /// Which wire protocol this provider expects.
    #[serde(default)]
    pub wire_api: WireApi,
    /// Optional query parameters to append to the base URL.
    pub query_params: Option<HashMap<String, RedactedString>>,
    /// Additional HTTP headers to include in requests to this provider where
    /// the (key, value) pairs are the header name and value.
    pub http_headers: Option<HashMap<String, RedactedString>>,
    /// Optional HTTP headers to include in requests to this provider where the
    /// (key, value) pairs are the header name and _environment variable_ whose
    /// value should be used. If the environment variable is not set, or the
    /// value is empty, the header will not be included in the request.
    pub env_http_headers: Option<HashMap<String, String>>,
    /// Maximum number of times to retry a failed HTTP request to this provider.
    pub request_max_retries: Option<u64>,
    /// Number of times to retry reconnecting a dropped streaming response before failing.
    pub stream_max_retries: Option<u64>,
    /// Idle timeout (in milliseconds) to wait for activity on a streaming response before treating
    /// the connection as lost.
    pub stream_idle_timeout_ms: Option<u64>,
    /// Maximum time (in milliseconds) to wait for a websocket connection attempt before treating
    /// it as failed.
    pub websocket_connect_timeout_ms: Option<u64>,
    /// Whether the provider takes OpenAI's credentials. Otherwise it uses its own
    /// credential profiles, else the provider's `env_key` when configured.
    #[serde(default)]
    pub requires_openai_auth: bool,
    /// Whether this provider supports the Responses API WebSocket transport.
    #[serde(default)]
    pub supports_websockets: bool,
    /// Whether this provider supports the standalone web-search endpoint.
    #[serde(default)]
    pub supports_standalone_web_search: bool,
    /// The provider's id, the key that names it under `model_providers`; set when the
    /// providers are loaded, never written to the settings.
    #[serde(skip)]
    #[schemars(skip)]
    pub id: String,
}

impl ModelProviderInfo {
    pub fn validate(&self) -> std::result::Result<(), String> {
        let Some(auth) = self.auth.as_ref() else {
            return Ok(());
        };

        if auth.command.trim().is_empty() {
            return Err("provider auth.command must not be empty".to_string());
        }

        let mut conflicts = Vec::new();
        if self.env_key.is_some() {
            conflicts.push("env_key");
        }
        if self.experimental_bearer_token.is_some() {
            conflicts.push("experimental_bearer_token");
        }
        if self.requires_openai_auth {
            conflicts.push("requires_openai_auth");
        }

        if conflicts.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "provider auth cannot be combined with {}",
                conflicts.join(", ")
            ))
        }
    }

    fn build_header_map(&self) -> CodexResult<HeaderMap> {
        let capacity = self.http_headers.as_ref().map_or(0, HashMap::len)
            + self.env_http_headers.as_ref().map_or(0, HashMap::len);
        let mut headers = HeaderMap::with_capacity(capacity);
        if let Some(extra) = &self.http_headers {
            for (k, v) in extra {
                if let (Ok(name), Ok(value)) =
                    (HeaderName::try_from(k), HeaderValue::try_from(v.as_str()))
                {
                    headers.insert(name, value);
                }
            }
        }

        if let Some(env_headers) = &self.env_http_headers {
            for (header, env_var) in env_headers {
                if let Ok(val) = std::env::var(env_var)
                    && !val.trim().is_empty()
                    && let (Ok(name), Ok(value)) =
                        (HeaderName::try_from(header), HeaderValue::try_from(val))
                {
                    headers.insert(name, value);
                }
            }
        }

        Ok(headers)
    }

    /// The endpoint requests go to: the configured base URL, else OpenAI's.
    pub fn effective_base_url(&self) -> &str {
        self.base_url
            .as_deref()
            .unwrap_or("https://api.openai.com/v1")
    }

    pub fn to_api_provider(&self) -> CodexResult<ApiProvider> {
        let base_url = self.effective_base_url().to_string();

        let headers = self.build_header_map()?;
        let retry = ApiRetryConfig {
            max_attempts: self.request_max_retries(),
            base_delay: Duration::from_millis(200),
            retry_429: false,
            retry_5xx: true,
            retry_transport: true,
        };

        Ok(ApiProvider {
            name: self.name.clone(),
            base_url,
            query_params: self.query_params.clone().map(|params| {
                params
                    .into_iter()
                    .map(|(name, value)| (name, value.into_inner()))
                    .collect()
            }),
            headers,
            retry,
            stream_idle_timeout: self.stream_idle_timeout(),
        })
    }

    /// If `env_key` is Some, returns the API key for this provider if present
    /// (and non-empty) in the environment. If `env_key` is required but
    /// cannot be found, returns an error.
    pub fn api_key(&self) -> CodexResult<Option<String>> {
        match &self.env_key {
            Some(env_key) => {
                let api_key = std::env::var(env_key)
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| {
                        CodexErr::EnvVar(EnvVarError {
                            var: env_key.clone(),
                            instructions: self.env_key_instructions.clone(),
                        })
                    })?;
                Ok(Some(api_key))
            }
            None => Ok(None),
        }
    }

    /// Effective maximum number of request retries for this provider.
    pub fn request_max_retries(&self) -> u64 {
        self.request_max_retries
            .unwrap_or(DEFAULT_REQUEST_MAX_RETRIES)
            .min(MAX_REQUEST_MAX_RETRIES)
    }

    /// Effective maximum number of stream reconnection attempts for this provider.
    pub fn stream_max_retries(&self) -> u64 {
        self.stream_max_retries
            .unwrap_or(DEFAULT_STREAM_MAX_RETRIES)
            .min(MAX_STREAM_MAX_RETRIES)
    }

    /// Effective idle timeout for streaming responses.
    pub fn stream_idle_timeout(&self) -> Duration {
        self.stream_idle_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_millis(DEFAULT_STREAM_IDLE_TIMEOUT_MS))
    }

    /// Effective timeout for websocket connect attempts.
    pub fn websocket_connect_timeout(&self) -> Duration {
        self.websocket_connect_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_millis(DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS))
    }

    pub fn create_openai_provider(base_url: Option<String>) -> ModelProviderInfo {
        ModelProviderInfo {
            name: OPENAI_PROVIDER_NAME.into(),
            base_url,
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            auth: None,
            wire_api: WireApi::Responses,
            query_params: None,
            http_headers: Some(
                [("version".to_string(), env!("CARGO_PKG_VERSION").into())]
                    .into_iter()
                    .collect(),
            ),
            env_http_headers: Some(
                [
                    (
                        "OpenAI-Organization".to_string(),
                        "OPENAI_ORGANIZATION".to_string(),
                    ),
                    ("OpenAI-Project".to_string(), "OPENAI_PROJECT".to_string()),
                ]
                .into_iter()
                .collect(),
            ),
            // Use global defaults for retry/timeout unless overridden in config.toml.
            request_max_retries: None,
            stream_max_retries: None,
            stream_idle_timeout_ms: None,
            websocket_connect_timeout_ms: None,
            requires_openai_auth: true,
            supports_websockets: true,
            supports_standalone_web_search: true,
            id: OPENAI_PROVIDER_ID.into(),
        }
    }

    /// Anthropic's Messages API with the user's Anthropic credentials.
    pub fn create_anthropic_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: ANTHROPIC_PROVIDER_NAME.into(),
            base_url: Some(ANTHROPIC_BASE_URL.into()),
            wire_api: WireApi::AnthropicMessages,
            id: ANTHROPIC_PROVIDER_ID.into(),
            ..ModelProviderInfo::default()
        }
    }

    /// A registry provider JT can serve: one with a base URL whose models each speak a wire API
    /// JT speaks (its own, or another a model names, as OpenCode's do), or a self-hosted
    /// server whose models JT lists from the server.
    pub fn from_registry(provider: &registry::RegistryProvider) -> Option<ModelProviderInfo> {
        let wire_api = registry_wire_api(provider.api.as_deref()?)?;
        let models_spoken = provider.models.iter().all(|model| {
            model
                .api
                .as_deref()
                .is_none_or(|api| registry_wire_api(api).is_some())
        });
        // A provider with no static models is built in when its models come from a list.
        if !models_spoken
            || (provider.models.is_empty()
                && !provider.self_hosted
                && provider.live_catalog.is_none()
                && !provider.models_from_credential
                && !provider.models_from_service)
        {
            return None;
        }
        // A provider whose credential names its endpoint has no base URL of its own.
        let base_url = match provider.base_url.clone() {
            Some(base_url) => Some(base_url),
            None if provider.models_from_credential => None,
            None => return None,
        };
        Some(ModelProviderInfo {
            name: provider.name.clone(),
            base_url,
            http_headers: provider.headers.as_ref().map(|headers| {
                headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone().into()))
                    .collect()
            }),
            wire_api,
            id: provider.id.clone(),
            ..ModelProviderInfo::default()
        })
    }

    /// A provider JT no longer serves ([`REMOVED_PROVIDERS`]). It stays resolvable, so settings
    /// and conversations that name it load, and its requests say what to do instead.
    fn removed(id: &str, name: &str) -> ModelProviderInfo {
        ModelProviderInfo {
            name: name.to_string(),
            id: id.to_string(),
            ..ModelProviderInfo::default()
        }
    }

    /// What to tell the user when this is a provider JT no longer serves; `None` for one the
    /// user configured themselves under the same name.
    pub fn removed_message(&self) -> Option<String> {
        if self.base_url.is_some() {
            return None;
        }
        removed_provider_message(&self.id)
    }

    /// The provider whose credential profiles requests to this one use: OpenAI's for a
    /// provider that takes OpenAI's credentials, else its own.
    pub fn credential_provider(&self) -> &str {
        if self.requires_openai_auth {
            OPENAI_PROVIDER_ID
        } else {
            &self.id
        }
    }

    pub fn is_openai(&self) -> bool {
        self.name == OPENAI_PROVIDER_NAME
    }

    /// Where this provider's account sign-ins send requests in place of its API, when the user
    /// has not configured a base URL: ChatGPT's Codex backend for OpenAI.
    pub fn default_sign_in_base_url(&self) -> Option<&'static str> {
        (self.routes_sign_ins_to_codex_backend() && self.base_url.is_none())
            .then_some(CHATGPT_CODEX_BASE_URL)
    }

    /// Whether this provider's ChatGPT sign-ins go to ChatGPT's Codex backend: OpenAI's own
    /// provider without a key, token or command of its own.
    pub fn routes_sign_ins_to_codex_backend(&self) -> bool {
        self.is_openai()
            && self.requires_openai_auth
            && self.env_key.is_none()
            && self.experimental_bearer_token.is_none()
            && self.auth.is_none()
    }

    pub fn has_command_auth(&self) -> bool {
        self.auth.is_some()
    }
}

/// Built-in default provider list.
pub fn built_in_model_providers(
    openai_base_url: Option<String>,
) -> HashMap<String, ModelProviderInfo> {
    let mut providers = HashMap::from([
        (
            OPENAI_PROVIDER_ID.to_string(),
            ModelProviderInfo::create_openai_provider(openai_base_url),
        ),
        (
            ANTHROPIC_PROVIDER_ID.to_string(),
            ModelProviderInfo::create_anthropic_provider(),
        ),
    ]);
    for provider in &registry::registry().providers {
        if let Some(info) = ModelProviderInfo::from_registry(provider) {
            providers.entry(provider.id.clone()).or_insert(info);
        }
    }
    for (id, name) in REMOVED_PROVIDERS {
        providers.insert(id.to_string(), ModelProviderInfo::removed(id, name));
    }
    providers
}

/// MiniMax's account sign-in, which was a provider of its own beside MiniMax's API keys.
const MINIMAX_PORTAL_PROVIDER_ID: &str = "minimax-portal";

/// Providers JT no longer serves, with their names: each one's only way in presented JT as
/// another product.
const REMOVED_PROVIDERS: [(&str, &str); 3] = [
    ("github-copilot", "GitHub Copilot"),
    ("copilot-proxy", "Copilot Proxy"),
    (MINIMAX_PORTAL_PROVIDER_ID, "MiniMax account"),
];

/// What someone who used a provider JT no longer serves is told.
pub fn removed_provider_message(id: &str) -> Option<String> {
    let (_, name) = REMOVED_PROVIDERS
        .iter()
        .find(|(removed, _)| *removed == id)?;
    if id == MINIMAX_PORTAL_PROVIDER_ID {
        return Some(
            "JT doesn't use MiniMax account sign-ins. Choose MiniMax in Settings and add its API key."
                .to_string(),
        );
    }
    Some(format!(
        "JT doesn't connect to {name}. Choose another provider in Settings and add its API key."
    ))
}

/// The wire API a registry API name speaks, when JT speaks it.
pub fn registry_wire_api(api: &str) -> Option<WireApi> {
    match api {
        "openai-responses" => Some(WireApi::Responses),
        "anthropic-messages" => Some(WireApi::AnthropicMessages),
        "openai-completions" => Some(WireApi::ChatCompletions),
        "ollama" => Some(WireApi::Ollama),
        "pi-messages" => Some(WireApi::PiMessages),
        // JT's name for the helper's native API.
        "apple-fm" => Some(WireApi::AppleFm),
        "google-generative-ai" | "google-vertex" => Some(WireApi::GoogleGenerativeAi),
        "bedrock-converse-stream" => Some(WireApi::BedrockConverse),
        _ => None,
    }
}

impl ModelProviderInfo {
    /// The wire API a request for `model` speaks: the model's own when it names one JT speaks,
    /// else the provider's.
    pub fn wire_api_for(&self, model: &codex_protocol::openai_models::ModelInfo) -> WireApi {
        model
            .wire_api
            .as_deref()
            .and_then(registry_wire_api)
            .unwrap_or(self.wire_api)
    }
}

/// Merge configured providers into the built-in provider catalog.
///
/// Configured providers override registry defaults; JT's OpenAI and Anthropic definitions
/// retain their existing precedence.
pub fn merge_configured_model_providers(
    mut model_providers: HashMap<String, ModelProviderInfo>,
    configured_model_providers: HashMap<String, ModelProviderInfo>,
) -> Result<HashMap<String, ModelProviderInfo>, String> {
    for (key, mut provider) in configured_model_providers {
        provider.id.clone_from(&key);
        if key == OPENAI_PROVIDER_ID || key == ANTHROPIC_PROVIDER_ID {
            model_providers.entry(key).or_insert(provider);
        } else {
            model_providers.insert(key, provider);
        }
    }
    Ok(model_providers)
}

#[cfg(test)]
#[path = "model_provider_info_tests.rs"]
mod tests;
