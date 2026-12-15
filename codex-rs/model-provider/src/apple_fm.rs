//! Apple Foundation Models' one model, listed once JT has set it up on this Mac: the helper's
//! report gives its name and context window.

use std::sync::Arc;

use codex_apple_fm::APPLE_FM_MAX_TOKENS;
use codex_apple_fm::APPLE_FM_MIN_CONTEXT_WINDOW;
use codex_apple_fm::APPLE_FM_MODEL_ID;
use codex_apple_fm::native::AppleFm;
use codex_apple_fm::native::Facts;
use codex_http_client::HttpClientFactory;
use codex_login::AuthManager;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::RegistryModel;
use codex_model_provider_info::registry::registry_provider;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;
use tracing::warn;

use crate::registry_catalog::registry_models_response;

/// Whether the on-device model can serve JT: available, with enough context.
pub fn usable(facts: &Facts) -> Result<(), String> {
    if !facts.available {
        return Err(facts.reason.clone().unwrap_or_else(|| {
            "Apple Foundation Models is unavailable. Enable Apple Intelligence in System Settings and wait for its model download, then retry setup.".to_string()
        }));
    }
    if facts.context_window < APPLE_FM_MIN_CONTEXT_WINDOW {
        return Err(format!(
            "{} provides {} context tokens. JT's Apple setup option requires at least {APPLE_FM_MIN_CONTEXT_WINDOW}. Choose another local or cloud model on this Mac.",
            facts.model_name, facts.context_window
        ));
    }
    Ok(())
}

/// The model the helper reports, as its registry entry describes it.
fn model(seed: Option<&RegistryModel>, facts: &Facts) -> RegistryModel {
    RegistryModel {
        canonical_model_id: None,
        id: APPLE_FM_MODEL_ID.to_string(),
        name: facts.model_name.clone(),
        api: None,
        base_url: None,
        reasoning: false,
        input: vec!["text".to_string()],
        context_window: i64::try_from(facts.context_window).ok(),
        max_tokens: i64::try_from(APPLE_FM_MAX_TOKENS).ok(),
        status: None,
        compat: seed.map(|seed| seed.compat.clone()).unwrap_or_default(),
        thinking_level_map: Default::default(),
    }
}

#[derive(Debug)]
pub(crate) struct AppleFmModelsEndpoint {
    info: ModelProviderInfo,
    /// The model's helper, under JT's data folder.
    apple: Option<AppleFm>,
}

impl AppleFmModelsEndpoint {
    pub(crate) fn new(info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        let apple =
            auth_manager.map(|auth_manager| AppleFm::new(auth_manager.codex_home().to_path_buf()));
        Self { info, apple }
    }

    #[cfg(test)]
    fn with_apple(info: ModelProviderInfo, apple: AppleFm) -> Self {
        Self {
            info,
            apple: Some(apple),
        }
    }

    async fn list(&self) -> Vec<ModelInfo> {
        let (Some(entry), Some(apple)) = (registry_provider(&self.info.id), self.apple.as_ref())
        else {
            return Vec::new();
        };
        let facts = match apple.info().await {
            Ok(Some(facts)) => facts,
            Ok(None) => return Vec::new(),
            Err(error) => {
                warn!("Apple Foundation Models is unavailable: {error}");
                return Vec::new();
            }
        };
        if let Err(error) = usable(&facts) {
            warn!("{error}");
            return Vec::new();
        }
        let provider = codex_model_provider_info::registry::RegistryProvider {
            models: vec![model(entry.models.first(), &facts)],
            ..entry.clone()
        };
        registry_models_response(&provider, self.info.wire_api).models
    }
}

impl ModelsEndpointClient for AppleFmModelsEndpoint {
    /// The on-device model takes no credential.
    fn has_command_auth(&self) -> bool {
        true
    }

    fn list_models<'a>(
        &'a self,
        _client_version: &'a str,
        _http_client_factory: HttpClientFactory,
    ) -> ModelsEndpointFuture<'a, CoreResult<(Vec<ModelInfo>, Option<String>)>> {
        Box::pin(async move { Ok((self.list().await, None)) })
    }
}

#[cfg(all(test, unix))]
#[path = "apple_fm_tests.rs"]
mod tests;
