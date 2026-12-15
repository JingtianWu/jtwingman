//! Amazon Bedrock's Converse models: the region's active streaming text foundation models and its
//! active inference profiles, which take their base model's capabilities; global profiles first,
//! then by name.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::resolve_claude_fable5_model_identity;
use codex_anthropic::model_contract::resolve_claude_model_identity;
use codex_anthropic::model_contract::resolve_claude_mythos5_model_identity;
use codex_anthropic::model_contract::resolve_claude_opus5_model_identity;
use codex_anthropic::model_contract::resolve_claude_sonnet5_model_identity;
use codex_anthropic::model_contract::supports_claude_adaptive_thinking;
use codex_bedrock::thinking::native_thinking_level_map;
use codex_bedrock::transport::runtime_endpoint;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::Request;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::default_client::create_client_for_route_async;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::RegistryModel;
use codex_model_provider_info::registry::RegistryProvider;
use codex_model_provider_info::registry::registry_provider;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use http::Method;
use serde_json::Value;

use crate::amazon_bedrock::BEDROCK_SERVICE_NAME;
use crate::amazon_bedrock::authorize_for;
use crate::amazon_bedrock::region;
use crate::registry_catalog::registry_models_response;

pub const AMAZON_BEDROCK_PROVIDER_ID: &str = "amazon-bedrock";
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_CONTEXT_WINDOW: i64 = 32_000;
const DEFAULT_MAX_TOKENS: i64 = 4096;
const GEOGRAPHIES: [&str; 7] = ["us.", "eu.", "ap.", "apac.", "au.", "jp.", "global."];
/// Context windows the list does not give (`KNOWN_CONTEXT_WINDOWS`).
const KNOWN_CONTEXT_WINDOWS: [(&str, i64); 63] = [
    ("anthropic.claude-fable-5-2", 1_000_000),
    ("anthropic.claude-mythos-5-2", 1_000_000),
    ("anthropic.claude-fable-5-1", 1_000_000),
    ("anthropic.claude-opus-5-5", 1_000_000),
    ("anthropic.claude-sonnet-5-5", 1_000_000),
    ("anthropic.claude-haiku-5-5", 1_000_000),
    ("anthropic.claude-fable-5", 1_000_000),
    ("anthropic.claude-mythos-5", 1_000_000),
    ("anthropic.claude-sonnet-5", 1_000_000),
    ("anthropic.claude-opus-5", 1_000_000),
    ("anthropic.claude-3-7-sonnet-20250219-v1:0", 200_000),
    ("anthropic.claude-opus-4-8", 1_000_000),
    ("anthropic.claude-opus-4-7", 1_000_000),
    ("anthropic.claude-opus-4-6-v1", 1_000_000),
    ("anthropic.claude-sonnet-4-6", 1_000_000),
    ("anthropic.claude-sonnet-4-5-20250929-v1:0", 200_000),
    ("anthropic.claude-sonnet-4-20250514-v1:0", 200_000),
    ("anthropic.claude-opus-4-5-20251101-v1:0", 200_000),
    ("anthropic.claude-opus-4-1-20250805-v1:0", 200_000),
    ("anthropic.claude-haiku-4-5-20251001-v1:0", 200_000),
    ("anthropic.claude-3-5-haiku-20241022-v1:0", 200_000),
    ("anthropic.claude-3-haiku-20240307-v1:0", 200_000),
    ("amazon.nova-premier-v1:0", 1_000_000),
    ("amazon.nova-pro-v1:0", 300_000),
    ("amazon.nova-lite-v1:0", 300_000),
    ("amazon.nova-micro-v1:0", 128_000),
    ("amazon.nova-2-lite-v1:0", 300_000),
    ("minimax.minimax-m2.5", 1_000_000),
    ("minimax.minimax-m2.1", 1_000_000),
    ("minimax.minimax-m2", 1_000_000),
    ("meta.llama4-maverick-17b-instruct-v1:0", 1_000_000),
    ("meta.llama4-scout-17b-instruct-v1:0", 512_000),
    ("meta.llama3-3-70b-instruct-v1:0", 128_000),
    ("meta.llama3-2-90b-instruct-v1:0", 128_000),
    ("meta.llama3-2-11b-instruct-v1:0", 128_000),
    ("meta.llama3-2-3b-instruct-v1:0", 128_000),
    ("meta.llama3-2-1b-instruct-v1:0", 128_000),
    ("meta.llama3-1-405b-instruct-v1:0", 128_000),
    ("meta.llama3-1-70b-instruct-v1:0", 128_000),
    ("meta.llama3-1-8b-instruct-v1:0", 128_000),
    ("nvidia.nemotron-super-3-120b", 256_000),
    ("nvidia.nemotron-nano-3-30b", 128_000),
    ("nvidia.nemotron-nano-12b-v2", 128_000),
    ("nvidia.nemotron-nano-9b-v2", 128_000),
    ("mistral.mistral-large-3-675b-instruct", 128_000),
    ("mistral.mistral-large-2407-v1:0", 128_000),
    ("mistral.mistral-small-2402-v1:0", 32_000),
    ("deepseek.r1-v1:0", 128_000),
    ("deepseek.v3.2", 128_000),
    ("cohere.command-r-plus-v1:0", 128_000),
    ("cohere.command-r-v1:0", 128_000),
    ("ai21.jamba-1-5-large-v1:0", 256_000),
    ("ai21.jamba-1-5-mini-v1:0", 256_000),
    ("google.gemma-3-27b-it", 128_000),
    ("google.gemma-3-12b-it", 128_000),
    ("google.gemma-3-4b-it", 128_000),
    ("zai.glm-5", 128_000),
    ("zai.glm-4.7", 128_000),
    ("zai.glm-4.7-flash", 128_000),
    ("qwen.qwen3-coder-next", 256_000),
    ("qwen.qwen3-coder-30b-a3b-v1:0", 256_000),
    ("qwen.qwen3-32b-v1:0", 128_000),
    ("qwen.qwen3-vl-235b-a22b", 128_000),
];

fn strip_geography(id: &str) -> &str {
    GEOGRAPHIES
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix))
        .unwrap_or(id)
}

fn is_claude_5(id: &str) -> bool {
    let model = ClaudeModelRef::new(id);
    resolve_claude_fable5_model_identity(model).is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
        || resolve_claude_opus5_model_identity(model).is_some()
}

fn is_opus_48(id: &str) -> bool {
    let lower = id.to_lowercase();
    ["anthropic.claude-opus-4-8", "anthropic.claude-opus-4.8"]
        .iter()
        .any(|family| {
            lower.match_indices(family).any(|(index, _)| {
                (index == 0 || matches!(lower.as_bytes()[index - 1], b'/' | b'.' | b':'))
                    && lower[index + family.len()..]
                        .chars()
                        .next()
                        .is_none_or(|ch| matches!(ch, '-' | '.' | ':' | '/'))
            })
        })
}

/// A model's context window when the list leaves it out.
fn known_context_window(model_id: &str) -> Option<i64> {
    for candidate in [model_id, strip_geography(model_id)] {
        if is_claude_5(candidate) || is_opus_48(candidate) {
            return Some(1_000_000);
        }
        let known = |id: &str| {
            KNOWN_CONTEXT_WINDOWS
                .iter()
                .find(|(known, _)| *known == id)
                .map(|(_, window)| *window)
        };
        if let Some(window) = known(candidate) {
            return Some(window);
        }
        if let Some(window) = candidate.strip_suffix(":0").and_then(known) {
            return Some(window);
        }
    }
    None
}

fn known_max_tokens(model_id: &str) -> Option<i64> {
    is_claude_5(model_id).then_some(128_000)
}

fn known_input(model_id: &str) -> Option<Vec<String>> {
    is_claude_5(model_id).then(|| vec!["text".to_string(), "image".to_string()])
}

fn lower_strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_lowercase)
        .collect()
}

fn is_mythos_preview(model_id: &str) -> bool {
    [model_id, strip_geography(model_id)]
        .iter()
        .any(|candidate| {
            let lower = candidate.to_lowercase();
            lower
                .match_indices("anthropic.claude-mythos-preview")
                .any(|(index, _)| {
                    (index == 0 || matches!(lower.as_bytes()[index - 1], b'/' | b'.' | b':'))
                        && lower[index + "anthropic.claude-mythos-preview".len()..]
                            .chars()
                            .next()
                            .is_none_or(|ch| matches!(ch, '-' | '.' | ':' | '/'))
                })
        })
}

/// An active streaming text model; Mythos Preview is served through Mantle.
fn include_summary(summary: &Value) -> bool {
    let Some(id) = summary["modelId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
    else {
        return false;
    };
    summary["responseStreamingSupported"] == true
        && !is_mythos_preview(id)
        && lower_strings(&summary["outputModalities"])
            .iter()
            .any(|kind| kind == "text")
        && summary["modelLifecycle"]["status"]
            .as_str()
            .is_some_and(|status| status.eq_ignore_ascii_case("ACTIVE"))
}

/// A foundation model.
fn foundation_model(summary: &Value) -> RegistryModel {
    let id = summary["modelId"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    let name = summary["modelName"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&id)
        .to_string();
    let haystack = format!("{id} {name}").to_lowercase();
    let mut input: Vec<String> = Vec::new();
    for kind in lower_strings(&summary["inputModalities"]) {
        if (kind == "text" || kind == "image") && !input.contains(&kind) {
            input.push(kind);
        }
    }
    if input.is_empty() {
        input.push("text".to_string());
    }
    RegistryModel {
        canonical_model_id: None,
        reasoning: supports_claude_adaptive_thinking(ClaudeModelRef::new(&id))
            || haystack.contains("reasoning")
            || haystack.contains("thinking"),
        input,
        context_window: Some(known_context_window(&id).unwrap_or(DEFAULT_CONTEXT_WINDOW)),
        max_tokens: Some(known_max_tokens(&id).unwrap_or(DEFAULT_MAX_TOKENS)),
        thinking_level_map: native_thinking_level_map(&id, None).unwrap_or_default(),
        api: None,
        base_url: None,
        status: None,
        compat: Default::default(),
        name,
        id,
    }
}

/// The foundation model a profile routes to.
fn base_model_id(profile: &Value) -> Option<String> {
    if let Some(arn) = profile["models"][0]["modelArn"].as_str()
        && let Some((_, model)) = arn.split_once("foundation-model/")
    {
        return Some(model.to_string());
    }
    if profile["type"] == "SYSTEM_DEFINED" {
        let id = profile["inferenceProfileId"].as_str().unwrap_or_default();
        let lower = id.to_lowercase();
        return GEOGRAPHIES
            .iter()
            .find(|prefix| lower.starts_with(**prefix) && lower.len() > prefix.len())
            .map(|prefix| id[prefix.len()..].to_string());
    }
    None
}

/// The active profiles, with their base models' capabilities.
fn profile_models(
    profiles: &[Value],
    foundation: &HashMap<String, RegistryModel>,
) -> Vec<RegistryModel> {
    profiles
        .iter()
        .filter_map(|profile| {
            let id = profile["inferenceProfileId"].as_str()?.trim();
            if id.is_empty() || profile["status"] != "ACTIVE" {
                return None;
            }
            let base_id = base_model_id(profile);
            if is_mythos_preview(base_id.as_deref().unwrap_or(id)) {
                return None;
            }
            let base = base_id
                .as_ref()
                .and_then(|base| foundation.get(&base.to_lowercase()));
            let contract_id = base_id.as_deref().unwrap_or(id);
            let name = profile["inferenceProfileName"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_string();
            let canonical = resolve_claude_model_identity(ClaudeModelRef::new(contract_id));
            Some(RegistryModel {
                canonical_model_id: canonical.starts_with("claude-").then_some(canonical),
                id: id.to_string(),
                name,
                reasoning: base.map_or_else(
                    || supports_claude_adaptive_thinking(ClaudeModelRef::new(contract_id)),
                    |base| base.reasoning,
                ),
                input: base
                    .map(|base| base.input.clone())
                    .or_else(|| known_input(contract_id))
                    .unwrap_or_else(|| vec!["text".to_string()]),
                context_window: base
                    .and_then(|base| base.context_window)
                    .or_else(|| known_context_window(contract_id))
                    .or(Some(DEFAULT_CONTEXT_WINDOW)),
                max_tokens: base
                    .and_then(|base| base.max_tokens)
                    .or_else(|| known_max_tokens(contract_id))
                    .or(Some(DEFAULT_MAX_TOKENS)),
                thinking_level_map: base
                    .map(|base| base.thinking_level_map.clone())
                    .filter(|map| !map.is_empty())
                    .or_else(|| native_thinking_level_map(contract_id, None))
                    .unwrap_or_default(),
                api: None,
                base_url: None,
                status: None,
                compat: Default::default(),
            })
        })
        .collect()
}

/// The models of a foundation-model list and profile list.
pub(crate) fn discovered_models(foundation: &Value, profiles: &[Value]) -> Vec<RegistryModel> {
    let mut models: Vec<RegistryModel> = Vec::new();
    let mut by_id: HashMap<String, RegistryModel> = HashMap::new();
    for summary in foundation["modelSummaries"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if !include_summary(summary) {
            continue;
        }
        let model = foundation_model(summary);
        by_id.insert(model.id.to_lowercase(), model.clone());
        models.push(model);
    }
    for profile in profile_models(profiles, &by_id) {
        if !models
            .iter()
            .any(|model| model.id.eq_ignore_ascii_case(&profile.id))
        {
            models.push(profile);
        }
    }
    // Global cross-region profiles first, then by name.
    models.sort_by(|left, right| {
        (!left.id.starts_with("global."), &left.name)
            .cmp(&(!right.id.starts_with("global."), &right.name))
    });
    models
}

/// Lists Converse's models with the credential.
#[derive(Debug)]
pub(crate) struct BedrockConverseModelsEndpoint {
    info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
    /// The control plane, for stand-ins; else `bedrock.<region>.amazonaws.com`.
    control_plane: Option<String>,
}

impl BedrockConverseModelsEndpoint {
    pub(crate) fn new(info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        Self {
            info,
            auth_manager,
            control_plane: std::env::var("CODEX_BEDROCK_CONTROL_PLANE_URL")
                .ok()
                .filter(|url| !url.trim().is_empty()),
        }
    }

    #[cfg(test)]
    fn with_control_plane(mut self, url: String) -> Self {
        self.control_plane = Some(url);
        self
    }

    async fn get(
        &self,
        http_client_factory: &HttpClientFactory,
        auth: Option<&CodexAuth>,
        url: String,
    ) -> Result<Value, String> {
        let mut request = Request::new(Method::GET, url.clone());
        request.headers.insert(
            http::header::ACCEPT,
            http::HeaderValue::from_static("application/json"),
        );
        authorize_for(
            &mut request,
            auth,
            BEDROCK_SERVICE_NAME,
            /*request_region*/ None,
        )
        .await
        .map_err(|error| error.to_string())?;
        let client =
            create_client_for_route_async(http_client_factory.clone(), url, ClientRouteClass::Api)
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
            return Err(format!("Bedrock answered {}", response.status()));
        }
        response.json().await.map_err(|error| error.to_string())
    }

    /// The region's profiles, every page.
    async fn profiles(
        &self,
        http_client_factory: &HttpClientFactory,
        auth: Option<&CodexAuth>,
        base: &str,
    ) -> Result<Vec<Value>, String> {
        let mut profiles = Vec::new();
        let mut next: Option<String> = None;
        loop {
            let url = match &next {
                Some(token) => format!(
                    "{base}/inference-profiles?nextToken={}",
                    url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>()
                ),
                None => format!("{base}/inference-profiles"),
            };
            let page = self.get(http_client_factory, auth, url).await?;
            profiles.extend(
                page["inferenceProfileSummaries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            next = page["nextToken"]
                .as_str()
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if next.is_none() {
                return Ok(profiles);
            }
        }
    }

    pub(crate) async fn list(
        &self,
        http_client_factory: HttpClientFactory,
    ) -> CoreResult<Vec<ModelInfo>> {
        let Some(entry) = registry_provider(&self.info.id) else {
            return Ok(Vec::new());
        };
        let auth = match &self.auth_manager {
            Some(manager) => manager.auth_for(self.info.credential_provider()).await,
            None => None,
        };
        let region = region(auth.as_ref()).await;
        let base = self
            .control_plane
            .clone()
            .unwrap_or_else(|| format!("https://bedrock.{region}.amazonaws.com"));
        let base = base.trim_end_matches('/');
        let unavailable = |error: String| {
            CodexErr::InvalidRequest(format!("Amazon Bedrock model list unavailable: {error}"))
        };
        let foundation = self
            .get(
                &http_client_factory,
                auth.as_ref(),
                format!("{base}/foundation-models"),
            )
            .await
            .map_err(unavailable)?;
        // Only a complete acquisition may replace the cached catalog.
        let profiles = self
            .profiles(&http_client_factory, auth.as_ref(), base)
            .await
            .map_err(unavailable)?;
        let provider = RegistryProvider {
            models: discovered_models(&foundation, &profiles),
            ..entry.clone()
        };
        let runtime = runtime_endpoint(&region);
        Ok(registry_models_response(&provider, self.info.wire_api)
            .models
            .into_iter()
            .map(|mut model| {
                model.base_url = Some(runtime.clone());
                model
            })
            .collect())
    }
}

impl ModelsEndpointClient for BedrockConverseModelsEndpoint {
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
#[path = "amazon_bedrock_converse_tests.rs"]
mod tests;
