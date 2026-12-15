//! LM Studio's request handling: the model is loaded at the context the conversation needs before
//! each request (one load shared by concurrent requests, failed loads backed off), and the request
//! names the loaded instance.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::TransportError;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model::CompletionsModel;

pub const LMSTUDIO_PROVIDER_ID: &str = "lmstudio";
/// The key LM Studio's local setup stores when the server takes none.
const LOCAL_KEY_PLACEHOLDER: &str = "lmstudio-local";
const DEFAULT_LOAD_CONTEXT_LENGTH: u64 = 64_000;
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
const BACKOFF_BASE: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
const ERROR_BODY_LIMIT: usize = 8 * 1024;

/// The model a request should name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedModel {
    /// The loadable key, a variant's base key when the request named a variant.
    pub model_key: String,
    /// The loaded instance the request routes to.
    pub instance_id: Option<String>,
}

/// A failed load: why, and the key the server resolved, when it got that far.
#[derive(Debug, Clone)]
struct LoadError {
    message: String,
    resolved_key: Option<String>,
}

struct Cooldown {
    until: Instant,
    failures: u32,
    resolved_key: Option<String>,
}

type SharedLoad = Shared<BoxFuture<'static, Result<PreparedModel, LoadError>>>;

static IN_FLIGHT: LazyLock<Mutex<HashMap<String, SharedLoad>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static COOLDOWNS: LazyLock<Mutex<HashMap<String, Cooldown>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// LM Studio reads usage from the stream, and its GGUF grammar rejects `pattern`.
pub(super) fn prepare(model: &mut CompletionsModel) {
    model
        .compat
        .insert("supportsUsageInStreaming".to_string(), json!(true));
    let mut keywords: Vec<Value> = Vec::new();
    let existing = match model.compat.get("unsupportedToolSchemaKeywords") {
        Some(Value::Array(existing)) => existing.clone(),
        _ => Vec::new(),
    };
    for keyword in existing
        .into_iter()
        .filter(Value::is_string)
        .chain([json!("pattern")])
    {
        if !keywords.contains(&keyword) {
            keywords.push(keyword);
        }
    }
    model.compat.insert(
        "unsupportedToolSchemaKeywords".to_string(),
        Value::Array(keywords),
    );
}

/// The model key without a `lmstudio/` prefix.
pub fn model_key(model_id: &str) -> String {
    let trimmed = model_id.trim();
    match trimmed.get(..9) {
        Some(prefix) if prefix.eq_ignore_ascii_case("lmstudio/") => trimmed[9..].trim().to_string(),
        _ => trimmed.to_string(),
    }
}

/// The server without its `/v1` API path.
fn server_base(inference_base_url: &str) -> String {
    let trimmed = inference_base_url.trim().trim_end_matches('/');
    let lower = trimmed.to_lowercase();
    if lower.ends_with("/api/v1") {
        trimmed[..trimmed.len() - 7].to_string()
    } else if lower.ends_with("/v1") {
        trimmed[..trimmed.len() - 3].to_string()
    } else {
        trimmed.to_string()
    }
}

/// A real key replaces any configured authorization.
fn auth_headers(api_key: Option<&str>, headers: &HeaderMap, json: bool) -> HeaderMap {
    let mut headers = headers.clone();
    if let Some(key) = api_key
        .map(str::trim)
        .filter(|key| !key.is_empty() && *key != LOCAL_KEY_PLACEHOLDER)
        && let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}"))
    {
        headers.remove("authorization");
        headers.insert("authorization", value);
    }
    if json {
        headers.insert("content-type", HeaderValue::from_static("application/json"));
    }
    headers
}

fn positive(value: Option<&Value>) -> Option<u64> {
    value?.as_u64().filter(|value| *value > 0)
}

fn loaded_context(entry: &Map<String, Value>) -> Option<u64> {
    let Some(Value::Array(instances)) = entry.get("loaded_instances") else {
        return None;
    };
    instances
        .iter()
        .filter_map(|instance| {
            positive(
                instance
                    .get("config")
                    .and_then(|config| config.get("context_length")),
            )
        })
        .max()
}

/// A variant names its base model's loadable key.
fn entry_key(entry: &Map<String, Value>) -> Option<&str> {
    entry.get("key").and_then(Value::as_str).map(str::trim)
}

fn canonical_key(model_key: &str, models: &[Map<String, Value>]) -> String {
    if models
        .iter()
        .any(|entry| entry_key(entry) == Some(model_key))
    {
        return model_key.to_string();
    }
    let wanted = model_key.to_lowercase();
    for entry in models {
        let Some(key) = entry_key(entry).filter(|key| !key.is_empty()) else {
            continue;
        };
        let selected = entry
            .get("selected_variant")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let variants = entry.get("variants").and_then(Value::as_array);
        if selected.to_lowercase() == wanted
            || variants
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|variant| variant.trim().to_lowercase() == wanted)
        {
            return key.to_string();
        }
    }
    model_key.to_string()
}

/// A load error's text without the request's credentials.
fn redact(text: &str, headers: &HeaderMap) -> String {
    let mut credentials: Vec<String> = Vec::new();
    for (name, value) in headers {
        if name.as_str() == "content-type" {
            continue;
        }
        let Ok(value) = value.to_str().map(str::trim) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        credentials.push(value.to_string());
        if name.as_str() == "authorization"
            && let Some((_, token)) = value.split_once(char::is_whitespace)
        {
            credentials.push(token.trim_start().to_string());
        }
    }
    credentials.sort_by_key(|credential| std::cmp::Reverse(credential.len()));
    credentials
        .iter()
        .fold(text.to_string(), |redacted, credential| {
            redacted.replace(credential, "***")
        })
}

async fn list_models<T: HttpTransport>(
    transport: &T,
    server: &str,
    headers: &HeaderMap,
) -> Result<Vec<Map<String, Value>>, String> {
    let mut request = Request::new(Method::GET, format!("{server}/api/v1/models"));
    request.timeout = Some(LOAD_TIMEOUT);
    request.headers = headers.clone();
    match transport.execute(request).await {
        Ok(response) => {
            let body: Value = serde_json::from_slice(&response.body).map_err(|error| {
                format!("LM Studio model list: malformed JSON response: {error}")
            })?;
            match body.get("models") {
                Some(Value::Array(models)) => Ok(models
                    .iter()
                    .filter_map(Value::as_object)
                    .cloned()
                    .collect()),
                _ => Err("LM Studio model list: malformed JSON response".to_string()),
            }
        }
        Err(TransportError::Http { status, .. }) => Err(format!(
            "LM Studio model discovery failed ({})",
            status.as_u16()
        )),
        Err(error) => Err(format!("LM Studio model discovery failed: {error}")),
    }
}

/// Loads the model with the context asked for, unless it is loaded with enough already.
async fn load<T: HttpTransport>(
    transport: &T,
    server: &str,
    model_key: &str,
    requested_context: Option<u64>,
    api_key: Option<&str>,
    headers: &HeaderMap,
) -> Result<PreparedModel, LoadError> {
    let failure = |message: String, resolved_key: Option<String>| LoadError {
        message,
        resolved_key,
    };
    if model_key.is_empty() {
        return Err(failure("LM Studio model key is required".to_string(), None));
    }
    let models = list_models(transport, server, &auth_headers(api_key, headers, false))
        .await
        .map_err(|message| failure(message, None))?;
    let key = canonical_key(model_key, &models);
    let matching = models.iter().find(|entry| {
        entry.get("key").and_then(Value::as_str).map(str::trim) == Some(key.as_str())
    });
    let loaded = matching.and_then(loaded_context);
    let advertised = matching.and_then(|entry| positive(entry.get("max_context_length")));
    let wanted = requested_context.unwrap_or(DEFAULT_LOAD_CONTEXT_LENGTH);
    let context_for_load = advertised.map_or(wanted, |limit| wanted.min(limit));
    if loaded.is_some_and(|loaded| loaded >= context_for_load) {
        let instance_id = matching
            .and_then(|entry| entry.get("loaded_instances"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|instance| {
                instance
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.trim().is_empty())
                    && positive(
                        instance
                            .get("config")
                            .and_then(|config| config.get("context_length")),
                    )
                    .unwrap_or(0)
                        >= context_for_load
            })
            .and_then(|instance| instance.get("id").and_then(Value::as_str))
            .map(|id| id.trim().to_string());
        return Ok(PreparedModel {
            model_key: key,
            instance_id,
        });
    }
    let request_headers = auth_headers(api_key, headers, true);
    let mut request = Request::new(Method::POST, format!("{server}/api/v1/models/load"))
        .with_json(&json!({ "model": key, "context_length": context_for_load }));
    request.timeout = Some(LOAD_TIMEOUT);
    request.headers = request_headers.clone();
    let response = match transport.execute(request).await {
        Ok(response) => response,
        Err(TransportError::Http { status, body, .. }) => {
            // A truncated body may hold part of a credential; then no detail is given.
            let detail = body
                .filter(|body| body.len() <= ERROR_BODY_LIMIT)
                .map(|body| redact(&body, &request_headers))
                .filter(|body| !body.is_empty())
                .map(|body| format!(": {body}"))
                .unwrap_or_default();
            return Err(failure(
                format!("LM Studio model load failed ({}){detail}", status.as_u16()),
                Some(key),
            ));
        }
        Err(error) => return Err(failure(error.to_string(), Some(key))),
    };
    let payload: Value = serde_json::from_slice(&response.body).map_err(|error| {
        failure(
            format!("LM Studio model load: malformed JSON response: {error}"),
            Some(key.clone()),
        )
    })?;
    if let Some(status) = payload.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("loaded")
    {
        return Err(failure(
            format!(
                "LM Studio model load returned unexpected status: {}",
                redact(status, &request_headers)
            ),
            Some(key),
        ));
    }
    Ok(PreparedModel {
        model_key: key,
        instance_id: payload
            .get("instance_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
    })
}

fn backoff(failures: u32) -> Duration {
    BACKOFF_BASE
        .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
        .min(BACKOFF_MAX)
}

/// The model the request names after LM Studio has loaded it. A failed or backed-off load lets
/// the request go ahead with what is known.
pub async fn prepare_for_inference<T: HttpTransport + Clone + 'static>(
    transport: &T,
    model: &CompletionsModel,
    api_key: Option<&str>,
    headers: &HeaderMap,
) -> Option<PreparedModel> {
    let key = model_key(&model.id);
    if key.is_empty() {
        return None;
    }
    let server = server_base(&model.base_url);
    let requested_context = model.context_window;
    let preload_key = format!(
        "{server}/v1::{key}::{}",
        requested_context.map_or_else(|| "default".to_string(), |context| context.to_string())
    );
    let cooling = {
        let cooldowns = COOLDOWNS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cooldowns
            .get(&preload_key)
            .filter(|cooldown| cooldown.until > Instant::now())
            .map(|cooldown| (cooldown.failures, cooldown.resolved_key.clone()))
    };
    let shared = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match (in_flight.get(&preload_key), &cooling) {
            (Some(shared), _) => Some(shared.clone()),
            (None, Some(_)) => None,
            (None, None) => {
                let transport = transport.clone();
                let api_key = api_key.map(str::to_string);
                let headers = headers.clone();
                let server = server.clone();
                let key = key.clone();
                let task_key = preload_key.clone();
                // A caller owns its wait, not the load shared with other conversations.
                let shared = tokio::spawn(async move {
                    let result = load(
                        &transport,
                        &server,
                        &key,
                        requested_context,
                        api_key.as_deref(),
                        &headers,
                    )
                    .await;
                    let mut cooldowns = COOLDOWNS
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match &result {
                        Ok(_) => {
                            cooldowns.remove(&task_key);
                        }
                        Err(error) => {
                            let previous = cooldowns.get(&task_key);
                            let failures = previous.map_or(0, |cooldown| cooldown.failures) + 1;
                            let resolved_key = error.resolved_key.clone().or_else(|| {
                                previous.and_then(|cooldown| cooldown.resolved_key.clone())
                            });
                            cooldowns.insert(
                                task_key.clone(),
                                Cooldown {
                                    until: Instant::now() + backoff(failures),
                                    failures,
                                    resolved_key,
                                },
                            );
                        }
                    }
                    IN_FLIGHT
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&task_key);
                    result
                })
                .map(|result| {
                    result.unwrap_or_else(|error| {
                        Err(LoadError {
                            message: error.to_string(),
                            resolved_key: None,
                        })
                    })
                })
                .boxed()
                .shared();
                in_flight.insert(preload_key.clone(), shared.clone());
                Some(shared)
            }
        }
    };
    let Some(shared) = shared else {
        let (failures, resolved_key) = cooling.unwrap_or_default();
        tracing::debug!(
            "LM Studio preload for \"{key}\" skipped while backoff is active ({failures} prior failures)"
        );
        return resolved_key.map(|model_key| PreparedModel {
            model_key,
            instance_id: None,
        });
    };
    match shared.await {
        Ok(prepared) => Some(prepared),
        Err(error) => {
            let (failures, wait) = COOLDOWNS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&preload_key)
                .map(|cooldown| {
                    (
                        cooldown.failures,
                        cooldown.until.saturating_duration_since(Instant::now()),
                    )
                })
                .unwrap_or((1, Duration::ZERO));
            tracing::warn!(
                "LM Studio inference preload failed for \"{key}\" ({failures} consecutive failure{}, next preload attempt skipped for ~{}s); continuing without preload: {}",
                if failures == 1 { "" } else { "s" },
                wait.as_secs(),
                error.message
            );
            error.resolved_key.map(|model_key| PreparedModel {
                model_key,
                instance_id: None,
            })
        }
    }
}

#[cfg(test)]
#[path = "lmstudio_tests.rs"]
mod tests;
