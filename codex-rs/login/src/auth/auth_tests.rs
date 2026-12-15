use super::*;
use crate::profiles::ProfileCredential;
use crate::profiles::default_profile_id;

use codex_protocol::config_types::ModelProviderAuthInfo;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use tempfile::TempDir;
use tempfile::tempdir;

fn api_key(provider: &str, key: &str) -> ProfileCredential {
    ProfileCredential::ApiKey {
        provider: provider.to_string(),
        key: key.to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    }
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn a_provider_uses_the_first_usable_profile_in_its_order() {
    let codex_home = tempdir().unwrap();
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    );
    assert!(manager.auth_for("anthropic").await.is_none());

    manager
        .profiles()
        .upsert("anthropic:work", api_key("anthropic", "sk-work"))
        .unwrap();
    manager
        .profiles()
        .upsert("anthropic:home", api_key("anthropic", " sk-home "))
        .unwrap();
    manager
        .profiles()
        .upsert(
            &default_profile_id("openai"),
            api_key("openai", "sk-openai"),
        )
        .unwrap();
    manager
        .profiles()
        .update(|profiles| {
            profiles.set_order(
                "anthropic",
                vec!["anthropic:home".to_string(), "anthropic:work".to_string()],
            );
            ((), true)
        })
        .unwrap();

    let auth = manager.auth_for("anthropic").await.expect("auth");
    assert_eq!(
        (auth.api_key(), auth.profile_id()),
        (Some("sk-home"), Some("anthropic:home"))
    );
    let auth = manager.auth_for("openai").await.expect("auth");
    assert_eq!(
        (auth.api_key(), auth.profile_id()),
        (Some("sk-openai"), Some("openai:default"))
    );
    // A change in the files applies to the next request.
    manager.profiles().remove("anthropic:home").unwrap();
    assert_eq!(
        manager
            .auth_for("anthropic")
            .await
            .and_then(|auth| auth.profile_id().map(str::to_string)),
        Some("anthropic:work".to_string())
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn codex_api_key_env_is_openais_credential_after_its_profiles() {
    let codex_home = tempdir().unwrap();
    let _api_key_guard = EnvVarGuard::set(CODEX_API_KEY_ENV_VAR, "sk-env");
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ true,
    );
    assert_eq!(
        manager
            .auth_for("openai")
            .await
            .map(|auth| auth.api_key().map(str::to_string)),
        Some(Some("sk-env".to_string()))
    );
    assert!(manager.auth_for("anthropic").await.is_none());

    manager
        .profiles()
        .upsert("openai:default", api_key("openai", "sk-stored"))
        .unwrap();
    assert_eq!(
        manager
            .auth_for("openai")
            .await
            .map(|auth| auth.api_key().map(str::to_string)),
        Some(Some("sk-stored".to_string()))
    );

    let disabled = AuthManager::new(
        codex_home.path().join("other"),
        /*enable_codex_api_key_env*/ false,
    );
    assert!(disabled.auth_for("openai").await.is_none());
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn a_providers_registry_key_variable_is_its_credential_after_its_profiles() {
    let codex_home = tempdir().unwrap();
    let _deepseek = EnvVarGuard::set("DEEPSEEK_API_KEY", " sk-deepseek-env ");
    let _oauth_token = EnvVarGuard::set("ANTHROPIC_OAUTH_TOKEN", "account-token");
    let _anthropic = EnvVarGuard::remove("ANTHROPIC_API_KEY");
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    );
    let credential = |auth: Option<CodexAuth>| {
        auth.map(|auth| {
            (
                auth.api_key().map(str::to_string),
                auth.profile_id().map(str::to_string),
            )
        })
    };
    assert_eq!(
        credential(manager.auth_for("deepseek").await),
        Some((Some("sk-deepseek-env".to_string()), None))
    );
    // An account token is not an API key.
    assert_eq!(credential(manager.auth_for("anthropic").await), None);
    let _anthropic = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-env");
    assert_eq!(
        credential(manager.auth_for("anthropic").await),
        Some((Some("sk-ant-env".to_string()), None))
    );

    manager
        .profiles()
        .upsert("deepseek:default", api_key("deepseek", "sk-stored"))
        .unwrap();
    assert_eq!(
        credential(manager.auth_for("deepseek").await),
        Some((
            Some("sk-stored".to_string()),
            Some("deepseek:default".to_string())
        ))
    );
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn provider_setup_variables_are_not_credentials() {
    let codex_home = tempdir().unwrap();
    let _keys: Vec<_> = [
        "AZURE_SPEECH_KEY",
        "AZURE_SPEECH_API_KEY",
        "SPEECH_KEY",
        "VOLCENGINE_TTS_API_KEY",
        "BYTEPLUS_SEED_SPEECH_API_KEY",
        "VOLCENGINE_TTS_TOKEN",
    ]
    .into_iter()
    .map(EnvVarGuard::remove)
    .collect();
    let _region = EnvVarGuard::set("AZURE_SPEECH_REGION", "eastus");
    let _region_alias = EnvVarGuard::set("SPEECH_REGION", "westus");
    let _app_id = EnvVarGuard::set("VOLCENGINE_TTS_APPID", "test-app");
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    );
    for provider in ["azure", "azure-speech", "volcengine-tts"] {
        assert!(manager.auth_for(provider).await.is_none(), "{provider}");
    }
}

#[tokio::test]
async fn external_bearer_only_auth_manager_uses_cached_provider_token() {
    let script = ProviderAuthScript::new(&["provider-token", "next-token"]).unwrap();
    let manager = AuthManager::external_bearer_only(script.auth_config());

    let first = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));
    let second = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));

    assert_eq!(first.as_deref(), Some("provider-token"));
    assert_eq!(second.as_deref(), Some("provider-token"));
}

#[tokio::test]
async fn external_bearer_only_auth_manager_disables_auto_refresh_when_interval_is_zero() {
    let script = ProviderAuthScript::new(&["provider-token", "next-token"]).unwrap();
    let mut auth_config = script.auth_config();
    auth_config.refresh_interval_ms = 0;
    let manager = AuthManager::external_bearer_only(auth_config);

    let first = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));
    let second = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));

    assert_eq!(first.as_deref(), Some("provider-token"));
    assert_eq!(second.as_deref(), Some("provider-token"));
}

#[tokio::test]
async fn external_bearer_only_auth_manager_returns_none_when_command_fails() {
    let script = ProviderAuthScript::new_failing().unwrap();
    let manager = AuthManager::external_bearer_only(script.auth_config());

    assert_eq!(manager.auth_for("provider").await, None);
}

#[tokio::test]
async fn unauthorized_recovery_retries_provider_command_after_initial_failure() {
    let script = ProviderAuthScript::new(&["provider-token"]).unwrap();
    std::fs::write(script.tempdir.path().join("fail-once"), "").unwrap();
    let manager = AuthManager::external_bearer_only(script.auth_config());
    let mut recovery = manager.unauthorized_recovery();

    assert_eq!(manager.auth_for("provider").await, None);
    assert_eq!(manager.cached_auth(), None);
    assert!(recovery.has_next());
    assert_eq!(recovery.unavailable_reason(), "ready");

    let result = recovery
        .next()
        .await
        .expect("external refresh should succeed");

    assert_eq!(result.auth_state_changed(), Some(true));
    assert_eq!(
        manager.cached_auth(),
        Some(CodexAuth::from_api_key("provider-token"))
    );
    assert!(!recovery.has_next());
    assert_eq!(recovery.unavailable_reason(), "recovery_exhausted");
    recovery.next().await.expect_err("recovery is bounded");
}

#[test]
fn unauthorized_recovery_without_an_external_provider_still_requires_refreshable_auth() {
    for auth in [None, Some(CodexAuth::from_api_key("static-token"))] {
        let manager = AuthManager::from_optional_auth_for_testing(auth);
        let recovery = manager.unauthorized_recovery();

        assert!(!recovery.has_next());
        assert_eq!(recovery.unavailable_reason(), "no_external_auth");
    }
}

#[tokio::test]
async fn unauthorized_recovery_uses_external_refresh_for_bearer_manager() {
    let script = ProviderAuthScript::new(&["provider-token", "refreshed-provider-token"]).unwrap();
    let mut auth_config = script.auth_config();
    auth_config.refresh_interval_ms = 0;
    let manager = AuthManager::external_bearer_only(auth_config);
    let mut recovery = manager.unauthorized_recovery();
    let initial_token = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));

    assert!(recovery.has_next());
    assert_eq!(recovery.mode_name(), "external");
    assert_eq!(recovery.step_name(), "external_refresh");

    let result = recovery
        .next()
        .await
        .expect("external refresh should succeed");

    assert_eq!(result.auth_state_changed(), Some(true));
    let refreshed_token = manager
        .auth_for("provider")
        .await
        .and_then(|auth| auth.api_key().map(str::to_string));
    assert_eq!(initial_token.as_deref(), Some("provider-token"));
    assert_eq!(refreshed_token.as_deref(), Some("refreshed-provider-token"));
}

#[derive(Clone)]
struct StaticExternalAuth(CodexAuth);

impl ExternalAuth for StaticExternalAuth {
    fn resolve(&self) -> ExternalAuthFuture<'_, CodexAuth> {
        Box::pin(async { Ok(self.0.clone()) })
    }

    fn refresh(&self, _context: ExternalAuthRefreshContext) -> ExternalAuthFuture<'_, CodexAuth> {
        Box::pin(async { Ok(self.0.clone()) })
    }
}

struct FailingExternalAuth {
    auth: CodexAuth,
    resolve_count: AtomicUsize,
}

impl ExternalAuth for FailingExternalAuth {
    fn resolve(&self) -> ExternalAuthFuture<'_, CodexAuth> {
        let resolve_count = self.resolve_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if resolve_count == 0 {
                Ok(self.auth.clone())
            } else {
                Err(std::io::Error::other("external auth failed"))
            }
        })
    }

    fn refresh(&self, _context: ExternalAuthRefreshContext) -> ExternalAuthFuture<'_, CodexAuth> {
        Box::pin(async { Err(std::io::Error::other("external auth failed")) })
    }

    fn classify_error(&self, error: std::io::Error) -> RefreshTokenError {
        RefreshTokenError::Permanent(RefreshTokenFailedError::new(
            RefreshTokenFailedReason::Other,
            error.to_string(),
        ))
    }
}

#[tokio::test]
async fn external_auth_keeps_cached_credentials_after_permanent_reload_failure() {
    let manager = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("seed"));
    let auth = CodexAuth::from_api_key("configured-token");
    let external_auth = Arc::new(FailingExternalAuth {
        auth: auth.clone(),
        resolve_count: AtomicUsize::new(0),
    });
    manager
        .set_external_auth(external_auth.clone())
        .await
        .expect("external auth should install");

    assert_eq!(external_auth.resolve_count.load(Ordering::SeqCst), 1);

    assert_eq!(manager.auth_for("provider").await, Some(auth.clone()));
    assert_eq!(external_auth.resolve_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        manager
            .refresh_failure_for_auth(&auth)
            .expect("permanent failure should be recorded")
            .to_string(),
        "external auth failed"
    );

    assert_eq!(manager.auth_for("provider").await, Some(auth));
    assert_eq!(external_auth.resolve_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn replacing_external_auth_clears_permanent_failure() {
    let manager = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("seed"));
    let auth = CodexAuth::from_api_key("external-token");
    manager
        .set_external_auth(Arc::new(FailingExternalAuth {
            auth: auth.clone(),
            resolve_count: AtomicUsize::new(0),
        }))
        .await
        .expect("external auth should install");

    assert_eq!(manager.auth_for("provider").await, Some(auth.clone()));
    assert!(manager.refresh_failure_for_auth(&auth).is_some());

    manager
        .set_external_auth(Arc::new(StaticExternalAuth(auth.clone())))
        .await
        .expect("replacement external auth should install");

    manager
        .refresh_token_from_authority()
        .await
        .expect("replacement external auth should refresh");
    assert_eq!(manager.cached_auth(), Some(auth));
}

#[tokio::test]
async fn runtime_external_auth_uses_provider_error_classification() {
    let manager = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("seed"));
    manager
        .set_external_auth(Arc::new(FailingExternalAuth {
            auth: CodexAuth::from_api_key("runtime-token"),
            resolve_count: AtomicUsize::new(0),
        }))
        .await
        .expect("runtime auth should install");

    assert!(matches!(
        manager.refresh_token_from_authority().await,
        Err(RefreshTokenError::Permanent(_))
    ));
}

struct ProviderAuthScript {
    tempdir: TempDir,
    command: String,
    args: Vec<String>,
}

impl ProviderAuthScript {
    fn new(tokens: &[&str]) -> std::io::Result<Self> {
        let tempdir = tempfile::tempdir()?;
        let token_file = tempdir.path().join("tokens.txt");
        // `cmd.exe`'s `set /p` treats LF-only input as one line, so use CRLF on Windows.
        let token_line_ending = { "\n" };
        let mut token_file_contents = String::new();
        for token in tokens {
            token_file_contents.push_str(token);
            token_file_contents.push_str(token_line_ending);
        }
        std::fs::write(&token_file, token_file_contents)?;

        #[cfg(unix)]
        let (command, args) = {
            let script_path = tempdir.path().join("print-token.sh");
            std::fs::write(
                &script_path,
                r#"#!/bin/sh
if [ -f fail-once ]; then
    rm fail-once
    exit 1
fi
first_line=$(sed -n '1p' tokens.txt)
printf '%s\n' "$first_line"
tail -n +2 tokens.txt > tokens.next
mv tokens.next tokens.txt
"#,
            )?;
            let mut permissions = std::fs::metadata(&script_path)?.permissions();
            {
                use std::os::unix::fs::PermissionsExt;
                permissions.set_mode(0o755);
            }
            std::fs::set_permissions(&script_path, permissions)?;
            ("./print-token.sh".to_string(), Vec::new())
        };

        Ok(Self {
            tempdir,
            command,
            args,
        })
    }

    fn new_failing() -> std::io::Result<Self> {
        let tempdir = tempfile::tempdir()?;

        #[cfg(unix)]
        let (command, args) = {
            let script_path = tempdir.path().join("fail.sh");
            std::fs::write(
                &script_path,
                r#"#!/bin/sh
exit 1
"#,
            )?;
            let mut permissions = std::fs::metadata(&script_path)?.permissions();
            {
                use std::os::unix::fs::PermissionsExt;
                permissions.set_mode(0o755);
            }
            std::fs::set_permissions(&script_path, permissions)?;
            ("./fail.sh".to_string(), Vec::new())
        };

        Ok(Self {
            tempdir,
            command,
            args,
        })
    }

    fn auth_config(&self) -> ModelProviderAuthInfo {
        serde_json::from_value(json!({
            "command": self.command,
            "args": self.args,
            // Process startup can be slow on loaded Windows CI workers, so leave enough slack to
            // avoid turning these auth-cache assertions into a process-launch timing test.
            "timeout_ms": 10_000,
            "refresh_interval_ms": 60000,
            "cwd": self.tempdir.path(),
        }))
        .expect("provider auth config should deserialize")
    }
}

/// Use sparingly.
/// TODO (gpeal): replace this with an injectable env var provider.
#[cfg(test)]
struct EnvVarGuard {
    key: &'static str,
    original: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl EnvVarGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let original = env::var_os(key);
        unsafe {
            env::set_var(key, value);
        }
        Self { key, original }
    }

    fn remove(key: &'static str) -> Self {
        let original = env::var_os(key);
        unsafe {
            env::remove_var(key);
        }
        Self { key, original }
    }
}

#[cfg(test)]
impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.original {
                Some(value) => env::set_var(self.key, value),
                None => env::remove_var(self.key),
            }
        }
    }
}

#[derive(Debug)]
struct FixedRefresher(Result<(), crate::profiles::sign_in::RefreshError>);

impl crate::profiles::sign_in::SignInRefresher for FixedRefresher {
    fn refresh<'a>(
        &'a self,
        _credential: &'a ProfileCredential,
    ) -> crate::profiles::sign_in::RefreshFuture<'a> {
        Box::pin(async move {
            self.0.clone()?;
            Ok(crate::profiles::sign_in::RefreshedSignIn {
                access: "access-new".to_string(),
                expires: now_ms() + 60 * 60 * 1000,
                ..Default::default()
            })
        })
    }
}

fn expired_sign_in(provider: &str) -> ProfileCredential {
    ProfileCredential::OAuth {
        provider: provider.to_string(),
        access: "access-old".to_string(),
        refresh: "refresh-old".to_string(),
        expires: now_ms() - 1,
        email: None,
        display_name: None,
        metadata: Box::new(crate::profiles::OAuthMetadata {
            account_id: Some("acct-1".to_string()),
            ..Default::default()
        }),
    }
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn a_due_sign_in_is_refreshed_and_a_failed_one_gives_way_to_the_next_profile() {
    use crate::profiles::sign_in::RefreshError;
    use crate::profiles::sign_in::SignInRefreshers;

    let codex_home = tempdir().unwrap();
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    );
    let store = manager.profiles();
    store
        .upsert("acme:me", expired_sign_in("acme"))
        .expect("upsert");

    // Refreshed: the new access token is the bearer, with the sign-in's account.
    manager.set_sign_in_refreshers(
        SignInRefreshers::default().with("acme", Arc::new(FixedRefresher(Ok(())))),
    );
    let auth = manager
        .request_auth_for_model("acme", None)
        .await
        .expect("auth")
        .expect("a credential");
    assert_eq!(
        (
            auth.api_key(),
            auth.credential_kind(),
            auth.account_id(),
            auth.profile_id()
        ),
        (
            Some("access-new"),
            crate::profiles::CredentialKind::OAuth,
            Some("acct-1"),
            Some("acme:me")
        )
    );

    // Refused, alone: the request reports it, and the profile is set aside.
    store
        .upsert("acme:me", expired_sign_in("acme"))
        .expect("upsert");
    manager.set_sign_in_refreshers(SignInRefreshers::default().with(
        "acme",
        Arc::new(FixedRefresher(Err(RefreshError::Rejected(
            "invalid_grant".to_string(),
        )))),
    ));
    let error = manager
        .request_auth_for_model("acme", None)
        .await
        .expect_err("refused");
    assert_eq!(error.reason, RefreshTokenFailedReason::Revoked);
    assert_eq!(manager.auth_for("acme").await, None);

    // With a key beside it, the key serves.
    store
        .upsert("acme:key", api_key("acme", "sk-acme"))
        .expect("upsert");
    let auth = manager
        .request_auth_for_model("acme", None)
        .await
        .expect("auth")
        .expect("a credential");
    assert_eq!(auth.api_key(), Some("sk-acme"));
}

#[tokio::test]
#[serial(codex_auth_env)]
async fn a_token_profile_is_a_bearer_until_it_expires() {
    let codex_home = tempdir().unwrap();
    let manager = AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    );
    let token = |expires: Option<i64>| ProfileCredential::Token {
        provider: "acme".to_string(),
        token: "tok-1".to_string(),
        expires,
        email: None,
        display_name: None,
    };
    manager
        .profiles()
        .upsert("acme:token", token(None))
        .expect("upsert");
    let auth = manager.auth_for("acme").await.expect("a credential");
    assert_eq!(
        (auth.api_key(), auth.credential_kind()),
        (Some("tok-1"), crate::profiles::CredentialKind::Token)
    );
    manager
        .profiles()
        .upsert("acme:token", token(Some(now_ms() - 1)))
        .expect("upsert");
    assert_eq!(manager.auth_for("acme").await, None);
}
