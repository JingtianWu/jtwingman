//! The models a self-hosted server lists, and where each kind of server is found.

use std::sync::Arc;
use std::time::Duration;

use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::ReqwestTransport;
use codex_http_client::TransportError;
use codex_login::AuthManager;
use codex_login::default_client::create_client_for_route_async;
use codex_model_provider_info::ModelProviderInfo;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use futures::StreamExt;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde_json::Map;
use serde_json::Value;
use tokio::time::Instant;

use crate::auth::resolve_provider_auth;
use crate::lmstudio;
use crate::lmstudio::LMSTUDIO_PROVIDER_ID;
use crate::ollama;
use crate::ollama::OLLAMA_PROVIDER_ID;
use crate::registry_catalog::self_hosted_model_info;

/// A self-hosted catalog entry's context window when the server names none.
pub(crate) const DEFAULT_CONTEXT_WINDOW: i64 = 128_000;
/// A self-hosted catalog entry's output limit when the server names none.
pub(crate) const DEFAULT_MAX_TOKENS: i64 = 8192;
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const PROPS_TIMEOUT: Duration = Duration::from_millis(2_500);
const DISCOVERY_JSON_MAX_BYTES: usize = 16 * 1024 * 1024;
const RUNTIME_CONTEXT_MAX_MODELS: usize = 200;
const RUNTIME_CONTEXT_CONCURRENCY: usize = 8;
const CONTEXT_WINDOW_FIELDS: [&str; 4] = [
    "context_length",
    "context_window",
    "context_size",
    "max_model_len",
];
const LLAMA_CPP_PROVIDER_ID: &str = "llama-cpp";

/// Where and how a server is asked for its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Discovery {
    /// The OpenAI-compatible API, such as `http://127.0.0.1:8000/v1`.
    pub(crate) inference_base_url: String,
    /// The server itself, without the `/v1` the API adds.
    pub(crate) server_base_url: String,
    pub(crate) health_path: Option<&'static str>,
    /// Ask the server's own `/models` before the API's.
    pub(crate) server_first: bool,
    /// A llama.cpp router reports each model's status and answers `/props` per model.
    pub(crate) router_model_props: bool,
    /// Read each model's context from the server's `/props`.
    pub(crate) runtime_context: bool,
}

/// How `provider_id` at `base_url` is asked for its models: LM Studio and Ollama by their own
/// APIs, llama.cpp's server by its origin, health check and router, other servers at their
/// OpenAI-compatible API.
pub(crate) fn discovery(provider_id: &str, base_url: &str) -> CoreResult<Discovery> {
    let inference_base_url = base_url.trim().trim_end_matches('/').to_string();
    if provider_id == LMSTUDIO_PROVIDER_ID {
        let server_base_url = lmstudio::server_base(&inference_base_url);
        return Ok(Discovery {
            inference_base_url: format!("{server_base_url}/v1"),
            server_base_url,
            health_path: None,
            server_first: false,
            router_model_props: false,
            runtime_context: false,
        });
    }
    if provider_id == OLLAMA_PROVIDER_ID {
        let server_base_url = ollama::api_base(&inference_base_url);
        return Ok(Discovery {
            inference_base_url: server_base_url.clone(),
            server_base_url,
            health_path: None,
            server_first: false,
            router_model_props: false,
            runtime_context: false,
        });
    }
    if provider_id == LLAMA_CPP_PROVIDER_ID {
        let candidate = if inference_base_url.contains("://") {
            inference_base_url
        } else {
            format!("http://{inference_base_url}")
        };
        let mut url =
            url::Url::parse(&candidate).map_err(|error| discovery_error("llama-server", error))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(discovery_error(
                "llama-server",
                "base URL must use HTTP(S) and contain no credentials",
            ));
        }
        let path = url.path().trim_end_matches('/');
        let path = path
            .strip_suffix("/v1")
            .or_else(|| path.strip_suffix("/V1"))
            .unwrap_or(path)
            .to_string();
        url.set_path(&path);
        url.set_query(None);
        url.set_fragment(None);
        let origin = url.as_str().trim_end_matches('/').to_string();
        return Ok(Discovery {
            inference_base_url: format!("{origin}/v1"),
            server_base_url: origin,
            health_path: Some("/health"),
            server_first: true,
            router_model_props: true,
            runtime_context: true,
        });
    }
    Ok(Discovery {
        server_base_url: inference_base_url
            .strip_suffix("/v1")
            .unwrap_or(&inference_base_url)
            .to_string(),
        inference_base_url,
        health_path: None,
        server_first: false,
        router_model_props: false,
        runtime_context: false,
    })
}

/// One listed model, with the server's runtime properties for it when read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub(crate) model: Map<String, Value>,
    pub(crate) props: Option<Map<String, Value>>,
}

/// A model as JT catalogs it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DiscoveredModel {
    pub(crate) id: String,
    /// The name a picker shows, when the server gives one.
    pub(crate) name: Option<String>,
    pub(crate) reasoning: bool,
    pub(crate) input: Vec<InputModality>,
    pub(crate) context_window: i64,
    /// The context the server serves, when less than the model's own.
    pub(crate) context_tokens: Option<i64>,
    pub(crate) max_tokens: i64,
    pub(crate) compat: Option<Map<String, Value>>,
}

enum Fetched {
    Json(Value),
    Status(u16),
    /// A body that is not JSON within the size limit.
    Invalid(String),
}

fn discovery_error(label: &str, detail: impl std::fmt::Display) -> CodexErr {
    CodexErr::InvalidRequest(format!("{label} model discovery failed: {detail}"))
}

/// One discovery request. An unreachable server is an error; an HTTP error is its status.
async fn fetch<T: HttpTransport>(
    transport: &T,
    url: &str,
    headers: &HeaderMap,
    accept_json: bool,
    read_body: bool,
    timeout: Duration,
) -> Result<Fetched, TransportError> {
    let mut request = Request::new(Method::GET, url.to_string());
    request.timeout = Some(timeout);
    request.headers = headers.clone();
    if accept_json {
        request
            .headers
            .entry("accept")
            .or_insert(HeaderValue::from_static("application/json"));
    }
    match transport.execute(request).await {
        Ok(response) if !read_body => Ok(Fetched::Status(response.status.as_u16())),
        Ok(response) => {
            if response.body.len() > DISCOVERY_JSON_MAX_BYTES {
                return Ok(Fetched::Invalid(
                    "response exceeds the discovery size limit".to_string(),
                ));
            }
            Ok(serde_json::from_slice(&response.body).map_or_else(
                |error| Fetched::Invalid(format!("malformed JSON: {error}")),
                Fetched::Json,
            ))
        }
        Err(TransportError::Http { status, .. }) => Ok(Fetched::Status(status.as_u16())),
        Err(error) => Err(error),
    }
}

fn read_rows(body: &Value) -> Option<Vec<Map<String, Value>>> {
    Some(
        body.get("data")?
            .as_array()?
            .iter()
            .filter_map(Value::as_object)
            .cloned()
            .collect(),
    )
}

/// Only loaded or sleeping models (or ones without a status) answer `/props` without loading.
fn should_probe_runtime_props(model: &Map<String, Value>) -> bool {
    match model.get("status").and_then(Value::as_object) {
        None => true,
        Some(status) => matches!(
            status.get("value").and_then(Value::as_str),
            None | Some("loaded" | "sleeping")
        ),
    }
}

/// The server's model rows, after its health check and with runtime properties when asked.
pub(crate) async fn discover_rows<T: HttpTransport>(
    transport: &T,
    discovery: &Discovery,
    headers: &HeaderMap,
    label: &str,
) -> CoreResult<Vec<Row>> {
    let error = |detail: String| discovery_error(label, detail);
    if let Some(path) = discovery.health_path {
        let url = format!("{}{path}", discovery.server_base_url);
        match fetch(transport, &url, headers, true, false, DISCOVERY_TIMEOUT).await {
            Ok(Fetched::Status(200 | 404 | 503)) | Ok(Fetched::Json(_)) => {}
            Ok(Fetched::Status(status)) => return Err(error(format!("{path} returned {status}"))),
            Ok(Fetched::Invalid(detail)) => return Err(error(format!("{path}: {detail}"))),
            Err(transport_error) => return Err(error(transport_error.to_string())),
        }
    }
    let mut candidates = Vec::new();
    if discovery.server_first {
        candidates.push(("/models", format!("{}/models", discovery.server_base_url)));
    }
    candidates.push((
        "/v1/models",
        format!("{}/models", discovery.inference_base_url),
    ));
    // A 404 or an unreadable list moves on to the next path; another status ends discovery.
    let mut outcome = Err(error("no model list".to_string()));
    for (path, url) in candidates {
        match fetch(
            transport,
            &url,
            headers,
            discovery.server_first,
            true,
            DISCOVERY_TIMEOUT,
        )
        .await
        {
            Err(transport_error) => return Err(error(transport_error.to_string())),
            Ok(Fetched::Json(body)) => match read_rows(&body) {
                Some(rows) => {
                    outcome = Ok(rows);
                    break;
                }
                None => outcome = Err(error(format!("{path} must contain data[]"))),
            },
            Ok(Fetched::Invalid(detail)) => outcome = Err(error(format!("{path}: {detail}"))),
            Ok(Fetched::Status(status)) => {
                outcome = Err(error(format!("{path} returned {status}")));
                if status != 404 {
                    break;
                }
            }
        }
    }
    let mut rows: Vec<Row> = outcome?
        .into_iter()
        .map(|model| Row { model, props: None })
        .collect();
    if discovery.runtime_context {
        let router_mode = discovery.router_model_props
            && rows
                .iter()
                .any(|row| row.model.get("status").is_some_and(Value::is_object));
        let query_by_model = router_mode || (!discovery.router_model_props && rows.len() > 1);
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        let probes = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| should_probe_runtime_props(&row.model))
            .take(RUNTIME_CONTEXT_MAX_MODELS)
            .filter_map(|(index, row)| {
                let id = row.model.get("id")?.as_str()?.trim();
                (!id.is_empty()).then(|| (index, id.to_string()))
            })
            .collect::<Vec<_>>();
        let props: Vec<(usize, Option<Map<String, Value>>)> = futures::stream::iter(probes)
            .map(|(index, id)| async move {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return (index, None);
                }
                let mut url = format!("{}/props", discovery.server_base_url);
                if query_by_model {
                    let mut parsed = match url::Url::parse(&url) {
                        Ok(parsed) => parsed,
                        Err(_) => return (index, None),
                    };
                    parsed
                        .query_pairs_mut()
                        .append_pair("model", &id)
                        .append_pair("autoload", "false");
                    url = parsed.to_string();
                }
                let fetched = fetch(
                    transport,
                    &url,
                    headers,
                    discovery.server_first,
                    true,
                    PROPS_TIMEOUT.min(remaining),
                )
                .await;
                match fetched {
                    Ok(Fetched::Json(Value::Object(props))) => (index, Some(props)),
                    _ => (index, None),
                }
            })
            .buffer_unordered(RUNTIME_CONTEXT_CONCURRENCY)
            .collect()
            .await;
        for (index, props) in props {
            rows[index].props = props;
        }
    }
    Ok(rows)
}

fn positive_integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    (number.is_finite() && number > 0.0).then_some(number.trunc() as i64)
}

fn context_window_field(model: &Map<String, Value>) -> Option<i64> {
    CONTEXT_WINDOW_FIELDS
        .iter()
        .find_map(|field| positive_integer(model.get(*field)))
}

/// Generic OpenAI-compatible rows: reasoning is guessed from the id; the context comes from
/// the row, its parent model or the default.
pub(crate) fn map_rows(rows: &[Row]) -> Vec<DiscoveredModel> {
    let reasoning_id = regex_lite::Regex::new(r"(?i)r1|reasoning|think|reason").ok();
    let context_by_id: std::collections::HashMap<&str, i64> = rows
        .iter()
        .filter_map(|row| {
            let id = row.model.get("id")?.as_str()?.trim();
            Some((id, context_window_field(&row.model)?))
        })
        .collect();
    rows.iter()
        .filter_map(|row| {
            let id = row.model.get("id")?.as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let parent_context = row
                .model
                .get("parent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|parent| !parent.is_empty() && *parent != id)
                .and_then(|parent| context_by_id.get(parent).copied());
            let context_window = row
                .model
                .get("meta")
                .and_then(|meta| positive_integer(meta.get("n_ctx_train")))
                .or_else(|| context_window_field(&row.model))
                .or(parent_context)
                .unwrap_or(DEFAULT_CONTEXT_WINDOW);
            Some(DiscoveredModel {
                id: id.to_string(),
                name: None,
                reasoning: reasoning_id
                    .as_ref()
                    .is_some_and(|pattern| pattern.is_match(id)),
                input: vec![InputModality::Text],
                context_window,
                context_tokens: None,
                max_tokens: DEFAULT_MAX_TOKENS,
                compat: None,
            })
        })
        .collect()
}

fn as_bool(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool) == Some(true)
}

/// llama.cpp's rows: context, output limit, image input and request flags come from the
/// server's runtime properties and chat-template capabilities.
pub(crate) fn map_llama_server_rows(rows: &[Row]) -> Vec<DiscoveredModel> {
    rows.iter()
        .filter_map(|row| {
            let id = row.model.get("id")?.as_str()?.trim();
            if id.is_empty()
                || row
                    .model
                    .get("object")
                    .is_some_and(|object| object != "model")
            {
                return None;
            }
            let props = row.props.as_ref();
            let generation = props
                .and_then(|props| props.get("default_generation_settings"))
                .and_then(Value::as_object);
            let context_window = generation
                .and_then(|settings| positive_integer(settings.get("n_ctx")))
                .or_else(|| props.and_then(|props| positive_integer(props.get("n_ctx"))))
                .unwrap_or(DEFAULT_CONTEXT_WINDOW);
            let params = generation.and_then(|settings| settings.get("params"));
            let advertised_max = params
                .and_then(|params| positive_integer(params.get("max_tokens")))
                .or_else(|| params.and_then(|params| positive_integer(params.get("n_predict"))));
            let advertised_inputs = row
                .model
                .get("architecture")
                .and_then(|architecture| architecture.get("input_modalities"))
                .and_then(Value::as_array);
            let supports_image = advertised_inputs
                .is_some_and(|inputs| inputs.iter().any(|input| input == "image"))
                || props
                    .and_then(|props| props.get("modalities"))
                    .is_some_and(|modalities| as_bool(modalities.get("vision")));
            let caps = props.and_then(|props| props.get("chat_template_caps"));
            let cap = |name: &str| as_bool(caps.and_then(|caps| caps.get(name)));
            let reasoning = cap("supports_reasoning_effort");
            let compat = serde_json::json!({
                "supportsStore": false,
                "supportsDeveloperRole": false,
                "supportsReasoningEffort": reasoning,
                "supportsTemperature": true,
                "supportsUsageInStreaming": true,
                "supportsTools": cap("supports_tool_calls"),
                "supportsStrictMode": false,
                "supportsJsonSchemaResponseFormat": true,
                "requiresStringContent": !cap("supports_typed_content"),
                "maxTokensField": "max_tokens",
            });
            Some(DiscoveredModel {
                id: id.to_string(),
                name: None,
                reasoning,
                input: if supports_image {
                    vec![InputModality::Text, InputModality::Image]
                } else {
                    vec![InputModality::Text]
                },
                context_window,
                context_tokens: None,
                max_tokens: advertised_max
                    .unwrap_or(DEFAULT_MAX_TOKENS)
                    .min(context_window),
                compat: compat.as_object().cloned(),
            })
        })
        .collect()
}

/// A self-hosted provider's models endpoint: its server's model list.
#[derive(Debug)]
pub(crate) struct SelfHostedModelsEndpoint {
    provider_id: String,
    info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
}

impl SelfHostedModelsEndpoint {
    pub(crate) fn new(info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        Self {
            provider_id: info.id.clone(),
            info,
            auth_manager,
        }
    }

    async fn list(&self, http_client_factory: HttpClientFactory) -> CoreResult<Vec<ModelInfo>> {
        let api_provider = self.info.to_api_provider()?;
        let discovery = discovery(&self.provider_id, &api_provider.base_url)?;
        let auth = match self.auth_manager.as_ref() {
            Some(auth_manager) => auth_manager.auth_for(self.info.credential_provider()).await,
            None => None,
        };
        let auth = if self.provider_id == OLLAMA_PROVIDER_ID {
            ollama::server_auth(auth, &discovery.server_base_url, &self.info)
        } else {
            auth
        };
        let mut headers = resolve_provider_auth(auth.as_ref(), &self.info)?.to_auth_headers();
        headers.extend(api_provider.headers);
        let client = create_client_for_route_async(
            http_client_factory,
            discovery.inference_base_url.clone(),
            ClientRouteClass::Api,
        )
        .await
        .map_err(|error| discovery_error(&self.info.name, error))?;
        let transport = ReqwestTransport::from_http_client(client);
        let models = if self.provider_id == LMSTUDIO_PROVIDER_ID {
            lmstudio::map_wire_models(
                &lmstudio::fetch_models(&transport, &discovery.server_base_url, &headers).await?,
            )
        } else if self.provider_id == OLLAMA_PROVIDER_ID {
            ollama::discover(&transport, &discovery.server_base_url, &headers).await?
        } else {
            let rows = discover_rows(&transport, &discovery, &headers, &self.info.name).await?;
            if self.provider_id == LLAMA_CPP_PROVIDER_ID {
                map_llama_server_rows(&rows)
            } else {
                map_rows(&rows)
            }
        };
        Ok(models
            .iter()
            .enumerate()
            .filter_map(|(priority, model)| {
                self_hosted_model_info(
                    &self.provider_id,
                    &discovery.inference_base_url,
                    model,
                    priority,
                )
            })
            .collect())
    }
}

impl ModelsEndpointClient for SelfHostedModelsEndpoint {
    /// A server the user runs can always be asked.
    fn has_command_auth(&self) -> bool {
        true
    }

    fn list_models<'a>(
        &'a self,
        _client_version: &'a str,
        http_client_factory: HttpClientFactory,
    ) -> ModelsEndpointFuture<'a, CoreResult<(Vec<ModelInfo>, Option<String>)>> {
        Box::pin(async move { Ok((self.list(http_client_factory).await?, None)) })
    }
}

#[cfg(test)]
#[path = "self_hosted_tests.rs"]
mod tests;
