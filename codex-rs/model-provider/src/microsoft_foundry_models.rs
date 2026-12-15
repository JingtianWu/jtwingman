//! Microsoft Foundry's models: the deployments its credential lists, each at its own API on
//! the user's resource, listed afresh so a new connection shows at once.

use std::sync::Arc;

use codex_http_client::HttpClientFactory;
use codex_login::AuthManager;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::RegistryProvider;
use codex_model_provider_info::registry::registry_provider;
use codex_models_manager::manager::ModelsEndpointClient;
use codex_models_manager::manager::ModelsEndpointFuture;
use codex_protocol::error::Result as CoreResult;
use codex_protocol::openai_models::ModelInfo;

use crate::microsoft_foundry::DEPLOYMENTS_METADATA;
use crate::microsoft_foundry::ENDPOINT_METADATA;
use crate::microsoft_foundry::MODEL_ID_METADATA;
use crate::microsoft_foundry::deployment_model;
use crate::microsoft_foundry::deployments;
use crate::registry_catalog::registry_models_response;

#[derive(Debug)]
pub(crate) struct FoundryModelsEndpoint {
    info: ModelProviderInfo,
    auth_manager: Option<Arc<AuthManager>>,
}

impl FoundryModelsEndpoint {
    pub(crate) fn new(info: ModelProviderInfo, auth_manager: Option<Arc<AuthManager>>) -> Self {
        Self { info, auth_manager }
    }

    pub(crate) async fn list(&self) -> Vec<ModelInfo> {
        let (Some(entry), Some(auth_manager)) =
            (registry_provider(&self.info.id), self.auth_manager.as_ref())
        else {
            return Vec::new();
        };
        let Some(auth) = auth_manager.auth_for(self.info.credential_provider()).await else {
            return Vec::new();
        };
        let Some(endpoint) = auth.metadata(ENDPOINT_METADATA) else {
            return Vec::new();
        };
        let provider = RegistryProvider {
            models: deployments(auth.metadata(DEPLOYMENTS_METADATA))
                .iter()
                .map(|deployment| deployment_model(endpoint, deployment))
                .collect(),
            // The deployment chosen when connecting comes first.
            default_model: auth.metadata(MODEL_ID_METADATA).map(str::to_string),
            ..entry.clone()
        };
        registry_models_response(&provider, self.info.wire_api).models
    }
}

impl ModelsEndpointClient for FoundryModelsEndpoint {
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
