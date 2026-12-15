use sha2::Digest;
use sha2::Sha256;
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use codex_api::ApiError;
use codex_api::Provider;
use codex_api::Reasoning;
use codex_api::SharedAuthProvider;
use codex_api::TransportError;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::default_client::RESIDENCY_HEADER_NAME;
use codex_login::default_client::ResidencyRequirement;
use codex_login::default_client::read_default_client_residency_requirement;
use codex_login::profiles::CredentialKind;
use codex_model_provider_info::ANTHROPIC_PROVIDER_ID;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_model_provider_info::WireApi;
use codex_model_provider_info::registry::registry_provider;
use codex_models_manager::cache::ModelsCache;
use codex_models_manager::manager::MODEL_CACHE_FILE;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::OpenAiModelsManager;
use codex_models_manager::manager::SharedModelsManager;
use codex_models_manager::manager::StaticModelsManager;
use codex_protocol::account::ProviderAccount;
use codex_protocol::error::CodexErr;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
use http::HeaderValue;

use crate::auth::auth_manager_for_provider;
use crate::auth::resolve_provider_auth;
use crate::models_endpoint::OpenAiModelsEndpoint;
use crate::registry_catalog::registry_models_response;
use crate::self_hosted::SelfHostedModelsEndpoint;

pub(crate) fn enforce_managed_residency(provider: &mut Provider) {
    if let Some(requirement) = read_default_client_residency_requirement() {
        let value = match requirement {
            ResidencyRequirement::Us => HeaderValue::from_static("us"),
        };
        provider.headers.insert(RESIDENCY_HEADER_NAME, value);
    }
}

/// Remote context-compaction protocols supported by a model provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteCompactionSupport {
    /// The provider does not support remote compaction.
    Unsupported,
    /// The provider supports `compaction_trigger` items over the Responses endpoint.
    V2,
}

/// Optional provider-backed features that Codex may expose at runtime.
///
/// These capabilities are a provider-owned upper bound. Callers can disable
/// more functionality through normal config, but should not expose a feature
/// that the active provider marks unsupported here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub namespace_tools: bool,
    pub web_search: bool,
    pub external_web_access: bool,
    pub remote_compaction: RemoteCompactionSupport,
}

impl Default for ProviderCapabilities {
    fn default() -> Self {
        Self {
            namespace_tools: true,
            web_search: true,
            external_web_access: true,
            remote_compaction: RemoteCompactionSupport::Unsupported,
        }
    }
}

/// Current app-visible account state for a model provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAccountState {
    pub account: Option<ProviderAccount>,
    pub requires_openai_auth: bool,
}

/// Default model used for memory extraction when a provider does not require a
/// backend-specific model ID.
pub const DEFAULT_MEMORY_EXTRACTION_PREFERRED_MODEL: &str = "gpt-5.6-luna";

/// Default model used for memory consolidation when a provider does not require
/// a backend-specific model ID.
pub const DEFAULT_MEMORY_CONSOLIDATION_PREFERRED_MODEL: &str = "gpt-5.6-terra";

/// Whether a request through `auth` goes to ChatGPT's Codex backend: a ChatGPT sign-in on
/// OpenAI's own provider.
pub fn uses_codex_backend(info: &ModelProviderInfo, auth: Option<&CodexAuth>) -> bool {
    info.routes_sign_ins_to_codex_backend()
        && auth.is_some_and(|auth| auth.credential_kind() == CredentialKind::OAuth)
}

/// Points a sign-in's request where the provider takes sign-ins, unless the user configured a base
/// URL ([`ModelProviderInfo::default_sign_in_base_url`]); a ChatGPT sign-in also names its
/// workspace (`ChatGPT-Account-ID`). Returns whether the request goes to ChatGPT's Codex backend.
pub fn route_sign_in(
    info: &ModelProviderInfo,
    provider: &mut Provider,
    auth: Option<&CodexAuth>,
) -> bool {
    if !auth.is_some_and(|auth| auth.credential_kind() == CredentialKind::OAuth) {
        return false;
    }
    if let Some(base_url) = info.default_sign_in_base_url() {
        provider.base_url = base_url.to_string();
    }
    if !uses_codex_backend(info, auth) {
        return false;
    }
    if let Some(account_id) = auth.and_then(CodexAuth::account_id)
        && let Ok(value) = http::HeaderValue::from_str(account_id)
    {
        provider.headers.insert("ChatGPT-Account-ID", value);
    }
    true
}

/// Runtime provider abstraction used by model execution.
///
/// Implementations own provider-specific behavior for a model backend. The
/// `ModelProviderInfo` returned by `info` is the serialized/configured provider
/// metadata used by the default OpenAI-compatible implementation.
pub trait ModelProvider: fmt::Debug + Send + Sync {
    /// Returns the configured provider metadata.
    fn info(&self) -> &ModelProviderInfo;

    /// Returns the provider-owned capability upper bounds.
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    /// Adapts reasoning controls to this provider's Responses API contract.
    fn prepare_reasoning(&self, _model: &ModelInfo, reasoning: Reasoning) -> Option<Reasoning> {
        Some(reasoning)
    }

    /// Returns the preferred model used for memory extraction.
    ///
    /// Providers that require backend-specific model IDs should override this.
    fn memory_extraction_preferred_model(&self) -> &'static str {
        DEFAULT_MEMORY_EXTRACTION_PREFERRED_MODEL
    }

    /// Returns the preferred model used for memory consolidation.
    ///
    /// Providers that require backend-specific model IDs should override this.
    fn memory_consolidation_preferred_model(&self) -> &'static str {
        DEFAULT_MEMORY_CONSOLIDATION_PREFERRED_MODEL
    }

    /// Returns the provider-scoped auth manager, when this provider uses one.
    ///
    /// TODO(celia-oai): Make auth manager access internal to this crate so callers
    /// resolve provider-specific auth only through `ModelProvider`. We first need
    /// to think through whether Codex should have a unified provider-specific auth
    /// manager throughout the codebase; that is a larger refactor than this change.
    fn auth_manager(&self) -> Option<Arc<AuthManager>>;

    /// Returns whether this transport failure can be recovered by provider-scoped authentication.
    ///
    /// The default preserves existing unauthorized-response handling. Providers with other
    /// authentication failure shapes may recognize additional response or request-signing errors.
    fn is_recoverable_auth_error(&self, error: &TransportError) -> bool {
        matches!(
            error,
            TransportError::Http { status, .. } if *status == http::StatusCode::UNAUTHORIZED
        )
    }

    /// Returns the current provider-scoped auth value, if one is configured.
    fn auth(&self) -> ModelProviderFuture<'_, Option<CodexAuth>>;

    /// Returns request auth with credential cooldowns scoped to the model, when known.
    fn auth_for_model<'a>(
        &'a self,
        _model: Option<&'a str>,
    ) -> ModelProviderFuture<'a, Option<CodexAuth>> {
        self.auth()
    }

    /// The credential a request takes, or the error of a sign-in that could not be
    /// refreshed when no other credential serves.
    fn request_auth_for_model<'a>(
        &'a self,
        model: Option<&'a str>,
    ) -> ModelProviderFuture<'a, codex_protocol::error::Result<Option<CodexAuth>>> {
        Box::pin(async move { Ok(self.auth_for_model(model).await) })
    }

    /// Returns the current app-visible account state for this provider.
    fn account_state(&self) -> ModelProviderFuture<'_, ProviderAccountState>;

    /// Maps an API client error into the provider's user-facing error representation.
    fn map_api_error(&self, error: ApiError) -> CodexErr {
        codex_api::map_api_error(error)
    }

    /// Returns provider configuration adapted for the API client.
    fn api_provider(&self) -> ModelProviderFuture<'_, codex_protocol::error::Result<Provider>> {
        Box::pin(async move {
            if let Some(message) = self.info().removed_message() {
                return Err(CodexErr::InvalidRequest(message));
            }
            let _auth = self.auth().await;
            let mut provider = self.info().to_api_provider()?;
            if matches!(
                (self.info().wire_api, self.info().id.as_str()),
                (WireApi::ChatCompletions, "llama-cpp" | "lmstudio") | (WireApi::Ollama, "ollama")
            ) {
                provider.base_url =
                    crate::self_hosted::discovery(&self.info().id, &provider.base_url)?
                        .inference_base_url;
            }
            enforce_managed_residency(&mut provider);
            Ok(provider)
        })
    }

    /// The API provider for a request for `model` through `auth`: where the provider takes
    /// sign-ins (see [`route_sign_in`]), or the model's own base URL; a base URL the user configured is kept.
    fn api_provider_for_auth<'a>(
        &'a self,
        auth: Option<&'a CodexAuth>,
        model: Option<&'a ModelInfo>,
    ) -> ModelProviderFuture<'a, codex_protocol::error::Result<Provider>> {
        Box::pin(async move {
            let mut provider = self.api_provider().await?;
            route_sign_in(self.info(), &mut provider, auth);
            let info = self.info();
            let default_base =
                registry_provider(&info.id).is_some_and(|entry| entry.base_url == info.base_url);
            // A regional or plan key, or a sign-in its provider routed, is for its own API.
            if default_base && let Some(base_url) = auth.and_then(CodexAuth::base_url) {
                provider.base_url = base_url.to_string();
            }
            // Claude on Vertex is served at its region's endpoint.
            if default_base && info.id == crate::anthropic_vertex::ANTHROPIC_VERTEX_PROVIDER_ID {
                provider.base_url =
                    crate::anthropic_vertex::base_url(&crate::anthropic_vertex::region());
            }
            if default_base && let Some(base_url) = model.and_then(|model| model.base_url.clone()) {
                provider.base_url = base_url;
            }
            // A provider whose credential names its endpoint is served only where its models are.
            if registry_provider(&info.id).is_some_and(|entry| entry.models_from_credential)
                && info.base_url.is_none()
                && model.is_some_and(|model| model.base_url.is_none())
            {
                return Err(codex_protocol::error::CodexErr::InvalidRequest(format!(
                    "{} serves only the deployments its connection lists: reconnect it in Settings.",
                    info.name
                )));
            }
            // Mantle is served in the credential's region; on a base URL the user configured, each
            // model's API is at its path there.
            if info.id == crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID {
                if !default_base && let Some(model) = model {
                    provider.base_url = crate::amazon_bedrock_catalog::api_base(
                        &provider.base_url,
                        info.wire_api_for(model),
                    );
                }
                let region = crate::amazon_bedrock::region(auth).await;
                provider.base_url =
                    crate::amazon_bedrock_catalog::with_region(&provider.base_url, &region);
            }
            Ok(provider)
        })
    }

    /// Returns the provider base URL that will be used at request time.
    fn runtime_base_url(
        &self,
    ) -> ModelProviderFuture<'_, codex_protocol::error::Result<Option<String>>> {
        Box::pin(async { Ok(self.info().base_url.clone()) })
    }

    /// Returns the auth provider used to attach request credentials.
    fn api_auth(
        &self,
    ) -> ModelProviderFuture<'_, codex_protocol::error::Result<SharedAuthProvider>> {
        Box::pin(async move {
            let auth = self.auth().await;
            resolve_provider_auth(auth.as_ref(), self.info())
        })
    }

    /// Creates the model manager implementation appropriate for this provider; a remote
    /// catalog is cached at `cache_path` ([`models_cache_path`]).
    fn models_manager(
        &self,
        cache_path: PathBuf,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager;

    /// Creates a model manager with caching disabled.
    ///
    /// Providers that fetch model catalogs should override this method. The default uses an
    /// authoritative in-memory catalog so hosted callers cannot accidentally write to disk.
    fn models_manager_without_cache(
        &self,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        let model_catalog = config_model_catalog
            .or_else(|| codex_models_manager::bundled_models_response().ok())
            .unwrap_or_default();
        Arc::new(StaticModelsManager::new(self.auth_manager(), model_catalog))
    }

    /// Creates a model manager that can use a caller-provided cache for remote catalogs.
    ///
    /// Providers with remote catalogs should override this method. The default preserves the
    /// authoritative catalog returned by [`ModelProvider::models_manager_without_cache`] and does
    /// not consult `cache`. Implementations should likewise ignore the cache when
    /// `config_model_catalog` supplies an authoritative static catalog.
    fn models_manager_with_cache(
        &self,
        config_model_catalog: Option<ModelsResponse>,
        cache: Arc<dyn ModelsCache>,
    ) -> SharedModelsManager {
        drop(cache);
        self.models_manager_without_cache(config_model_catalog)
    }
}

pub type ModelProviderFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Cache identity includes both the provider id and its definition. Keep the default
/// OpenAI cache location for existing installations; custom routes and definitions get
/// separate files, including on case-insensitive filesystems.
pub fn models_cache_path(
    codex_home: &Path,
    provider_id: &str,
    info: &ModelProviderInfo,
) -> PathBuf {
    if provider_id == OPENAI_PROVIDER_ID
        && *info == ModelProviderInfo::create_openai_provider(/*base_url*/ None)
    {
        return codex_home.join(MODEL_CACHE_FILE);
    }
    // Value sorts object keys, so HashMap insertion order cannot change the identity.
    let mut identity = serde_json::json!([provider_id, info]);
    identity.sort_all_objects();
    let digest = Sha256::digest(identity.to_string());
    codex_home.join(format!("models_cache-{digest:x}.json"))
}

/// Shared runtime model provider handle.
pub type SharedModelProvider = Arc<dyn ModelProvider>;

/// Creates the default runtime model provider for configured provider metadata.
pub fn create_model_provider(
    provider_info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
) -> SharedModelProvider {
    Arc::new(ConfiguredModelProvider::new(provider_info, auth_manager))
}

/// Runtime model provider backed by configured `ModelProviderInfo`.
#[derive(Clone, Debug)]
struct ConfiguredModelProvider {
    info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
}

impl ConfiguredModelProvider {
    fn new(provider_info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        let auth_manager = auth_manager_for_provider(auth_manager, &provider_info);
        Self {
            info: provider_info,
            auth_manager,
        }
    }

    /// A registry service that publishes its current models over its static catalog.
    fn live_catalog_endpoint(&self) -> Option<Arc<crate::live_catalog::LiveCatalogEndpoint>> {
        let entry = registry_provider(&self.info.id)?;
        let catalog = entry.live_catalog.clone()?;
        Some(Arc::new(crate::live_catalog::LiveCatalogEndpoint::new(
            self.info.clone(),
            entry.clone(),
            catalog,
            self.auth_manager.clone(),
        )))
    }

    /// A provider whose models are listed afresh each time: Apple's on-device model from its
    /// helper, Microsoft Foundry's deployments from its credential.
    fn uncached_endpoint(&self) -> Option<Arc<dyn ModelsEndpointClient>> {
        if self.info.wire_api == WireApi::AppleFm {
            return Some(Arc::new(crate::apple_fm::AppleFmModelsEndpoint::new(
                self.info.clone(),
                self.auth_manager.clone(),
            )));
        }
        registry_provider(&self.info.id)
            .filter(|entry| entry.models_from_credential)
            .map(|_| {
                Arc::new(crate::microsoft_foundry_models::FoundryModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                )) as Arc<dyn ModelsEndpointClient>
            })
    }

    /// Amazon Bedrock (Mantle or Converse), whose models depend on the credential's region and
    /// the service's list; Mantle starts from its static models.
    fn bedrock_endpoint(&self) -> Option<(Arc<dyn ModelsEndpointClient>, Vec<ModelInfo>)> {
        if self.info.id == crate::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID {
            let endpoint = Arc::new(crate::amazon_bedrock_catalog::BedrockModelsEndpoint::new(
                self.info.clone(),
                self.auth_manager.clone(),
            ));
            let models = endpoint.fallback();
            return Some((endpoint, models));
        }
        // Converse's models are the region's foundation models and inference profiles.
        (self.info.id == crate::amazon_bedrock_converse::AMAZON_BEDROCK_PROVIDER_ID).then(|| {
            (
                Arc::new(
                    crate::amazon_bedrock_converse::BedrockConverseModelsEndpoint::new(
                        self.info.clone(),
                        self.auth_manager.clone(),
                    ),
                ) as Arc<dyn ModelsEndpointClient>,
                Vec::new(),
            )
        })
    }

    /// A registry server the user runs, whose models come from its own model list.
    fn is_self_hosted(&self) -> bool {
        matches!(
            self.info.wire_api,
            WireApi::ChatCompletions | WireApi::Ollama
        ) && registry_provider(&self.info.id).is_some_and(|provider| provider.self_hosted)
    }

    /// Anthropic's models come from the configured catalog, else the bundled Claude catalog;
    /// other providers keep their catalog source.
    fn static_catalog(
        &self,
        config_model_catalog: &Option<ModelsResponse>,
    ) -> Option<ModelsResponse> {
        // A provider JT no longer serves lists no models, but any saved one still resolves (every
        // name starts with the empty one), so its conversations open and their turns say why they
        // cannot run.
        if self.info.removed_message().is_some() {
            let mut catalog = codex_models_manager::bundled_models_response().unwrap_or_default();
            catalog.models.truncate(1);
            for model in &mut catalog.models {
                model.slug = String::new();
                model.visibility = ModelVisibility::Hide;
            }
            return Some(catalog);
        }
        // A self-hosted server, or a service with a live model list, lists its own models.
        if self.is_self_hosted()
            || self.live_catalog_endpoint().is_some()
            || self.uncached_endpoint().is_some()
            || self.bedrock_endpoint().is_some()
        {
            return config_model_catalog.clone();
        }
        // A registry provider other than JT's own OpenAI and Anthropic serves its registry
        // models.
        if self.info.id != OPENAI_PROVIDER_ID
            && self.info.id != ANTHROPIC_PROVIDER_ID
            && let Some(provider) = registry_provider(&self.info.id)
            && ModelProviderInfo::from_registry(provider).is_some()
        {
            return Some(config_model_catalog.clone().unwrap_or_else(|| {
                let mut catalog = registry_models_response(provider, self.info.wire_api);
                if self.info.id == crate::anthropic_vertex::ANTHROPIC_VERTEX_PROVIDER_ID {
                    let region = self
                        .info
                        .base_url
                        .as_deref()
                        .filter(|_| self.info.base_url != provider.base_url)
                        .and_then(crate::anthropic_vertex::region_from_base_url)
                        .unwrap_or_else(crate::anthropic_vertex::region);
                    catalog.models.retain(|model| {
                        crate::anthropic_vertex::region_serves(&region, &model.slug)
                    });
                }
                catalog
            }));
        }
        if self.info.wire_api != WireApi::AnthropicMessages {
            return None;
        }
        Some(config_model_catalog.clone().unwrap_or_else(|| {
            codex_models_manager::bundled_anthropic_models_response().unwrap_or_default()
        }))
    }
}

impl ModelProvider for ConfiguredModelProvider {
    fn info(&self) -> &ModelProviderInfo {
        &self.info
    }

    fn prepare_reasoning(&self, model: &ModelInfo, reasoning: Reasoning) -> Option<Reasoning> {
        crate::registry_catalog::prepare_reasoning(&self.info.id, model, reasoning)
    }

    fn capabilities(&self) -> ProviderCapabilities {
        if matches!(
            self.info.wire_api,
            WireApi::AnthropicMessages
                | WireApi::ChatCompletions
                | WireApi::Ollama
                | WireApi::PiMessages
                | WireApi::AppleFm
                | WireApi::GoogleGenerativeAi
                | WireApi::BedrockConverse
        ) {
            // The Messages and Chat Completions APIs have no tool namespaces, and JT uses none
            // of their providers' own tools; JT compacts locally.
            return ProviderCapabilities {
                namespace_tools: false,
                web_search: false,
                external_web_access: false,
                remote_compaction: RemoteCompactionSupport::Unsupported,
            };
        }
        let remote_compaction = if self.info.is_openai() {
            RemoteCompactionSupport::V2
        } else {
            RemoteCompactionSupport::Unsupported
        };

        ProviderCapabilities {
            remote_compaction,
            ..ProviderCapabilities::default()
        }
    }

    fn auth_manager(&self) -> Option<Arc<AuthManager>> {
        self.auth_manager.clone()
    }

    fn auth(&self) -> ModelProviderFuture<'_, Option<CodexAuth>> {
        self.auth_for_model(/*model*/ None)
    }

    fn auth_for_model<'a>(
        &'a self,
        model: Option<&'a str>,
    ) -> ModelProviderFuture<'a, Option<CodexAuth>> {
        Box::pin(async move {
            match self.auth_manager.as_ref() {
                Some(auth_manager) => {
                    auth_manager
                        .auth_for_model(self.info.credential_provider(), model)
                        .await
                }
                None => None,
            }
        })
    }

    fn request_auth_for_model<'a>(
        &'a self,
        model: Option<&'a str>,
    ) -> ModelProviderFuture<'a, codex_protocol::error::Result<Option<CodexAuth>>> {
        Box::pin(async move {
            if let Some(message) = self.info.removed_message() {
                return Err(CodexErr::InvalidRequest(message));
            }
            match self.auth_manager.as_ref() {
                Some(auth_manager) => auth_manager
                    .request_auth_for_model(self.info.credential_provider(), model)
                    .await
                    .map_err(CodexErr::RefreshTokenFailed),
                None => Ok(None),
            }
        })
    }

    fn account_state(&self) -> ModelProviderFuture<'_, ProviderAccountState> {
        Box::pin(async move {
            let account = if self.info.requires_openai_auth
                && let Some(auth_manager) = self.auth_manager.as_ref()
                && let Some(auth) = auth_manager.auth_for(self.info.credential_provider()).await
                && auth_manager.refresh_failure_for_auth(&auth).is_none()
            {
                Some(ProviderAccount::ApiKey)
            } else {
                None
            };
            ProviderAccountState {
                account,
                requires_openai_auth: self.info.requires_openai_auth,
            }
        })
    }

    fn models_manager(
        &self,
        cache_path: PathBuf,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        if let Some(model_catalog) = self.static_catalog(&config_model_catalog) {
            return Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            ));
        }
        match config_model_catalog {
            Some(model_catalog) => Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            )),
            None if let Some(endpoint) = self.live_catalog_endpoint() => {
                let models = endpoint.fallback();
                Arc::new(
                    OpenAiModelsManager::new(cache_path, endpoint, self.auth_manager.clone())
                        .with_initial_models(models),
                )
            }
            None if let Some((endpoint, models)) = self.bedrock_endpoint() => Arc::new(
                OpenAiModelsManager::new(cache_path, endpoint, self.auth_manager.clone())
                    .with_initial_models(models)
                    .without_bundled_models(),
            ),
            // Each list is made afresh: setting the model up shows it at once.
            None if let Some(endpoint) = self.uncached_endpoint() => Arc::new(
                OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                    .without_bundled_models(),
            ),
            None if self.is_self_hosted() => {
                let endpoint = Arc::new(SelfHostedModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(
                    OpenAiModelsManager::new(cache_path, endpoint, self.auth_manager.clone())
                        .without_bundled_models(),
                )
            }
            None => {
                let endpoint = Arc::new(OpenAiModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(OpenAiModelsManager::new(
                    cache_path,
                    endpoint,
                    self.auth_manager.clone(),
                ))
            }
        }
    }

    fn models_manager_without_cache(
        &self,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        if let Some(model_catalog) = self.static_catalog(&config_model_catalog) {
            return Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            ));
        }
        match config_model_catalog {
            Some(model_catalog) => Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            )),
            None if let Some(endpoint) = self.live_catalog_endpoint() => {
                let models = endpoint.fallback();
                Arc::new(
                    OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                        .with_initial_models(models),
                )
            }
            None if let Some((endpoint, models)) = self.bedrock_endpoint() => Arc::new(
                OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                    .with_initial_models(models)
                    .without_bundled_models(),
            ),
            // Each list is made afresh: setting the model up shows it at once.
            None if let Some(endpoint) = self.uncached_endpoint() => Arc::new(
                OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                    .without_bundled_models(),
            ),
            None if self.is_self_hosted() => {
                let endpoint = Arc::new(SelfHostedModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(
                    OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                        .without_bundled_models(),
                )
            }
            None => {
                let endpoint = Arc::new(OpenAiModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(OpenAiModelsManager::new_without_cache(
                    endpoint,
                    self.auth_manager.clone(),
                ))
            }
        }
    }

    fn models_manager_with_cache(
        &self,
        config_model_catalog: Option<ModelsResponse>,
        cache: Arc<dyn ModelsCache>,
    ) -> SharedModelsManager {
        if let Some(model_catalog) = self.static_catalog(&config_model_catalog) {
            return Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            ));
        }
        match config_model_catalog {
            Some(model_catalog) => Arc::new(StaticModelsManager::new(
                self.auth_manager.clone(),
                model_catalog,
            )),
            None if let Some(endpoint) = self.live_catalog_endpoint() => {
                let models = endpoint.fallback();
                Arc::new(
                    OpenAiModelsManager::new_with_cache(cache, endpoint, self.auth_manager.clone())
                        .with_initial_models(models),
                )
            }
            None if let Some((endpoint, models)) = self.bedrock_endpoint() => Arc::new(
                OpenAiModelsManager::new_with_cache(cache, endpoint, self.auth_manager.clone())
                    .with_initial_models(models)
                    .without_bundled_models(),
            ),
            // Each list is made afresh: setting the model up shows it at once.
            None if let Some(endpoint) = self.uncached_endpoint() => Arc::new(
                OpenAiModelsManager::new_without_cache(endpoint, self.auth_manager.clone())
                    .without_bundled_models(),
            ),
            None if self.is_self_hosted() => {
                let endpoint = Arc::new(SelfHostedModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(
                    OpenAiModelsManager::new_with_cache(cache, endpoint, self.auth_manager.clone())
                        .without_bundled_models(),
                )
            }
            None => {
                let endpoint = Arc::new(OpenAiModelsEndpoint::new(
                    self.info.clone(),
                    self.auth_manager.clone(),
                ));
                Arc::new(OpenAiModelsManager::new_with_cache(
                    cache,
                    endpoint,
                    self.auth_manager.clone(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use codex_model_provider_info::WireApi;

    use codex_protocol::config_types::ModelProviderAuthInfo;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn distinct_provider_identities_have_distinct_cache_paths() {
        let home = Path::new("/data");
        let info = ModelProviderInfo::create_openai_provider(/*base_url*/ None);
        assert_eq!(
            models_cache_path(home, OPENAI_PROVIDER_ID, &info),
            home.join("models_cache.json")
        );
        let mut identities = Vec::new();
        for id in [
            "team/a",
            "team_a",
            "Team",
            "team",
            "../my provider",
            "openai",
        ] {
            let path = models_cache_path(home, id, &info);
            assert_eq!(path.parent(), Some(home));
            identities.push(path.to_string_lossy().to_lowercase());
        }
        let mut edited = info.clone();
        edited.base_url = Some("http://localhost:1234".to_string());
        for id in ["team", "openai"] {
            identities.push(
                models_cache_path(home, id, &edited)
                    .to_string_lossy()
                    .to_lowercase(),
            );
        }
        let count = identities.len();
        identities.sort();
        identities.dedup();
        assert_eq!(identities.len(), count);

        let mut reordered = info.clone();
        let mut headers: Vec<_> = info.env_http_headers.clone().unwrap().into_iter().collect();
        headers.reverse();
        reordered.env_http_headers = Some(headers.into_iter().collect());
        assert_eq!(
            models_cache_path(home, "team", &info),
            models_cache_path(home, "team", &reordered)
        );
    }

    fn provider_info_with_command_auth() -> ModelProviderInfo {
        ModelProviderInfo {
            auth: Some(ModelProviderAuthInfo {
                command: "print-token".to_string(),
                args: Vec::new(),
                timeout_ms: NonZeroU64::new(5_000).expect("timeout should be non-zero"),
                refresh_interval_ms: 300_000,
                cwd: std::env::current_dir()
                    .expect("current dir should be available")
                    .try_into()
                    .expect("current dir should be absolute"),
            }),
            requires_openai_auth: false,
            ..ModelProviderInfo::create_openai_provider(/*base_url*/ None)
        }
    }

    fn provider_for(base_url: String) -> ModelProviderInfo {
        ModelProviderInfo {
            name: "mock".into(),
            base_url: Some(base_url),
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            auth: None,
            wire_api: WireApi::Responses,
            query_params: None,
            http_headers: None,
            env_http_headers: None,
            request_max_retries: Some(0),
            stream_max_retries: Some(0),
            stream_idle_timeout_ms: Some(5_000),
            websocket_connect_timeout_ms: None,
            requires_openai_auth: false,
            supports_websockets: false,
            supports_standalone_web_search: false,
            id: String::new(),
        }
    }

    #[test]
    fn openai_provider_enables_remote_compaction() {
        let provider = create_model_provider(
            ModelProviderInfo::create_openai_provider(/*base_url*/ None),
            /*auth_manager*/ None,
        );

        assert_eq!(
            provider.capabilities(),
            ProviderCapabilities {
                remote_compaction: RemoteCompactionSupport::V2,
                ..ProviderCapabilities::default()
            }
        );
    }

    #[test]
    fn configured_provider_remote_compaction_matches_provider_support() {
        let cases = [
            (
                ModelProviderInfo::create_openai_provider(/*base_url*/ None),
                RemoteCompactionSupport::V2,
            ),
            (
                provider_for("https://example.test/v1".to_string()),
                RemoteCompactionSupport::Unsupported,
            ),
        ];

        for (provider_info, expected) in cases {
            let provider = create_model_provider(provider_info, /*auth_manager*/ None);
            assert_eq!(provider.capabilities().remote_compaction, expected);
        }
    }

    #[tokio::test]
    async fn configured_provider_runtime_base_url_uses_configured_base_url() {
        let provider = create_model_provider(
            provider_for("https://example.test/v1".to_string()),
            /*auth_manager*/ None,
        );

        assert_eq!(
            provider
                .runtime_base_url()
                .await
                .expect("runtime base URL should resolve"),
            Some("https://example.test/v1".to_string())
        );
    }

    #[test]
    fn create_model_provider_builds_command_auth_manager_without_base_manager() {
        let provider = create_model_provider(
            provider_info_with_command_auth(),
            /*auth_manager*/ None,
        );

        let auth_manager = provider
            .auth_manager()
            .expect("command auth provider should have an auth manager");

        assert!(auth_manager.has_external_auth());
    }

    #[tokio::test]
    async fn openai_provider_returns_unauthenticated_openai_account_state() {
        let provider = create_model_provider(
            ModelProviderInfo::create_openai_provider(/*base_url*/ None),
            /*auth_manager*/ None,
        );

        assert_eq!(
            provider.account_state().await,
            ProviderAccountState {
                account: None,
                requires_openai_auth: true,
            }
        );
    }

    #[tokio::test]
    async fn openai_provider_returns_api_key_account_state() {
        let provider = create_model_provider(
            ModelProviderInfo::create_openai_provider(/*base_url*/ None),
            Some(AuthManager::from_auth_for_testing(CodexAuth::from_api_key(
                "openai-api-key",
            ))),
        );

        assert_eq!(
            provider.account_state().await,
            ProviderAccountState {
                account: Some(ProviderAccount::ApiKey),
                requires_openai_auth: true,
            }
        );
    }

    #[tokio::test]
    async fn custom_non_openai_provider_returns_no_account_state() {
        let provider = create_model_provider(
            ModelProviderInfo {
                name: "Custom".to_string(),
                base_url: Some("http://localhost:1234/v1".to_string()),
                wire_api: WireApi::Responses,
                requires_openai_auth: false,
                ..Default::default()
            },
            /*auth_manager*/ None,
        );

        assert_eq!(
            provider.account_state().await,
            ProviderAccountState {
                account: None,
                requires_openai_auth: false,
            }
        );
    }

    #[tokio::test]
    async fn a_provider_taking_openais_credentials_sends_openais_profile_key() {
        let codex_home = tempfile::tempdir().expect("data folder");
        let auth_manager = Arc::new(AuthManager::new(
            codex_home.path().to_path_buf(),
            /*enable_codex_api_key_env*/ false,
        ));
        auth_manager
            .profiles()
            .upsert("openai:default", api_key_profile("openai", "sk-openai"))
            .expect("store");
        let provider = create_model_provider(
            ModelProviderInfo {
                name: "Custom OpenAI".to_string(),
                base_url: Some("https://openai.example.com/v1".to_string()),
                requires_openai_auth: true,
                id: "custom".to_string(),
                ..ModelProviderInfo::default()
            },
            Some(auth_manager),
        );
        let headers = provider.api_auth().await.expect("auth").to_auth_headers();
        assert_eq!(
            headers.get(http::header::AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer sk-openai"))
        );
    }

    #[tokio::test]
    async fn a_providers_own_profile_comes_before_its_environment_key_and_no_credential_sends_none()
    {
        let codex_home = tempfile::tempdir().expect("data folder");
        let auth_manager = Arc::new(AuthManager::new(
            codex_home.path().to_path_buf(),
            /*enable_codex_api_key_env*/ false,
        ));
        let info = ModelProviderInfo {
            name: "Search".to_string(),
            base_url: Some("https://search.example.com/v1".to_string()),
            // A variable no test environment sets.
            env_key: Some("JT_TEST_UNSET_SEARCH_KEY".to_string()),
            id: "search".to_string(),
            ..ModelProviderInfo::default()
        };
        auth_manager
            .profiles()
            .upsert("search:default", api_key_profile("search", "sk-search"))
            .expect("store");
        let provider = create_model_provider(info.clone(), Some(Arc::clone(&auth_manager)));
        let headers = provider.api_auth().await.expect("auth").to_auth_headers();
        assert_eq!(
            headers
                .get(http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer sk-search")
        );

        // Without a profile the provider falls back to its environment key, which is unset.
        auth_manager
            .profiles()
            .remove("search:default")
            .expect("remove");
        assert!(provider.api_auth().await.is_err());
        let keyless = create_model_provider(
            ModelProviderInfo {
                env_key: None,
                ..info
            },
            Some(auth_manager),
        );
        assert!(
            keyless
                .api_auth()
                .await
                .expect("auth")
                .to_auth_headers()
                .is_empty()
        );
    }

    fn api_key_profile(provider: &str, key: &str) -> codex_login::profiles::ProfileCredential {
        codex_login::profiles::ProfileCredential::ApiKey {
            provider: provider.to_string(),
            key: key.to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_chatgpt_sign_in_goes_to_the_codex_backend_with_its_workspace() {
        let folder = tempfile::tempdir().expect("folder");
        let manager = AuthManager::new(folder.path().to_path_buf(), false);
        manager
            .profiles()
            .upsert(
                "openai:me@example.com",
                codex_login::profiles::ProfileCredential::OAuth {
                    provider: OPENAI_PROVIDER_ID.to_string(),
                    access: "access".to_string(),
                    refresh: "refresh".to_string(),
                    expires: codex_login::profiles::now_ms() + 60 * 60 * 1000,
                    email: None,
                    display_name: None,
                    metadata: Box::new(codex_login::profiles::OAuthMetadata {
                        account_id: Some("acct-1".to_string()),
                        ..Default::default()
                    }),
                },
            )
            .expect("store");
        let sign_in = manager.auth_for(OPENAI_PROVIDER_ID).await;
        let key = CodexAuth::from_api_key("sk-key");
        let openai = ModelProviderInfo::create_openai_provider(/*base_url*/ None);
        let route = |info: &ModelProviderInfo, auth: Option<&CodexAuth>| {
            let mut provider = info.to_api_provider().expect("provider");
            let routed = route_sign_in(info, &mut provider, auth);
            (
                routed,
                provider.base_url,
                provider
                    .headers
                    .get("ChatGPT-Account-ID")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string),
            )
        };
        assert_eq!(
            route(&openai, sign_in.as_ref()),
            (
                true,
                codex_model_provider_info::CHATGPT_CODEX_BASE_URL.to_string(),
                Some("acct-1".to_string())
            )
        );
        // A key keeps the API; a configured base URL stays.
        assert_eq!(route(&openai, Some(&key)).0, false);
        let configured =
            ModelProviderInfo::create_openai_provider(Some("http://proxy.test/v1".to_string()));
        assert_eq!(
            route(&configured, sign_in.as_ref()).1,
            "http://proxy.test/v1".to_string()
        );
        // Another provider's requests are not routed.
        let anthropic = ModelProviderInfo::create_anthropic_provider();
        assert_eq!(route(&anthropic, sign_in.as_ref()).0, false);
    }

    #[tokio::test]
    async fn a_model_with_its_own_api_and_base_is_sent_there() {
        let info =
            codex_model_provider_info::built_in_model_providers(/*openai_base_url*/ None)
                .remove("opencode-go")
                .expect("OpenCode Go speaks APIs JT has");
        let entry = registry_provider("opencode-go").expect("registry entry");
        let catalog = crate::registry_catalog::registry_models_response(entry, info.wire_api);
        let model = |slug: &str| {
            catalog
                .models
                .iter()
                .find(|model| model.slug == slug)
                .cloned()
                .expect("model")
        };
        let qwen = model("qwen3.8-max");
        let kimi = model("kimi-k3");
        assert_eq!(
            (
                info.wire_api_for(&qwen),
                info.wire_api_for(&kimi),
                qwen.base_url.as_deref()
            ),
            (
                WireApi::AnthropicMessages,
                WireApi::ChatCompletions,
                Some("https://opencode.ai/zen/go")
            )
        );
        let provider = create_model_provider(info, /*auth_manager*/ None);
        let base = |model: &ModelInfo| {
            let provider = provider.clone();
            let model = model.clone();
            async move {
                provider
                    .api_provider_for_auth(None, Some(&model))
                    .await
                    .expect("provider")
                    .base_url
            }
        };
        assert_eq!(base(&qwen).await, "https://opencode.ai/zen/go");
        assert_eq!(base(&kimi).await, "https://opencode.ai/zen/go/v1");
    }

    #[tokio::test]
    async fn a_regional_key_is_sent_to_its_own_api() {
        let folder = tempfile::tempdir().expect("folder");
        let manager = AuthManager::new(folder.path().to_path_buf(), false);
        manager
            .profiles()
            .upsert(
                "minimax:default",
                codex_login::profiles::ProfileCredential::ApiKey {
                    provider: "minimax".to_string(),
                    key: "sk-cn".to_string(),
                    email: None,
                    display_name: None,
                    metadata: std::collections::BTreeMap::from([(
                        codex_login::KEY_BASE_URL_METADATA.to_string(),
                        "https://api.minimaxi.com/anthropic".to_string(),
                    )]),
                },
            )
            .expect("store");
        let key = manager.auth_for("minimax").await;
        let minimax =
            codex_model_provider_info::built_in_model_providers(/*openai_base_url*/ None)
                .remove("minimax")
                .expect("MiniMax is served");
        let base = |info: ModelProviderInfo, auth: Option<CodexAuth>| async move {
            create_model_provider(info, /*auth_manager*/ None)
                .api_provider_for_auth(auth.as_ref(), None)
                .await
                .expect("provider")
                .base_url
        };
        assert_eq!(
            base(minimax.clone(), key.clone()).await,
            "https://api.minimaxi.com/anthropic"
        );
        assert_eq!(
            base(minimax.clone(), None).await,
            "https://api.minimax.io/anthropic"
        );
        // A base URL the user configured wins.
        let proxied = ModelProviderInfo {
            base_url: Some("https://proxy.test/anthropic".to_string()),
            ..minimax
        };
        assert_eq!(base(proxied, key).await, "https://proxy.test/anthropic");
    }

    #[tokio::test]
    async fn qwens_catalog_matches_the_keys_plan_and_explicit_endpoint() {
        let folder = tempfile::tempdir().expect("folder");
        let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
        let qwen = codex_model_provider_info::built_in_model_providers(None)
            .remove("qwen")
            .expect("Qwen");
        let standard_only = [
            "qwen3.6-flash",
            "qwen3.7-max",
            "qwen3.8-max",
            "qwen3.8-flash",
        ];
        for (key_base, configured_base, standard_available) in [
            ("https://coding-intl.dashscope.aliyuncs.com/v1", None, false),
            ("https://coding.dashscope.aliyuncs.com/v1", None, false),
            (
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
                None,
                true,
            ),
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                None,
                true,
            ),
            (
                "https://coding.dashscope.aliyuncs.com/v1",
                Some("https://proxy.test/v1"),
                true,
            ),
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                Some("https://coding.dashscope.aliyuncs.com/v1"),
                false,
            ),
        ] {
            manager
                .profiles()
                .upsert(
                    "qwen:default",
                    codex_login::profiles::ProfileCredential::ApiKey {
                        provider: "qwen".to_string(),
                        key: "sk-plan".to_string(),
                        email: None,
                        display_name: None,
                        metadata: [(
                            codex_login::KEY_BASE_URL_METADATA.to_string(),
                            key_base.to_string(),
                        )]
                        .into_iter()
                        .collect(),
                    },
                )
                .expect("store");
            let mut info = qwen.clone();
            if let Some(base) = configured_base {
                info.base_url = Some(base.to_string());
            }
            let models = create_model_provider(info, Some(manager.clone()))
                .models_manager_without_cache(None)
                .get_remote_models()
                .await;
            assert!(models.iter().any(|model| model.slug == "qwen3.5-plus"));
            let actual: Vec<_> = standard_only
                .iter()
                .copied()
                .filter(|id| models.iter().any(|model| model.slug == *id))
                .collect();
            let expected = if standard_available {
                standard_only.to_vec()
            } else {
                vec![]
            };
            assert_eq!(
                actual, expected,
                "key: {key_base}, configured: {configured_base:?}"
            );
        }
    }
}
