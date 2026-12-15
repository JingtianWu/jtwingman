use super::*;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::profiles::FailureReason;
use codex_login::profiles::ProfileCredential;
use codex_model_provider::ModelProvider;
use codex_model_provider::ModelProviderFuture;
use codex_model_provider::ProviderAccountState;
use codex_models_manager::manager::SharedModelsManager;
use codex_protocol::error::CodexErr;
use codex_protocol::error::UnexpectedResponseError;
use codex_protocol::openai_models::ModelsResponse;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

/// A local stand-in for an account endpoint rejecting a stored credential during setup.
#[derive(Debug)]
struct RejectedAccountProvider(SharedModelProvider);

impl ModelProvider for RejectedAccountProvider {
    fn info(&self) -> &ModelProviderInfo {
        self.0.info()
    }

    fn auth_manager(&self) -> Option<Arc<AuthManager>> {
        self.0.auth_manager()
    }

    fn auth(&self) -> ModelProviderFuture<'_, Option<CodexAuth>> {
        self.0.auth()
    }

    fn account_state(&self) -> ModelProviderFuture<'_, ProviderAccountState> {
        self.0.account_state()
    }

    fn models_manager(
        &self,
        cache_path: PathBuf,
        catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        self.0.models_manager(cache_path, catalog)
    }

    fn api_provider_for_auth<'a>(
        &'a self,
        _auth: Option<&'a CodexAuth>,
        _model: Option<&'a ModelInfo>,
    ) -> ModelProviderFuture<'a, codex_protocol::error::Result<codex_api::Provider>> {
        Box::pin(async {
            Err(CodexErr::UnexpectedStatus(UnexpectedResponseError {
                status: http::StatusCode::UNAUTHORIZED,
                body: "Bad credentials".to_string(),
                user_message: None,
                url: None,
                cf_ray: None,
                request_id: None,
                identity_authorization_error: None,
                identity_error_code: None,
            }))
        })
    }
}

#[tokio::test]
async fn account_rejection_cools_down_the_credential_used_for_each_api() {
    for api in [
        "openai-responses",
        "anthropic-messages",
        "openai-completions",
        "ollama",
    ] {
        let home = tempfile::tempdir().unwrap();
        let manager = Arc::new(AuthManager::new(
            home.path().to_path_buf(),
            /*enable_codex_api_key_env*/ false,
        ));
        for id in ["opencode:a", "opencode:b"] {
            manager
                .profiles()
                .upsert(
                    id,
                    ProfileCredential::Token {
                        provider: "opencode".to_string(),
                        token: id.to_string(),
                        expires: None,
                        email: None,
                        display_name: None,
                    },
                )
                .unwrap();
        }
        let info =
            codex_model_provider_info::built_in_model_providers(/*openai_base_url*/ None)
                .remove("opencode")
                .unwrap();
        let provider = codex_model_provider::create_model_provider(info, Some(manager.clone()));
        let mut client = test_model_client(SessionSource::Cli);
        Arc::get_mut(&mut client.state).unwrap().provider =
            Arc::new(RejectedAccountProvider(provider));
        let mut session = client.new_session();
        let mut model = test_model_info();
        model.wire_api = Some(api.to_string());
        let metadata = test_responses_metadata_for_client(
            &client,
            Some("turn"),
            "window".to_string(),
            /*parent_thread_id*/ None,
            TestCodexResponsesRequestKind::Turn,
        );
        let result = session
            .stream(
                &Prompt::default(),
                &model,
                &test_session_telemetry(),
                /*effort*/ None,
                codex_protocol::config_types::ReasoningSummary::Auto,
                /*service_tier*/ None,
                &metadata,
                &codex_rollout_trace::InferenceTraceContext::disabled(),
            )
            .await;
        let error = result.err().expect("account rejected the credential");
        assert!(
            session.rotate_credential_after_failure(&error, &model.slug),
            "{api}"
        );
        let profiles = manager.profiles().load().unwrap();
        assert_eq!(
            profiles.usage_stats["opencode:a"].cooldown_reason,
            Some(FailureReason::Auth)
        );
        assert_eq!(
            manager
                .stored_auth_for_model("opencode", Some(&model.slug))
                .unwrap()
                .profile_id(),
            Some("opencode:b")
        );
    }
}
