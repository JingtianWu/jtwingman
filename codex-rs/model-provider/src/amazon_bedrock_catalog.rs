//! Amazon Bedrock Mantle's models at the credential's region: OpenAI's models on Responses at
//! `/openai/v1`, Claude on Messages at `/anthropic`, and the other models Mantle lists at
//! `/v1/models` on Chat Completions.

use std::sync::Arc;
use std::time::Duration;

use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::Request;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::default_client::create_client_for_route_async;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::WireApi;
use codex_model_provider_info::registry::RegistryModel;
use codex_model_provider_info::registry::RegistryProvider;
use codex_model_provider_info::registry::registry_provider;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::WebSearchToolType;
use http::Method;
use serde_json::Value;
use tracing::warn;

use crate::amazon_bedrock::authorize;
use crate::amazon_bedrock::is_supported_region;
use crate::amazon_bedrock::mantle_endpoint;
use crate::amazon_bedrock::region;
use crate::registry_catalog::registry_models_response;

const LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// A listed model's limits, which the list does not give (`DEFAULT_CONTEXT_WINDOW`,
/// `DEFAULT_MAX_TOKENS`).
const DISCOVERED_CONTEXT_WINDOW: i64 = 32_000;
const DISCOVERED_MAX_TOKENS: i64 = 4_096;
/// Model id parts that mark reasoning support (`REASONING_PATTERNS`).
const REASONING_PATTERNS: [&str; 6] = [
    "thinking",
    "reasoner",
    "reasoning",
    "deepseek.r",
    "gpt-oss-120b",
    "gpt-oss-safeguard-120b",
];
/// OpenAI's models on Mantle: the bundled model each is, its id there and its name, in
/// order.
const GPT_MODELS: [(&str, &str, &str); 8] = [
    ("gpt-6.1-sol", "openai.gpt-6.1-sol", "GPT-6.1 Sol"),
    ("gpt-6.1-terra", "openai.gpt-6.1-terra", "GPT-6.1 Terra"),
    ("gpt-6-astra", "openai.gpt-6-astra", "GPT-6-Astra"),
    ("gpt-6-sol", "openai.gpt-6-sol", "GPT-6 Sol"),
    ("gpt-6-luna", "openai.gpt-6-luna", "GPT-6 Luna"),
    ("gpt-5.6-sol", "openai.gpt-5.6-sol", "GPT-5.6 Sol"),
    ("gpt-5.6-terra", "openai.gpt-5.6-terra", "GPT-5.6 Terra"),
    ("gpt-5.6-luna", "openai.gpt-5.6-luna", "GPT-5.6 Luna"),
];

/// `url` on Mantle's endpoint in `region`.
pub fn with_region(url: &str, region: &str) -> String {
    let Some(rest) = url.split_once("://bedrock-mantle.").map(|(_, rest)| rest) else {
        return url.to_string();
    };
    let Some((_, path)) = rest.split_once(".api.aws") else {
        return url.to_string();
    };
    format!("{}{path}", mantle_endpoint(region))
}

/// Where a model's API is on Mantle's `base`: Chat Completions at `/v1`, Responses at
/// `/openai/v1`, Messages at `/anthropic`.
pub fn api_base(base: &str, wire_api: codex_model_provider_info::WireApi) -> String {
    use codex_model_provider_info::WireApi;
    let base = base.trim_end_matches('/');
    let origin = base
        .strip_suffix("/openai/v1")
        .or_else(|| base.strip_suffix("/anthropic"))
        .or_else(|| base.strip_suffix("/v1"))
        .unwrap_or(base);
    match wire_api {
        WireApi::AnthropicMessages => format!("{origin}/anthropic"),
        WireApi::Responses => format!("{origin}/openai/v1"),
        _ => format!("{origin}/v1"),
    }
}

/// OpenAI's models on Mantle, from the bundled catalog, adapted: Mantle's ids, the default tier
/// only, text-only web search, on Responses.
fn gpt_models(region: &str) -> Vec<ModelInfo> {
    let Ok(bundled) = codex_models_manager::bundled_models_response() else {
        return Vec::new();
    };
    GPT_MODELS
        .iter()
        .enumerate()
        .filter_map(|(priority, (openai, bedrock, name))| {
            let mut model = bundled
                .models
                .iter()
                .find(|model| model.slug == *openai)?
                .clone();
            model.slug = bedrock.to_string();
            model.display_name = name.to_string();
            model.priority = i32::try_from(priority).unwrap_or(i32::MAX);
            model.visibility = ModelVisibility::List;
            model.availability_nux = None;
            model.upgrade = None;
            model.use_responses_lite = false;
            model.tool_mode = None;
            model.additional_speed_tiers.clear();
            model.service_tiers.clear();
            model.default_service_tier = None;
            model.web_search_tool_type = WebSearchToolType::Text;
            model.wire_api = Some("openai-responses".to_string());
            model.base_url = Some(format!("{}/openai/v1", mantle_endpoint(region)));
            Some(model)
        })
        .collect()
}

/// A model Mantle lists, on Chat Completions.
fn discovered_model(id: &str) -> RegistryModel {
    let lower = id.to_ascii_lowercase();
    RegistryModel {
        canonical_model_id: None,
        id: id.to_string(),
        name: id.to_string(),
        api: None,
        base_url: None,
        reasoning: REASONING_PATTERNS
            .iter()
            .any(|pattern| lower.contains(pattern)),
        input: vec!["text".to_string()],
        context_window: Some(DISCOVERED_CONTEXT_WINDOW),
        max_tokens: Some(DISCOVERED_MAX_TOKENS),
        status: None,
        compat: Default::default(),
        thinking_level_map: Default::default(),
    }
}

/// The ids in Mantle's `/v1/models` answer.
pub(crate) fn listed_ids(body: &Value) -> Vec<String> {
    let mut ids: Vec<String> = body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["id"].as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The catalog at `region`: OpenAI's models first, then Claude, then the other listed models.
pub(crate) fn catalog(
    entry: &RegistryProvider,
    info: &ModelProviderInfo,
    region: &str,
    listed: &[String],
) -> Vec<ModelInfo> {
    let gpt = gpt_models(region);
    let known = |id: &str| {
        gpt.iter().any(|model| model.slug == id) || entry.models.iter().any(|model| model.id == id)
    };
    let provider = RegistryProvider {
        models: entry
            .models
            .iter()
            .cloned()
            .chain(
                listed
                    .iter()
                    .filter(|id| !known(id))
                    .map(|id| discovered_model(id)),
            )
            .collect(),
        ..entry.clone()
    };
    let offset = i32::try_from(gpt.len()).unwrap_or(i32::MAX);
    let chat_base = format!("{}/v1", mantle_endpoint(region));
    let others = registry_models_response(&provider, info.wire_api)
        .models
        .into_iter()
        .map(|mut model| {
            model.priority = model.priority.saturating_add(offset);
            model.base_url = Some(match &model.base_url {
                Some(base_url) => with_region(base_url, region),
                None => chat_base.clone(),
            });
            model
        });
    gpt.into_iter().chain(others).collect()
}

#[derive(Debug)]
pub(crate) struct BedrockModelsEndpoint {
    info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
}

impl BedrockModelsEndpoint {
    pub(crate) fn new(info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        Self { info, auth_manager }
    }

    async fn auth(&self) -> Option<CodexAuth> {
        match &self.auth_manager {
            Some(manager) => manager.auth_for(self.info.credential_provider()).await,
            None => None,
        }
    }

    /// The static catalog at the region the stored credential or the environment names.
    pub(crate) fn fallback(&self) -> Vec<ModelInfo> {
        let Some(entry) = registry_provider(&self.info.id) else {
            return Vec::new();
        };
        let auth = self
            .auth_manager
            .as_ref()
            .and_then(|manager| manager.stored_auth_for(self.info.credential_provider()));
        let region = crate::amazon_bedrock::configured_region(auth.as_ref())
            .unwrap_or_else(|| "us-east-1".to_string());
        catalog(entry, &self.info, &region, &[])
    }

    async fn fetch(
        &self,
        http_client_factory: HttpClientFactory,
        auth: Option<&CodexAuth>,
        region: &str,
    ) -> Result<Vec<String>, String> {
        // A base URL the user configured is kept.
        let configured = self
            .info
            .base_url
            .as_deref()
            .filter(|base| {
                registry_provider(&self.info.id)
                    .is_none_or(|entry| entry.base_url.as_deref() != Some(*base))
            })
            .map(|base| api_base(base, WireApi::ChatCompletions));
        let base = configured.unwrap_or_else(|| format!("{}/v1", mantle_endpoint(region)));
        let url = format!("{base}/models");
        let mut request = Request::new(Method::GET, url.clone());
        request.headers.insert(
            http::header::ACCEPT,
            http::HeaderValue::from_static("application/json"),
        );
        authorize(&mut request, auth)
            .await
            .map_err(|error| error.to_string())?;
        let client =
            create_client_for_route_async(http_client_factory, url.clone(), ClientRouteClass::Api)
                .await
                .map_err(|error| error.to_string())?;
        let response = client
            .get(&request.url)
            .timeout(LIST_TIMEOUT)
            .headers(request.headers)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the model list answered {}", response.status()));
        }
        let body: Value = response.json().await.map_err(|error| error.to_string())?;
        if !body["data"].is_array() {
            return Err("Mantle model discovery response must contain a data array".to_string());
        }
        Ok(listed_ids(&body))
    }

    pub(crate) async fn list(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> CoreResult<Vec<ModelInfo>> {
        let Some(entry) = registry_provider(&self.info.id) else {
            return Ok(Vec::new());
        };
        let auth = self.auth().await;
        let region = region(auth.as_ref()).await;
        if !is_supported_region(&region) {
            warn!("Amazon Bedrock Mantle is not available in region {region}");
            return Ok(Vec::new());
        }
        // Let the manager retain its last successful list (or its initial static catalog)
        // when discovery fails, without overwriting the cache with a partial catalog.
        let listed = self
            .fetch(http_client_factory, auth.as_ref(), &region)
            .await
            .map_err(|error| {
                CodexErr::InvalidRequest(format!(
                    "Amazon Bedrock Mantle model list unavailable: {error}"
                ))
            })?;
        Ok(catalog(entry, &self.info, &region, &listed))
    }
}

impl ModelsEndpointClient for BedrockModelsEndpoint {
    /// The list is asked with whatever AWS credentials this machine has.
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
#[path = "amazon_bedrock_catalog_tests.rs"]
mod tests;
