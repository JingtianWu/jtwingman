//! The model list a service publishes, each provider's rows read in its own shape. The list is
//! advisory: when it fails or names nothing, the provider's static models stay.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::default_client::create_client_for_route_async;
use codex_login::profiles::CredentialKind;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::LiveCatalog;
use codex_model_provider_info::registry::RegistryModel;
use codex_model_provider_info::registry::RegistryProvider;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use serde_json::Map;
use serde_json::Value;
use tracing::warn;

use crate::auth::resolve_provider_auth;
use crate::registry_catalog::registry_models_response;

const LIST_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CONTEXT_WINDOW: i64 = 200_000;
const OPENROUTER_DEFAULT_MAX_TOKENS: i64 = 8192;
const VERCEL_DEFAULT_MAX_TOKENS: i64 = 128_000;
const SYNTHETIC_DEFAULT_MAX_TOKENS: i64 = 8192;

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn positive(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|value| *value > 0)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn input(image: bool) -> Vec<String> {
    if image {
        vec!["text".to_string(), "image".to_string()]
    } else {
        vec!["text".to_string()]
    }
}

pub(super) fn model(id: String, name: String, seed: Option<&RegistryModel>) -> RegistryModel {
    RegistryModel {
        canonical_model_id: None,
        id,
        name,
        api: seed.and_then(|seed| seed.api.clone()),
        base_url: seed.and_then(|seed| seed.base_url.clone()),
        reasoning: seed.is_some_and(|seed| seed.reasoning),
        input: seed.map_or_else(|| input(false), |seed| seed.input.clone()),
        context_window: seed.and_then(|seed| seed.context_window),
        max_tokens: seed.and_then(|seed| seed.max_tokens),
        status: None,
        compat: seed.map(|seed| seed.compat.clone()).unwrap_or_default(),
        thinking_level_map: seed
            .map(|seed| seed.thinking_level_map.clone())
            .unwrap_or_default(),
    }
}

/// The modalities a row lists in one direction.
fn modalities(architecture: Option<&Map<String, Value>>, direction: &str) -> Vec<String> {
    let explicit = strings(architecture.and_then(|a| a.get(&format!("{direction}_modalities"))));
    if !explicit.is_empty() {
        return explicit;
    }
    let Some(modality) = architecture.and_then(|a| text(a, "modality")) else {
        return Vec::new();
    };
    let mut sides = modality.splitn(2, "->");
    let (input, output) = (sides.next().unwrap_or(""), sides.next().unwrap_or(""));
    (if direction == "input" { input } else { output })
        .split('+')
        .filter(|kind| !kind.is_empty())
        .map(str::to_string)
        .collect()
}

/// An OpenRouter row: text-output models only.
fn openrouter_model(row: &Map<String, Value>) -> Option<RegistryModel> {
    let id = text(row, "id")?;
    let architecture = row.get("architecture").and_then(Value::as_object);
    let output = modalities(architecture, "output");
    if !output.is_empty() && !output.iter().any(|kind| kind == "text") {
        return None;
    }
    let parameters = strings(row.get("supported_parameters"));
    let top = row.get("top_provider").and_then(Value::as_object);
    let mut entry = model(id.clone(), text(row, "name").unwrap_or(id), None);
    entry.reasoning = parameters
        .iter()
        .any(|parameter| parameter == "reasoning" || parameter == "include_reasoning");
    if let Some(reasoning) = row.get("reasoning").and_then(Value::as_object)
        && let Some(mandatory) = reasoning.get("mandatory").and_then(Value::as_bool)
        && reasoning
            .get("supported_efforts")
            .is_none_or(|efforts| efforts.is_null() || efforts.is_array())
    {
        let efforts = reasoning.get("supported_efforts").map(|efforts| {
            let raw = if efforts.is_null() {
                ["minimal", "low", "medium", "high", "xhigh", "max"]
                    .map(str::to_string)
                    .to_vec()
            } else {
                strings(Some(efforts))
                    .into_iter()
                    .map(|effort| effort.trim().to_string())
                    .filter(|effort| !effort.is_empty())
                    .collect()
            };
            let mut normalized = Vec::new();
            if !mandatory && !raw.is_empty() {
                normalized.push("none".to_string());
            }
            for effort in raw {
                if !(normalized.contains(&effort) || mandatory && effort == "none") {
                    normalized.push(effort);
                }
            }
            normalized
        });
        entry.reasoning = true;
        entry.compat.insert(
            "supportsReasoningEffort".to_string(),
            Value::Bool(efforts.as_ref().is_some_and(|efforts| !efforts.is_empty())),
        );
        if let Some(efforts) = efforts {
            entry.compat.insert(
                "supportedReasoningEfforts".to_string(),
                serde_json::json!(efforts),
            );
        }
        if mandatory {
            entry.thinking_level_map.insert("off".to_string(), None);
        }
    }
    entry.input = input(
        modalities(architecture, "input")
            .iter()
            .any(|kind| kind == "image"),
    );
    if matches!(row.get("supported_parameters"), Some(Value::Array(_))) {
        entry.compat.insert(
            "supportsTools".to_string(),
            Value::Bool(parameters.iter().any(|parameter| parameter == "tools")),
        );
    }
    entry.context_window = Some(
        positive(top.and_then(|top| top.get("context_length")))
            .or_else(|| positive(row.get("context_length")))
            .unwrap_or(DEFAULT_CONTEXT_WINDOW),
    );
    entry.max_tokens = Some(
        positive(top.and_then(|top| top.get("max_completion_tokens")))
            .or_else(|| positive(row.get("max_completion_tokens")))
            .or_else(|| positive(row.get("max_output_tokens")))
            .unwrap_or(OPENROUTER_DEFAULT_MAX_TOKENS),
    );
    Some(entry)
}

/// A Vercel AI Gateway row: language models only.
fn vercel_model(
    row: &Map<String, Value>,
    seeds: &BTreeMap<&str, &RegistryModel>,
) -> Option<RegistryModel> {
    let id = text(row, "id")?;
    if row
        .get("type")
        .is_some_and(|kind| kind.as_str() != Some("language"))
    {
        return None;
    }
    let seed = seeds.get(id.as_str()).copied();
    let name = text(row, "name")
        .or_else(|| seed.map(|seed| seed.name.clone()))
        .unwrap_or_else(|| id.clone());
    let mut entry = model(id, name, seed);
    if let Some(Value::Array(_)) = row.get("tags") {
        let tags = strings(row.get("tags"));
        if tags.iter().any(|tag| tag == "reasoning") {
            entry.reasoning = true;
        }
        entry.input = input(tags.iter().any(|tag| tag == "vision"));
    }
    entry.context_window = Some(
        positive(row.get("context_window"))
            .or(entry.context_window)
            .unwrap_or(DEFAULT_CONTEXT_WINDOW),
    );
    entry.max_tokens = Some(
        positive(row.get("max_tokens"))
            .or(entry.max_tokens)
            .unwrap_or(VERCEL_DEFAULT_MAX_TOKENS),
    );
    Some(entry)
}

/// A Synthetic row: active text models with a known context.
fn synthetic_model(
    row: &Map<String, Value>,
    seeds: &BTreeMap<&str, &RegistryModel>,
) -> Option<RegistryModel> {
    let id = text(row, "id")?;
    let context_window = positive(row.get("context_length"))?;
    let input_kinds = strings(row.get("input_modalities"));
    if id.len() > 512
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
        || !input_kinds.iter().any(|kind| kind == "text")
        || !strings(row.get("output_modalities"))
            .iter()
            .any(|kind| kind == "text")
        || row.get("deprecated") == Some(&Value::Bool(true))
        || row.get("active") == Some(&Value::Bool(false))
    {
        return None;
    }
    let seed = seeds.get(id.as_str()).copied();
    let features = strings(row.get("supported_features"));
    let efforts = strings(
        row.get("reasoning_parameters")
            .and_then(|parameters| parameters.get("efforts")),
    );
    let mut entry = model(id.clone(), text(row, "name").unwrap_or(id), seed);
    // The live list owns current limits and capabilities even for seeded models.
    entry.reasoning = features.iter().any(|feature| feature == "reasoning")
        || efforts.iter().any(|effort| effort != "none");
    entry.input = input(input_kinds.iter().any(|kind| kind == "image"));
    entry.context_window = Some(context_window);
    entry.max_tokens = Some(
        positive(row.get("max_output_length"))
            .or(seed.and_then(|seed| seed.max_tokens))
            .unwrap_or(SYNTHETIC_DEFAULT_MAX_TOKENS)
            .min(context_window),
    );
    if matches!(row.get("supported_features"), Some(Value::Array(_))) {
        entry.compat.insert(
            "supportsTools".to_string(),
            Value::Bool(features.iter().any(|feature| feature == "tools")),
        );
    }
    Some(entry)
}

/// The provider's models given its list's rows; `None` keeps the static models.
pub(crate) fn project(
    kind: &str,
    rows: &[Map<String, Value>],
    fallback: &[RegistryModel],
) -> Option<Vec<RegistryModel>> {
    let seeds: BTreeMap<&str, &RegistryModel> = fallback
        .iter()
        .map(|model| (model.id.as_str(), model))
        .collect();
    let models: Vec<RegistryModel> = match kind {
        "openrouter" => {
            let live: Vec<RegistryModel> = rows.iter().filter_map(openrouter_model).collect();
            if live.is_empty() {
                return None;
            }
            // The fallback models with the list's over them.
            let mut merged: BTreeMap<String, RegistryModel> = fallback
                .iter()
                .map(|model| (model.id.clone(), model.clone()))
                .collect();
            for model in live {
                merged.insert(model.id.clone(), model);
            }
            return Some(merged.into_values().collect());
        }
        "vercel-ai-gateway" => rows
            .iter()
            .filter_map(|row| vercel_model(row, &seeds))
            .collect(),
        "synthetic" => {
            let mut by_id: BTreeMap<String, RegistryModel> = BTreeMap::new();
            for model in rows.iter().filter_map(|row| synthetic_model(row, &seeds)) {
                by_id.insert(model.id.clone(), model);
            }
            by_id.into_values().collect()
        }
        "openai-compatible" => crate::live_catalog_compatible::project(rows, fallback),
        "radius" => crate::live_catalog_radius::project(rows.first()?)?,
        "google" => crate::live_catalog_google::project(rows, fallback),
        _ => return None,
    };
    (!models.is_empty()).then_some(models)
}

/// The rows of a model list: `{ "data": [...] }`, or a bare array; for Radius, its one
/// configuration document.
fn rows(kind: &str, body: &Value) -> Vec<Map<String, Value>> {
    if kind == "radius" {
        return body.as_object().cloned().into_iter().collect();
    }
    if kind == "google" {
        return body
            .get("models")
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default();
    }
    let list = body.get("data").unwrap_or(body);
    match list {
        Value::Array(rows) => rows.iter().filter_map(Value::as_object).cloned().collect(),
        _ => Vec::new(),
    }
}

/// A provider whose service lists its models: the list fetched with the provider's
/// credential, the static models when it fails.
#[derive(Debug)]
pub(crate) struct LiveCatalogEndpoint {
    info: ModelProviderInfo,
    provider: RegistryProvider,
    catalog: LiveCatalog,
    auth_manager: Option<Arc<AuthManager>>,
}

impl LiveCatalogEndpoint {
    pub(crate) fn new(
        info: ModelProviderInfo,
        provider: RegistryProvider,
        catalog: LiveCatalog,
        auth_manager: Option<Arc<AuthManager>>,
    ) -> Self {
        Self {
            info,
            provider,
            catalog,
            auth_manager,
        }
    }

    /// The static catalog.
    pub(crate) fn fallback(&self) -> Vec<ModelInfo> {
        let auth = self
            .auth_manager
            .as_ref()
            .and_then(|manager| manager.stored_auth_for(self.info.credential_provider()));
        self.models_for_auth(&self.provider, auth.as_ref())
    }

    /// Qwen's Coding Plan excludes Standard-only models, on both its seed and live list.
    fn models_for_auth(
        &self,
        provider: &RegistryProvider,
        auth: Option<&CodexAuth>,
    ) -> Vec<ModelInfo> {
        let mut models = registry_models_response(provider, self.info.wire_api).models;
        if self.info.id == "qwen"
            && self
                .url(auth)
                .and_then(|url| url::Url::parse(url.trim()).ok())
                .and_then(|url| url.host_str().map(str::to_string))
                .is_some_and(|host| {
                    matches!(
                        host.trim_end_matches('.'),
                        "coding.dashscope.aliyuncs.com" | "coding-intl.dashscope.aliyuncs.com"
                    )
                })
        {
            models.retain(|model| {
                !matches!(
                    model.slug.as_str(),
                    "qwen3.6-flash" | "qwen3.7-max" | "qwen3.8-max" | "qwen3.8-flash" | "qwen4-max"
                )
            });
        }
        models
    }

    /// The list's URL; under the provider's API, the one the credential is for (a regional
    /// key's endpoint) unless the user configured one.
    fn url(&self, auth: Option<&CodexAuth>) -> Option<String> {
        if let Some(url) = &self.catalog.url {
            if self.catalog.kind == "synthetic" && !self.sends_credential() {
                return None;
            }
            return Some(url.clone());
        }
        let credential_base = auth
            .and_then(CodexAuth::base_url)
            .filter(|_| self.info.base_url == self.provider.base_url);
        let base = credential_base
            .or(self.info.base_url.as_deref())?
            .trim_end_matches('/');
        let path = self
            .catalog
            .versioned_path
            .as_deref()
            .filter(|_| base.ends_with("/v1"))
            .or(self.catalog.path.as_deref())
            .unwrap_or("/models");
        Some(format!("{base}{path}"))
    }

    /// A list at its own URL takes the credential only when requests go to the provider's own API:
    /// a proxy's key never reaches the vendor.
    fn sends_credential(&self) -> bool {
        let normalize = |url: &str| url.trim().trim_end_matches('/').to_string();
        self.catalog.url.is_none()
            || self.info.base_url.as_deref().map(normalize)
                == self.provider.base_url.as_deref().map(normalize)
    }

    async fn fetch(
        &self,
        http_client_factory: HttpClientFactory,
        auth: Option<&CodexAuth>,
    ) -> Result<Vec<Map<String, Value>>, String> {
        let url = self
            .url(auth)
            .ok_or_else(|| "no model list URL".to_string())?;
        let client =
            create_client_for_route_async(http_client_factory, url.clone(), ClientRouteClass::Api)
                .await
                .map_err(|error| error.to_string())?;
        let mut request = client
            .get(&url)
            .timeout(LIST_TIMEOUT)
            .header("Accept", "application/json");
        if self.sends_credential() {
            // An API key goes in the provider's own header when it names one; a sign-in is a
            // bearer.
            let key_header = self.catalog.api_key_header.as_deref().filter(|_| {
                auth.is_none_or(|auth| auth.credential_kind() == CredentialKind::ApiKey)
            });
            let key = if key_header.is_some() {
                match auth {
                    Some(auth) => auth.api_key().map(str::to_string),
                    None => self.info.api_key().map_err(|error| error.to_string())?,
                }
            } else {
                None
            };
            match (key_header, key) {
                (Some(name), Some(key)) => {
                    request = request.header(name, key);
                }
                _ => {
                    let headers = resolve_provider_auth(auth, &self.info)
                        .map_err(|error| error.to_string())?
                        .to_auth_headers();
                    request = request.headers(headers);
                }
            }
            request = request.headers(
                self.info
                    .to_api_provider()
                    .map_err(|error| error.to_string())?
                    .headers,
            );
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the model list answered {}", response.status()));
        }
        let body: Value = response.json().await.map_err(|error| error.to_string())?;
        Ok(rows(&self.catalog.kind, &body))
    }

    async fn list(&self, http_client_factory: HttpClientFactory) -> Vec<ModelInfo> {
        let auth = match self.auth_manager.as_ref() {
            Some(auth_manager) => auth_manager.auth_for(self.info.credential_provider()).await,
            None => None,
        };
        let rows = match self.fetch(http_client_factory, auth.as_ref()).await {
            Ok(rows) => rows,
            Err(error) => {
                warn!("{} model list unavailable: {error}", self.info.name);
                return self.models_for_auth(&self.provider, auth.as_ref());
            }
        };
        match project(&self.catalog.kind, &rows, &self.provider.models) {
            Some(models) => {
                let provider = RegistryProvider {
                    models,
                    ..self.provider.clone()
                };
                self.models_for_auth(&provider, auth.as_ref())
            }
            None => self.models_for_auth(&self.provider, auth.as_ref()),
        }
    }
}

impl ModelsEndpointClient for LiveCatalogEndpoint {
    /// The list is asked for whatever credential the user has; it may be public.
    fn has_command_auth(&self) -> bool {
        true
    }

    fn list_models<'a>(
        &'a self,
        _client_version: &'a str,
        http_client_factory: HttpClientFactory,
    ) -> ModelsEndpointFuture<'a, CoreResult<(Vec<ModelInfo>, Option<String>)>> {
        Box::pin(async move { Ok((self.list(http_client_factory).await, None)) })
    }
}

#[cfg(test)]
#[path = "live_catalog_tests.rs"]
mod tests;
