//! LM Studio's own model list (`/api/v1/models`) as JT catalogs it.

use std::time::Duration;

use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::InputModality;
use http::HeaderMap;
use http::Method;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::self_hosted::DEFAULT_CONTEXT_WINDOW;
use crate::self_hosted::DEFAULT_MAX_TOKENS;
use crate::self_hosted::DiscoveredModel;

pub(crate) const LMSTUDIO_PROVIDER_ID: &str = "lmstudio";
const DEFAULT_BASE_URL: &str = "http://localhost:1234";
/// The context length JT asks LM Studio to load a model with.
pub(crate) const DEFAULT_LOAD_CONTEXT_LENGTH: i64 = 64_000;
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const ENABLED_EFFORTS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

fn without_api_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let lower = trimmed.to_lowercase();
    if lower.ends_with("/api/v1") {
        trimmed[..trimmed.len() - "/api/v1".len()].to_string()
    } else if lower.ends_with("/v1") {
        trimmed[..trimmed.len() - "/v1".len()].to_string()
    } else {
        trimmed.to_string()
    }
}

/// LM Studio's server without `/v1` or `/api/v1`.
pub(crate) fn server_base(configured: &str) -> String {
    let configured = configured.trim();
    let resolved = if configured.is_empty() {
        DEFAULT_BASE_URL
    } else {
        configured
    };
    static HOST: std::sync::LazyLock<Option<regex_lite::Regex>> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(
            r"(?i)^(?:localhost|(?:\d{1,3}\.){3}\d{1,3}|[a-z0-9.-]+\.[a-z]{2,}|[^/\s?#]+:\d+)(?:[/?#].*)?$",
        )
        .ok()
    });
    let explicit_scheme = resolved.to_lowercase().starts_with("http://")
        || resolved.to_lowercase().starts_with("https://");
    let host_like =
        !resolved.starts_with('/') && HOST.as_ref().is_some_and(|host| host.is_match(resolved));
    let fetchable = if explicit_scheme || !host_like {
        resolved.to_string()
    } else {
        format!("http://{resolved}")
    };
    match url::Url::parse(&fetchable) {
        Ok(mut url) if matches!(url.scheme(), "http" | "https") => {
            let path = without_api_path(url.path());
            url.set_path(if path.is_empty() { "/" } else { &path });
            url.set_query(None);
            url.set_fragment(None);
            url.as_str().trim_end_matches('/').to_string()
        }
        _ => {
            let normalized = without_api_path(resolved.trim_end_matches('/'));
            if normalized.is_empty() {
                DEFAULT_BASE_URL.to_string()
            } else {
                normalized
            }
        }
    }
}

fn positive_integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    (number.is_finite()
        && number > 0.0
        && number.fract() == 0.0
        && number <= 9_007_199_254_740_991.0)
        .then_some(number as i64)
}

/// The largest context a loaded instance serves.
pub(crate) fn loaded_context_window(entry: &Map<String, Value>) -> Option<i64> {
    let Some(Value::Array(instances)) = entry.get("loaded_instances") else {
        return None;
    };
    instances
        .iter()
        .filter_map(|instance| {
            positive_integer(
                instance
                    .get("config")
                    .and_then(|config| config.get("context_length")),
            )
        })
        .max()
}

fn reasoning_options(entry: &Map<String, Value>) -> Vec<String> {
    let mut options: Vec<String> = Vec::new();
    let Some(Value::Array(allowed)) = entry
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("reasoning"))
        .and_then(|reasoning| reasoning.get("allowed_options"))
    else {
        return options;
    };
    for option in allowed.iter().filter_map(Value::as_str) {
        let option = option.trim().to_lowercase();
        if !option.is_empty() && !options.contains(&option) {
            options.push(option);
        }
    }
    options
}

/// Each thinking level's effort, for the efforts the model offers.
fn effort_map(efforts: &[String]) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    if efforts.iter().any(|effort| effort == "none") {
        map.insert("off".to_string(), json!("none"));
        map.insert("none".to_string(), json!("none"));
    }
    let max = efforts
        .iter()
        .find(|effort| *effort == "xhigh")
        .or_else(|| efforts.iter().find(|effort| *effort == "high"))
        .or_else(|| efforts.iter().find(|effort| *effort != "none"));
    if let Some(max) = max {
        map.insert("adaptive".to_string(), json!(max));
        map.insert("max".to_string(), json!(max));
    }
    (!map.is_empty()).then_some(map)
}

/// The efforts the OpenAI-compatible API takes for the model's reasoning options.
fn transport_efforts(options: &[String]) -> Vec<String> {
    let binary = options.iter().any(|option| option == "on")
        && options
            .iter()
            .all(|option| option == "on" || option == "off");
    if binary {
        let mut efforts: Vec<String> = Vec::new();
        if options.iter().any(|option| option == "off") {
            efforts.push("none".to_string());
        }
        efforts.extend(ENABLED_EFFORTS.iter().map(|effort| (*effort).to_string()));
        return efforts;
    }
    let mut efforts: Vec<String> = Vec::new();
    for option in options.iter().filter(|option| *option != "on") {
        let effort = if option == "off" {
            "none"
        } else {
            option.as_str()
        };
        if !efforts.iter().any(|existing| existing == effort) {
            efforts.push(effort.to_string());
        }
    }
    efforts
}

/// The request flags of a model that takes a reasoning effort.
fn reasoning_compat(entry: &Map<String, Value>) -> Map<String, Value> {
    let efforts = transport_efforts(&reasoning_options(entry));
    let mut compat = Map::new();
    if !efforts.iter().any(|effort| effort != "none") {
        return compat;
    }
    compat.insert("supportsReasoningEffort".to_string(), json!(true));
    let map = effort_map(&efforts);
    compat.insert("supportedReasoningEfforts".to_string(), json!(efforts));
    if let Some(map) = map {
        compat.insert("reasoningEffortMap".to_string(), Value::Object(map));
    }
    compat
}

/// Whether the model reasons.
fn reasons(entry: &Map<String, Value>) -> bool {
    let Some(reasoning) = entry
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("reasoning"))
        .filter(|reasoning| !reasoning.is_null())
    else {
        return false;
    };
    let options = reasoning_options(entry);
    if !options.is_empty() {
        return options.iter().any(|option| option != "off");
    }
    reasoning
        .get("default")
        .and_then(Value::as_str)
        .map(|default| default.trim().to_lowercase())
        .is_some_and(|default| !default.is_empty() && default != "off")
}

fn capability(entry: &Map<String, Value>, name: &str) -> bool {
    entry
        .get("capabilities")
        .and_then(|capabilities| capabilities.get(name))
        == Some(&Value::Bool(true))
}

/// One listed model with its state tags.
fn map_entry(entry: &Map<String, Value>) -> Option<DiscoveredModel> {
    if entry.get("type").and_then(Value::as_str) != Some("llm") {
        return None;
    }
    let id = entry.get("key").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let loaded = loaded_context_window(entry);
    let context_window =
        positive_integer(entry.get("max_context_length")).unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let effective = loaded.unwrap_or(context_window);
    let context_tokens = loaded.unwrap_or_else(|| context_window.min(DEFAULT_LOAD_CONTEXT_LENGTH));
    let vision = capability(entry, "vision");
    let tool_trained = capability(entry, "trained_for_tool_use");
    let display_name = entry
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(id);
    let mut tags: Vec<&str> = Vec::new();
    match entry.get("format").and_then(Value::as_str) {
        Some("mlx") => tags.push("MLX"),
        Some("gguf") => tags.push("GGUF"),
        _ => {}
    }
    if vision {
        tags.push("vision");
    }
    if tool_trained {
        tags.push("tool-use");
    }
    if loaded.is_some() {
        tags.push("loaded");
    }
    let name = if tags.is_empty() {
        display_name.to_string()
    } else {
        format!("{display_name} ({})", tags.join(", "))
    };
    let mut compat = reasoning_compat(entry);
    if tool_trained {
        compat.insert("supportsTools".to_string(), json!(true));
    }
    compat.insert("supportsUsageInStreaming".to_string(), json!(true));
    Some(DiscoveredModel {
        id: id.to_string(),
        name: Some(name),
        reasoning: reasons(entry),
        input: if vision {
            vec![InputModality::Text, InputModality::Image]
        } else {
            vec![InputModality::Text]
        },
        context_window,
        context_tokens: Some(context_tokens),
        max_tokens: effective.clamp(1, DEFAULT_MAX_TOKENS),
        compat: Some(compat),
    })
}

pub(crate) fn map_wire_models(models: &[Value]) -> Vec<DiscoveredModel> {
    models
        .iter()
        .filter_map(Value::as_object)
        .filter_map(map_entry)
        .collect()
}

fn discovery_error(detail: impl std::fmt::Display) -> CodexErr {
    CodexErr::InvalidRequest(format!("LM Studio model discovery failed: {detail}"))
}

/// The server's model list.
pub(crate) async fn fetch_models<T: HttpTransport>(
    transport: &T,
    server_base: &str,
    headers: &HeaderMap,
) -> CoreResult<Vec<Value>> {
    let mut request = Request::new(Method::GET, format!("{server_base}/api/v1/models"));
    request.timeout = Some(DISCOVERY_TIMEOUT);
    request.headers = headers.clone();
    let response = transport.execute(request).await.map_err(discovery_error)?;
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|error| discovery_error(format!("malformed JSON: {error}")))?;
    let Some(Value::Array(models)) = body.get("models") else {
        return Err(discovery_error("the model list must contain models[]"));
    };
    let valid: Vec<Value> = models
        .iter()
        .filter(|model| model.is_object())
        .cloned()
        .collect();
    if !models.is_empty() && valid.is_empty() {
        return Err(discovery_error("malformed JSON response"));
    }
    Ok(valid)
}

#[cfg(test)]
#[path = "lmstudio_tests.rs"]
mod tests;
