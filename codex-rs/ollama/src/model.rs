//! The Ollama model a request names, and how local servers are told from Ollama's hosted service.

use std::net::IpAddr;

use codex_protocol::openai_models::InputModality;

/// The contract's API name for Ollama's native chat.
pub const OLLAMA_API: &str = "ollama";
pub const OLLAMA_PROVIDER_ID: &str = "ollama";
pub const OLLAMA_CLOUD_PROVIDER_ID: &str = "ollama-cloud";
pub const OLLAMA_DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";
pub const OLLAMA_CLOUD_BASE_URL: &str = "https://ollama.com";
/// The key Ollama's local setup stores when the server takes none.
pub const OLLAMA_LOCAL_KEY: &str = "ollama-local";
/// The hosted models Ollama's setup offers first, with their context windows; the first is the
/// setup default.
pub const CLOUD_DEFAULT_MODELS: [(&str, i64); 5] = [
    ("minimax-m2.7", 196_608),
    ("minimax-m3", 524_288),
    ("kimi-k3", 1_048_576),
    ("glm-5.1", 202_752),
    ("glm-5.2", 1_000_000),
];

/// An Ollama model.
#[derive(Debug, Clone, PartialEq)]
pub struct OllamaModel {
    pub provider: String,
    pub id: String,
    /// The server, without an API path.
    pub base_url: String,
    /// The catalog's reasoning flag, when it names one.
    pub reasoning: Option<bool>,
    pub input: Vec<InputModality>,
    /// The context the conversation is held to, when the catalog names one.
    pub context_tokens: Option<u64>,
}

/// The base of a model ref and its `:cloud`, `:local` or `-cloud` source suffix.
fn source_suffix(model_ref: &str) -> Option<(&str, &'static str)> {
    let separator = model_ref.rfind(':')?;
    let source = &model_ref[separator + 1..];
    if source == "cloud" || source == "local" {
        return Some((
            &model_ref[..separator],
            if source == "cloud" { "cloud" } else { "local" },
        ));
    }
    if !source.contains('/') && source.ends_with("-cloud") {
        return Some((&model_ref[..model_ref.len() - "-cloud".len()], "cloud"));
    }
    None
}

/// A model ref with one hosted source suffix.
pub fn is_cloud_model_ref(model_ref: &str) -> bool {
    let normalized = model_ref.trim().to_lowercase();
    if normalized.is_empty() {
        return false;
    }
    source_suffix(&normalized)
        .is_some_and(|(base, source)| source == "cloud" && source_suffix(base).is_none())
}

/// A base URL on Ollama's hosted origin.
pub fn is_cloud_origin(base_url: &str) -> bool {
    url::Url::parse(base_url)
        .is_ok_and(|url| url.origin().ascii_serialization() == OLLAMA_CLOUD_BASE_URL)
}

/// A base URL on Ollama's hosted service or one of its subdomains.
pub fn is_hosted_cloud(base_url: &str) -> bool {
    url::Url::parse(base_url).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            let host = host.to_lowercase();
            host == "ollama.com" || host.ends_with(".ollama.com")
        })
    })
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
        }
    }
}

/// A server on this machine or its local network, which no ambient cloud key reaches; an unparsable
/// URL is not local.
pub fn is_local_base_url(base_url: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url) else {
        return false;
    };
    match url.host() {
        None => false,
        Some(url::Host::Ipv4(ip)) => {
            let [first, second, ..] = ip.octets();
            is_loopback_ip(IpAddr::V4(ip))
                || ip.is_unspecified()
                || first == 10
                || (first == 172 && (16..=31).contains(&second))
                || (first == 192 && second == 168)
        }
        Some(url::Host::Ipv6(ip)) => {
            let first = ip.segments()[0];
            is_loopback_ip(IpAddr::V6(ip))
                || ip.is_unspecified()
                || (first & 0xffc0) == 0xfe80
                || (first & 0xfe00) == 0xfc00
        }
        Some(url::Host::Domain(host)) => {
            let host = host.to_lowercase();
            host.trim_end_matches('.') == "localhost"
                || matches!(
                    host.as_str(),
                    "docker.orb.internal" | "host.docker.internal" | "host.orb.internal"
                )
                || host.ends_with(".localhost")
                || host.ends_with(".local")
                || !host.contains('.')
        }
    }
}

/// A request to Ollama's hosted service rather than a server the user runs.
pub fn is_hosted_route(model: &OllamaModel) -> bool {
    model.provider == OLLAMA_CLOUD_PROVIDER_ID
        || is_cloud_model_ref(&model.id)
        || is_cloud_origin(&model.base_url)
}

/// The id Ollama's API names, without a provider prefix.
pub fn wire_model_id(model_id: &str, provider: &str) -> String {
    let trimmed = model_id.trim();
    let mut candidates: Vec<&str> = Vec::new();
    for candidate in [provider.trim(), OLLAMA_PROVIDER_ID] {
        if !candidate.is_empty() && !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for candidate in candidates {
        if let Some(rest) = trimmed.strip_prefix(&format!("{candidate}/")) {
            return rest.to_string();
        }
    }
    trimmed.to_string()
}

/// A Cloud model id without its `:cloud` or `-cloud` suffix.
pub fn normalize_cloud_model_id(model_id: &str) -> String {
    let lower = model_id.trim().to_lowercase();
    lower
        .strip_suffix(":cloud")
        .or_else(|| lower.strip_suffix("-cloud"))
        .unwrap_or(&lower)
        .to_string()
}

/// Hosted families that take low, medium, high and max.
pub fn supports_cloud_full_thinking_effort(model_id: &str) -> bool {
    let normalized = normalize_cloud_model_id(model_id);
    normalized == "glm-5.2" || normalized == "deepseek-v4-flash" || normalized == "deepseek-v4-pro"
}

/// Ollama's own max effort, on its hosted service only.
pub fn supports_native_max(model: &OllamaModel) -> bool {
    model.provider == OLLAMA_CLOUD_PROVIDER_ID && supports_cloud_full_thinking_effort(&model.id)
}

/// A Kimi model on Ollama's hosted service.
pub fn is_cloud_kimi_model_ref(model_id: &str) -> bool {
    let normalized = model_id.to_lowercase();
    let wire = normalized
        .split_once('/')
        .map_or(normalized.as_str(), |(_, rest)| rest);
    wire.starts_with("kimi-k") && wire.contains(":cloud")
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
