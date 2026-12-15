use super::*;
use crate::auth_mode::auth_mode_to_api;
use codex_app_server_protocol::LocalLogoutAccountParams;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderCredential;
use codex_app_server_protocol::ModelProviderCredentialKind;
use codex_app_server_protocol::ModelProviderCredentialState;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_app_server_protocol::ModelProviderSummary;
use codex_app_server_protocol::ModelProviderVoice;
use codex_login::profiles::CLAUDE_SUBSCRIPTION_REMOVED;
use codex_login::profiles::CredentialKind;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileState;
use codex_login::profiles::Profiles;
use codex_login::profiles::default_profile_id;
use codex_login::profiles::is_claude_subscription_token;
use codex_login::profiles::listed_profile_order;
use codex_login::profiles::now_ms;
use codex_login::profiles::profile_state;
use codex_model_provider_info::ANTHROPIC_PROVIDER_ID;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;

mod bedrock;
mod connect;
mod foundry;
mod sign_in;
mod token;

#[derive(Clone)]
pub(crate) struct AccountRequestProcessor {
    auth_manager: Arc<AuthManager>,
    outgoing: Arc<OutgoingMessageSender>,
    config: Arc<Config>,
    config_manager: ConfigManager,
    /// The account sign-in in progress.
    active_sign_in: Arc<Mutex<Option<sign_in::ActiveSignIn>>>,
    /// Each provider's models, listed again when its credentials change.
    models_managers: codex_core::ModelsManagers,
    /// Whether a throwaway Apple Foundation Models helper found a usable model; probed once,
    /// since it builds the helper.
    apple_fm_probe: Arc<tokio::sync::OnceCell<bool>>,
}

impl AccountRequestProcessor {
    pub(crate) fn new(
        auth_manager: Arc<AuthManager>,
        outgoing: Arc<OutgoingMessageSender>,
        config: Arc<Config>,
        config_manager: ConfigManager,
        models_managers: codex_core::ModelsManagers,
    ) -> Self {
        Self {
            auth_manager,
            outgoing,
            config,
            config_manager,
            models_managers,
            active_sign_in: Arc::new(Mutex::new(None)),
            apple_fm_probe: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    pub(crate) async fn login_account(
        &self,
        request_id: ConnectionRequestId,
        params: LocalLoginAccountParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.login_v2(request_id, params).await.map(|()| None)
    }

    pub(crate) async fn logout_account(
        &self,
        request_id: ConnectionRequestId,
        params: LocalLogoutAccountParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.logout_v2(request_id, params).await.map(|()| None)
    }

    pub(crate) async fn model_provider_list(
        &self,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.model_provider_list_response()
            .await
            .map(|response| Some(response.into()))
    }

    pub(crate) async fn get_account(
        &self,
        params: GetAccountParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.get_account_response(params)
            .await
            .map(|response| Some(response.into()))
    }

    pub(crate) async fn get_auth_status(
        &self,
        params: GetAuthStatusParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.get_auth_status_response(params)
            .await
            .map(|response| Some(response.into()))
    }

    pub(crate) fn clear_external_auth(&self) {
        self.auth_manager.clear_external_auth();
    }

    /// The credential the current reasoning provider's requests use.
    async fn current_auth(&self) -> Option<CodexAuth> {
        let config = self.load_latest_config().await;
        create_model_provider(config.model_provider, Some(self.auth_manager.clone()))
            .auth()
            .await
    }

    /// The account state after a login or logout: the credential `credential_provider`'s
    /// requests now use.
    async fn account_updated_notification(
        &self,
        credential_provider: &str,
    ) -> AccountUpdatedNotification {
        AccountUpdatedNotification {
            auth_mode: self
                .auth_manager
                .auth_for(credential_provider)
                .await
                .as_ref()
                .map(CodexAuth::api_auth_mode)
                .map(auth_mode_to_api),
        }
    }

    async fn load_latest_config(&self) -> Config {
        match self
            .config_manager
            .load_latest_config(/*fallback_cwd*/ None)
            .await
        {
            Ok(config) => config,
            Err(err) => {
                tracing::warn!("failed to reload config, using startup config: {err}");
                self.config.as_ref().clone()
            }
        }
    }

    /// The provider whose credential profiles hold `provider`'s credentials; a provider that
    /// takes its token from a command has none.
    async fn credential_provider(&self, provider: &str) -> Result<String, JSONRPCErrorError> {
        let config = self.load_latest_config().await;
        config
            .model_providers
            .get(provider)
            .filter(|info| uses_profiles(info))
            .map(|info| info.credential_provider().to_string())
            .ok_or_else(|| {
                invalid_request(format!(
                    "model provider `{provider}` has no credentials that JT stores"
                ))
            })
    }

    async fn login_v2(
        &self,
        request_id: ConnectionRequestId,
        params: LocalLoginAccountParams,
    ) -> Result<(), JSONRPCErrorError> {
        let (provider, api_key, connect_method, fields) = match params {
            LocalLoginAccountParams::ApiKey {
                provider,
                api_key,
                connect_method,
                fields,
            } => (
                provider,
                api_key,
                connect_method,
                fields.unwrap_or_default(),
            ),
            LocalLoginAccountParams::SignIn {
                provider,
                client_id,
            } => {
                let result = self.sign_in(&provider, client_id).await;
                self.outgoing.send_result(request_id, result).await;
                return Ok(());
            }
            LocalLoginAccountParams::DeviceCode { provider } => {
                let result = self.device_code_sign_in(&provider).await;
                self.outgoing.send_result(request_id, result).await;
                return Ok(());
            }
            LocalLoginAccountParams::Token {
                provider,
                token,
                connect_method,
                expires_in,
            } => {
                let result = self
                    .login_token(
                        &provider,
                        &token,
                        connect_method.as_deref(),
                        expires_in.as_deref(),
                    )
                    .await;
                let stored = result.as_ref().ok().cloned();
                self.outgoing
                    .send_result(request_id, result.map(|_| LoginAccountResponse::Token {}))
                    .await;
                if let Some(credential_provider) = stored {
                    self.send_login_success_notifications(
                        /*login_id*/ None,
                        &credential_provider,
                    )
                    .await;
                }
                return Ok(());
            }
            LocalLoginAccountParams::Local { provider } => {
                let result = self.set_up_local(&provider).await;
                self.outgoing.send_result(request_id, result).await;
                return Ok(());
            }
            LocalLoginAccountParams::Cloud {
                provider,
                connect_method,
                fields,
            } => {
                let result = self
                    .connect_cloud(
                        &provider,
                        connect_method.as_deref(),
                        &fields.unwrap_or_default(),
                    )
                    .await;
                self.outgoing.send_result(request_id, result).await;
                return Ok(());
            }
        };
        let credential_provider = self.credential_provider(&provider).await?;
        let api_key = api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(invalid_request("the API key is empty"));
        }
        if is_claude_subscription_token(&api_key) {
            return Err(invalid_request(CLAUDE_SUBSCRIPTION_REMOVED));
        }
        let mut metadata = connect::key_metadata(
            &provider,
            &credential_provider,
            connect_method.as_deref(),
            &fields,
        )
        .map_err(invalid_request)?;
        if credential_provider == codex_login::accounts::zai::ZAI_PROVIDER_ID
            && let Some(base_url) = connect::zai_endpoint(&api_key, connect_method.as_deref()).await
        {
            metadata.insert(codex_login::KEY_BASE_URL_METADATA.to_string(), base_url);
        }
        self.cancel_sign_in_for(&credential_provider).await;
        let result = if let Some(profile_id) =
            connect::key_profile_id(&credential_provider, connect_method.as_deref())
        {
            connect::store_first(
                self.auth_manager.profiles(),
                &credential_provider,
                &profile_id,
                &api_key,
                metadata,
            )
            .map_err(|err| err.to_string())
        } else {
            self.auth_manager
                .profiles()
                .upsert(
                    &default_profile_id(&credential_provider),
                    ProfileCredential::ApiKey {
                        provider: credential_provider.clone(),
                        key: api_key,
                        email: None,
                        display_name: None,
                        metadata,
                    },
                )
                .map_err(|err| err.to_string())
        }
        .map(|()| LoginAccountResponse::ApiKey {})
        .map_err(|err| internal_error(format!("failed to save api key: {err}")));
        let logged_in = result.is_ok();
        self.outgoing.send_result(request_id, result).await;
        if logged_in {
            self.send_login_success_notifications(/*login_id*/ None, &credential_provider)
                .await;
        }
        Ok(())
    }

    /// Lists again the models of the providers that take `credential_provider`'s credentials,
    /// so a provider's list shows what a new credential reaches, or stops showing what a
    /// removed one did; a slow list does not hold the notice back long.
    async fn refresh_models_for(&self, credential_provider: &str) {
        const REFRESH_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
        let refresh = self
            .models_managers
            .refresh_for_credential(credential_provider, self.config.http_client_factory());
        if tokio::time::timeout(REFRESH_LIMIT, refresh).await.is_err() {
            tracing::warn!("listing {credential_provider}'s models again took too long");
        }
    }

    async fn send_login_success_notifications(
        &self,
        login_id: Option<Uuid>,
        credential_provider: &str,
    ) {
        self.refresh_models_for(credential_provider).await;
        let payload_login_completed = AccountLoginCompletedNotification {
            login_id: login_id.map(|id| id.to_string()),
            success: true,
            error: None,
            onboarding_entrypoint: None,
        };
        self.outgoing
            .send_server_notification(ServerNotification::AccountLoginCompleted(
                payload_login_completed,
            ))
            .await;

        self.outgoing
            .send_server_notification(ServerNotification::AccountUpdated(
                self.account_updated_notification(credential_provider).await,
            ))
            .await;
    }

    async fn logout_v2(
        &self,
        request_id: ConnectionRequestId,
        params: LocalLogoutAccountParams,
    ) -> Result<(), JSONRPCErrorError> {
        let credential_provider = self.credential_provider(&params.provider).await?;
        self.cancel_sign_in_for(&credential_provider).await;
        let result = self
            .auth_manager
            .profiles()
            .update(|profiles| {
                let removed = profiles.remove_provider(&credential_provider);
                let changed = !removed.is_empty();
                (removed, changed)
            })
            .map(|_| LogoutAccountResponse {})
            .map_err(|err| internal_error(format!("logout failed: {err}")));
        let logged_out = result.is_ok();
        self.outgoing.send_result(request_id, result).await;
        if logged_out {
            self.refresh_models_for(&credential_provider).await;
            self.outgoing
                .send_server_notification(ServerNotification::AccountUpdated(
                    self.account_updated_notification(&credential_provider)
                        .await,
                ))
                .await;
        }
        Ok(())
    }

    async fn model_provider_list_response(
        &self,
    ) -> Result<ModelProviderListResponse, JSONRPCErrorError> {
        let config = self.load_latest_config().await;
        let profiles = self
            .auth_manager
            .profiles()
            .load()
            .map_err(|err| internal_error(format!("failed to read the credentials: {err}")))?;
        let mut providers: Vec<(&String, &ModelProviderInfo)> =
            config.model_providers.iter().collect();
        // A removed provider is listed only to someone who still has its sign-in or names it in
        // the settings, so they can see why it stopped and disconnect it.
        providers.retain(|(id, info)| {
            info.removed_message().is_none()
                || !profiles.provider_profile_ids(id).is_empty()
                || **id == config.model_provider_id
                || config.approvals_reviewer_settings.provider.as_ref() == Some(*id)
        });
        let user_defined = |id: &str| id != OPENAI_PROVIDER_ID && id != ANTHROPIC_PROVIDER_ID;
        providers.sort_by(|(a, _), (b, _)| (user_defined(a), *a).cmp(&(user_defined(b), *b)));
        let now = now_ms();
        let mut data: Vec<ModelProviderSummary> = providers
            .into_iter()
            .map(|(id, info)| {
                let uses_command = !uses_profiles(info);
                ModelProviderSummary {
                    id: id.clone(),
                    name: if info.name.is_empty() {
                        id.clone()
                    } else {
                        info.name.clone()
                    },
                    connect_methods: if uses_command || info.removed_message().is_some() {
                        Vec::new()
                    } else {
                        connect::connect_methods(info.credential_provider())
                    },
                    credentials: if uses_command {
                        Vec::new()
                    } else {
                        provider_credentials(&profiles, info, now)
                    },
                    uses_command,
                    voice: codex_core::voice_catalog(info).map(|catalog| ModelProviderVoice {
                        models: catalog.models,
                        default_model: catalog.default_model,
                        voices_by_model: catalog.voices_by_model,
                    }),
                }
            })
            .collect();
        if data.iter().any(|provider| {
            provider
                .connect_methods
                .iter()
                .any(|method| method.kind == ModelProviderConnectKind::Local)
        }) {
            let apple =
                codex_apple_fm::native::AppleFm::new(self.auth_manager.codex_home().to_path_buf());
            let usable_facts =
                |facts: Result<Option<codex_apple_fm::native::Facts>, String>| match facts {
                    Ok(Some(facts)) => codex_model_provider::apple_fm_usable(&facts).is_ok(),
                    Ok(None) => false,
                    Err(error) => {
                        tracing::debug!("Apple Foundation Models discovery failed: {error}");
                        false
                    }
                };
            // A built helper answers quickly; without one the probe builds a throwaway helper.
            let usable = if apple.ready_helper().await.is_some() {
                usable_facts(apple.info().await)
            } else {
                *self
                    .apple_fm_probe
                    .get_or_init(|| async { usable_facts(apple.probe().await) })
                    .await
            };
            if !usable {
                for provider in &mut data {
                    provider
                        .connect_methods
                        .retain(|method| method.kind != ModelProviderConnectKind::Local);
                }
            }
        }
        Ok(ModelProviderListResponse { data })
    }

    async fn get_auth_status_response(
        &self,
        params: GetAuthStatusParams,
    ) -> Result<GetAuthStatusResponse, JSONRPCErrorError> {
        let include_token = params.include_token.unwrap_or(false);

        // Determine whether auth is required based on the active model provider.
        // If a custom provider is configured with `requires_openai_auth == false`,
        // then no auth step is required; otherwise, default to requiring auth.
        let config = self.load_latest_config().await;
        let requires_openai_auth = config.model_provider.requires_openai_auth;

        let response = if !requires_openai_auth {
            GetAuthStatusResponse {
                auth_method: None,
                auth_token: None,
                requires_login: Some(false),
            }
        } else {
            let auth = self.current_auth().await;
            match auth {
                Some(auth) => {
                    let permanent_refresh_failure =
                        self.auth_manager.refresh_failure_for_auth(&auth).is_some();
                    let auth_mode = auth_mode_to_api(auth.api_auth_mode());
                    let (reported_auth_method, token_opt) =
                        if include_token && permanent_refresh_failure {
                            // Host-owned and metadata-bearing credentials are never exported.
                            (Some(auth_mode), None)
                        } else {
                            match auth.get_token() {
                                Ok(token) if !token.is_empty() => {
                                    let tok = if include_token { Some(token) } else { None };
                                    (Some(auth_mode), tok)
                                }
                                Ok(_) => (None, None),
                                Err(err) => {
                                    tracing::warn!("failed to get token for auth status: {err}");
                                    (None, None)
                                }
                            }
                        };
                    GetAuthStatusResponse {
                        auth_method: reported_auth_method,
                        auth_token: token_opt,
                        requires_login: Some(true),
                    }
                }
                None => GetAuthStatusResponse {
                    auth_method: None,
                    auth_token: None,
                    requires_login: Some(true),
                },
            }
        };

        Ok(response)
    }

    async fn get_account_response(
        &self,
        _params: GetAccountParams,
    ) -> Result<GetAccountResponse, JSONRPCErrorError> {
        let config = self.load_latest_config().await;
        let provider =
            create_model_provider(config.model_provider, Some(self.auth_manager.clone()));
        let account_state = provider.account_state().await;
        let account = account_state.account.map(Account::from);

        Ok(GetAccountResponse {
            account,
            requires_login: account_state.requires_openai_auth,
        })
    }
}

/// Whether a provider's credentials are profiles JT stores, rather than a command's token.
fn uses_profiles(info: &ModelProviderInfo) -> bool {
    info.auth.is_none()
}

/// A provider's stored credentials, in the order requests try them.
fn provider_credentials(
    profiles: &Profiles,
    info: &ModelProviderInfo,
    now: i64,
) -> Vec<ModelProviderCredential> {
    let credential_provider = info.credential_provider();
    listed_profile_order(profiles, credential_provider, now)
        .into_iter()
        .filter_map(|profile_id| {
            let credential = profiles.profiles.get(&profile_id)?;
            let state = if info.removed_message().is_some() {
                ProfileState::Unsupported
            } else {
                profile_state(profiles, &profile_id, now)
            };
            let (state, unusable_until) = match state {
                ProfileState::Unsupported => (ModelProviderCredentialState::Unsupported, None),
                ProfileState::Ready => (ModelProviderCredentialState::Ready, None),
                ProfileState::Expired => (ModelProviderCredentialState::Expired, None),
                ProfileState::CoolingDown { until } => {
                    (ModelProviderCredentialState::CoolingDown, Some(until))
                }
                ProfileState::Disabled { until } => {
                    (ModelProviderCredentialState::Disabled, Some(until))
                }
            };
            let (email, display_name) = match credential {
                ProfileCredential::ApiKey {
                    email,
                    display_name,
                    ..
                }
                | ProfileCredential::Token {
                    email,
                    display_name,
                    ..
                }
                | ProfileCredential::OAuth {
                    email,
                    display_name,
                    ..
                } => (email, display_name),
            };
            Some(ModelProviderCredential {
                profile_id,
                kind: match credential.kind() {
                    CredentialKind::ApiKey => ModelProviderCredentialKind::ApiKey,
                    CredentialKind::Token => ModelProviderCredentialKind::Token,
                    CredentialKind::OAuth => ModelProviderCredentialKind::OAuth,
                },
                label: email.clone().or_else(|| display_name.clone()),
                endpoint: connect::credential_endpoint(info, credential),
                state,
                // Milliseconds to whole seconds, rounding up so the time is never early.
                unusable_until: unusable_until.map(|until| (until + 999).div_euclid(1000)),
            })
        })
        .collect()
}
