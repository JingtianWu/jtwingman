//! Ollama's own model list (`/api/tags`, with `/api/show` per model) as JT catalogs it.

use std::time::Duration;

use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::RequestBody;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use codex_ollama::model::CLOUD_DEFAULT_MODELS;
use codex_ollama::model::OLLAMA_DEFAULT_BASE_URL;
use codex_ollama::model::OLLAMA_LOCAL_KEY;
use codex_ollama::model::is_cloud_model_ref;
use codex_ollama::model::is_hosted_cloud;
use codex_ollama::model::is_local_base_url;
use codex_ollama::model::normalize_cloud_model_id;
use codex_ollama::model::supports_cloud_full_thinking_effort;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::InputModality;
use futures::future::join_all;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::self_hosted::DEFAULT_CONTEXT_WINDOW;
use crate::self_hosted::DEFAULT_MAX_TOKENS;
use crate::self_hosted::DiscoveredModel;

pub(crate) const OLLAMA_PROVIDER_ID: &str = codex_ollama::model::OLLAMA_PROVIDER_ID;
/// The context JT asks a local server to allocate, at most.
const LOCAL_CONTEXT_TOKENS: i64 = 32_768;
const SHOW_CONCURRENCY: usize = 8;
const CONTEXT_ENRICH_LIMIT: usize = 200;
const MAX_DISCOVERY_PROBES: usize = CONTEXT_ENRICH_LIMIT * 4;
const SHOW_TIMEOUT: Duration = Duration::from_secs(3);
const TAGS_TIMEOUT: Duration = Duration::from_secs(5);
const API_KEY_ENV_VAR: &str = "OLLAMA_API_KEY";

/// The credential a request to the Ollama server at `base_url` carries: never the local setup's
/// marker, and on a server on the user's network only a stored or explicitly command-backed key,
/// not an ambient cloud key.
pub fn server_auth(
    auth: Option<CodexAuth>,
    base_url: &str,
    provider: &ModelProviderInfo,
) -> Option<CodexAuth> {
    let auth = auth?;
    let key = auth.api_key()?.trim();
    if key.is_empty() || key == OLLAMA_LOCAL_KEY || key == API_KEY_ENV_VAR {
        return None;
    }
    if provider.auth.is_none() && is_local_base_url(base_url) {
        let ambient = std::env::var(API_KEY_ENV_VAR).is_ok_and(|value| value.trim() == key);
        if auth.profile_id().is_none() || ambient {
            return None;
        }
    }
    Some(auth)
}

/// The server without the `/v1` an OpenAI-compatible base adds.
pub(crate) fn api_base(configured: &str) -> String {
    let trimmed = configured.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return OLLAMA_DEFAULT_BASE_URL.to_string();
    }
    if trimmed.to_lowercase().ends_with("/v1") {
        trimmed[..trimmed.len() - "/v1".len()].to_string()
    } else {
        trimmed.to_string()
    }
}

/// One model the server lists.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TagModel {
    pub(crate) name: String,
    pub(crate) remote: bool,
    pub(crate) capabilities: Option<Vec<String>>,
    pub(crate) context_length: Option<i64>,
}

/// What `/api/show` says of a model.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ShowInfo {
    pub(crate) context_window: Option<i64>,
    pub(crate) capabilities: Option<Vec<String>>,
    /// The request failed, as opposed to a response without capabilities.
    pub(crate) failed: bool,
}

/// A listed model with what inspection added.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InspectedModel {
    pub(crate) name: String,
    pub(crate) context_window: Option<i64>,
    pub(crate) capabilities: Option<Vec<String>>,
    /// The capabilities came from the list, inspection naming none.
    pub(crate) capabilities_from_list: bool,
    pub(crate) failed: bool,
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    let Some(Value::Array(values)) = value else {
        return None;
    };
    Some(
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

fn non_blank(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

fn tag_model(row: &Map<String, Value>) -> Option<TagModel> {
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())?;
    Some(TagModel {
        name: name.to_string(),
        // Remote stubs can name only the upstream model, without a host or cloud suffix.
        remote: non_blank(row.get("remote_host"))
            || non_blank(row.get("remote_model"))
            || is_cloud_model_ref(name),
        capabilities: strings(row.get("capabilities")),
        context_length: row
            .get("details")
            .and_then(|details| details.get("context_length"))
            .and_then(Value::as_i64),
    })
}

/// The models of a `/api/tags` response.
pub(crate) fn tag_models(body: &Value) -> Option<Vec<TagModel>> {
    let Some(Value::Array(rows)) = body.get("models") else {
        return None;
    };
    Some(
        rows.iter()
            .filter_map(Value::as_object)
            .filter_map(tag_model)
            .collect(),
    )
}

/// The last positive `num_ctx` the model's parameters set.
fn num_ctx_parameter(parameters: &str) -> Option<i64> {
    parameters
        .lines()
        .filter_map(|line| {
            let value = line.trim().strip_prefix("num_ctx")?;
            if !value.starts_with(char::is_whitespace) {
                return None;
            }
            let value = value.trim_start();
            let end = value
                .char_indices()
                .find(|(index, c)| !(c.is_ascii_digit() || (*index == 0 && *c == '-')))
                .map_or(value.len(), |(index, _)| index);
            // A number cut by a word character is not a whole token.
            if value[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                return None;
            }
            value[..end].parse::<i64>().ok().filter(|value| *value > 0)
        })
        .next_back()
}

/// The context and capabilities a `/api/show` response names.
pub(crate) fn show_info(body: &Value) -> ShowInfo {
    let mut context_window = body
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| {
            info.iter().find_map(|(key, value)| {
                let value = value.as_f64().filter(|value| value.is_finite())?.floor();
                (key.ends_with(".context_length") && value > 0.0).then_some(value as i64)
            })
        });
    if let Some(parameter) = body
        .get("parameters")
        .and_then(Value::as_str)
        .and_then(num_ctx_parameter)
        && context_window.is_none_or(|context| parameter > context)
    {
        context_window = Some(parameter);
    }
    ShowInfo {
        context_window,
        capabilities: strings(body.get("capabilities")),
        failed: false,
    }
}

fn has(capabilities: Option<&Vec<String>>, name: &str) -> bool {
    capabilities.is_some_and(|capabilities| capabilities.iter().any(|entry| entry == name))
}

fn is_embedding_only(capabilities: Option<&Vec<String>>) -> bool {
    has(capabilities, "embedding") && !has(capabilities, "completion")
}

/// Whether the model's name says it reasons.
fn named_for_reasoning(model_id: &str) -> bool {
    let lower = model_id.to_lowercase();
    ["r1", "reasoning", "think", "reason"]
        .iter()
        .any(|word| lower.contains(word))
}

/// A listed model with what `/api/show` says of it.
pub(crate) fn merge(model: &TagModel, info: ShowInfo) -> InspectedModel {
    let incomplete = info.capabilities.is_none()
        && model.capabilities.is_some()
        && model.remote
        && !is_embedding_only(model.capabilities.as_ref());
    let capabilities = if incomplete {
        let mut capabilities = model.capabilities.clone().unwrap_or_default();
        if !info.failed {
            capabilities.push("tools".to_string());
        }
        if named_for_reasoning(&model.name) {
            capabilities.push("thinking".to_string());
        }
        let mut unique: Vec<String> = Vec::new();
        for capability in capabilities {
            if !unique.contains(&capability) {
                unique.push(capability);
            }
        }
        Some(unique)
    } else {
        info.capabilities.or_else(|| model.capabilities.clone())
    };
    InspectedModel {
        name: model.name.clone(),
        context_window: info.context_window.or(model.context_length),
        capabilities,
        capabilities_from_list: incomplete,
        failed: info.failed,
    }
}

/// A model that answers chat.
fn completes(model: &InspectedModel) -> bool {
    let capabilities = model.capabilities.as_ref();
    if is_embedding_only(capabilities) {
        return false;
    }
    has(capabilities, "completion") || capabilities.is_none() || model.capabilities_from_list
}

/// A model as JT catalogs it.
pub(crate) fn catalog_model(model: &InspectedModel, base_url: &str) -> DiscoveredModel {
    let capabilities = model.capabilities.as_ref();
    let context_window = model
        .context_window
        .or_else(|| {
            let normalized = normalize_cloud_model_id(&model.name);
            CLOUD_DEFAULT_MODELS
                .iter()
                .find(|(id, _)| *id == normalized)
                .map(|(_, context)| *context)
        })
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let cloud = is_cloud_model_ref(&model.name);
    // A local server allocates its cache from `num_ctx`; a hosted route's context is not local.
    let context_tokens =
        (!is_hosted_cloud(base_url) && !cloud).then_some(context_window.min(LOCAL_CONTEXT_TOKENS));
    let mut compat = Map::new();
    compat.insert(
        "supportsTools".to_string(),
        json!(capabilities.map_or(!model.failed, |_| has(capabilities, "tools"))),
    );
    compat.insert("supportsUsageInStreaming".to_string(), json!(true));
    compat.insert(
        "supportsJsonSchemaResponseFormat".to_string(),
        json!(!cloud),
    );
    DiscoveredModel {
        id: model.name.clone(),
        name: None,
        reasoning: supports_cloud_full_thinking_effort(&model.name)
            || capabilities.map_or_else(
                || named_for_reasoning(&model.name),
                |_| has(capabilities, "thinking"),
            ),
        input: if has(capabilities, "vision") {
            vec![InputModality::Text, InputModality::Image]
        } else {
            vec![InputModality::Text]
        },
        context_window,
        context_tokens,
        max_tokens: DEFAULT_MAX_TOKENS,
        compat: Some(compat),
    }
}

fn discovery_error(detail: impl std::fmt::Display) -> CodexErr {
    CodexErr::InvalidRequest(format!("Ollama model discovery failed: {detail}"))
}

fn json_headers(headers: &HeaderMap) -> HeaderMap {
    let mut headers = headers.clone();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers
}

/// The server's models.
pub(crate) async fn fetch_tags<T: HttpTransport>(
    transport: &T,
    api_base: &str,
    headers: &HeaderMap,
) -> CoreResult<Vec<TagModel>> {
    let mut request = Request::new(Method::GET, format!("{api_base}/api/tags"));
    request.timeout = Some(TAGS_TIMEOUT);
    request.headers = headers.clone();
    let response = transport.execute(request).await.map_err(discovery_error)?;
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|error| discovery_error(format!("malformed JSON: {error}")))?;
    tag_models(&body).ok_or_else(|| discovery_error("the model list must contain models[]"))
}

/// One model's inspection; a failed request marks it failed.
async fn show<T: HttpTransport>(
    transport: &T,
    api_base: &str,
    headers: &HeaderMap,
    model: &str,
) -> ShowInfo {
    let mut request = Request::new(Method::POST, format!("{api_base}/api/show"));
    request.timeout = Some(SHOW_TIMEOUT);
    request.headers = json_headers(headers);
    request.body = Some(RequestBody::Json(json!({ "model": model })));
    let failed = ShowInfo {
        failed: true,
        ..ShowInfo::default()
    };
    let Ok(response) = transport.execute(request).await else {
        return failed;
    };
    serde_json::from_slice::<Value>(&response.body).map_or(failed, |body| show_info(&body))
}

/// The server's chat models, each inspected, up to the enrichment limit.
pub(crate) async fn discover<T: HttpTransport>(
    transport: &T,
    api_base: &str,
    headers: &HeaderMap,
) -> CoreResult<Vec<DiscoveredModel>> {
    let models = fetch_tags(transport, api_base, headers).await?;
    let probes = models.len().min(MAX_DISCOVERY_PROBES);
    let mut catalog: Vec<DiscoveredModel> = Vec::new();
    for batch in models[..probes].chunks(SHOW_CONCURRENCY) {
        let infos = join_all(
            batch
                .iter()
                .map(|model| show(transport, api_base, headers, &model.name)),
        )
        .await;
        for (model, info) in batch.iter().zip(infos) {
            let inspected = merge(model, info);
            if completes(&inspected) {
                catalog.push(catalog_model(&inspected, api_base));
                if catalog.len() == CONTEXT_ENRICH_LIMIT {
                    return Ok(catalog);
                }
            }
        }
    }
    Ok(catalog)
}

#[cfg(test)]
#[path = "ollama_tests.rs"]
mod tests;
