#[cfg(test)]
use serial_test::serial;
use std::env;
use std::fmt::Debug;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::RwLock;
use tokio::sync::Semaphore;
use tracing::instrument;

use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_model_provider_info::registry::registry_provider;
use codex_protocol::auth::AuthMode;
use codex_protocol::config_types::ModelProviderAuthInfo;

use super::external_bearer::BearerTokenRefresher;
use crate::profiles::CLAUDE_SUBSCRIPTION_REMOVED;
use crate::profiles::CredentialKind;
use crate::profiles::ProfileCredential;
use crate::profiles::ProfileStore;
use crate::profiles::TokenExpiryState;
use crate::profiles::is_claude_subscription_token;
use crate::profiles::now_ms;
use crate::profiles::removed_sign_in;
use crate::profiles::resolve_token_expiry_state;
use crate::profiles::sign_in::SignInRefreshers;
use crate::profiles::sign_in::resolve_sign_in;
use codex_protocol::auth::RefreshTokenFailedError;
use codex_protocol::auth::RefreshTokenFailedReason;
use thiserror::Error;

/// The credential a request to a provider uses, with the profile it came from.
#[derive(Debug, Clone)]
pub enum CodexAuth {
    ApiKey(ApiKeyAuth),
}

impl PartialEq for CodexAuth {
    fn eq(&self, other: &Self) -> bool {
        self.api_auth_mode() == other.api_auth_mode()
    }
}

#[derive(Debug, Clone)]
pub struct ApiKeyAuth {
    api_key: String,
    profile_id: Option<String>,
    /// The kind of profile the bearer came from; a key from outside the profiles is a key.
    kind: CredentialKind,
    /// The provider's account id for a sign-in.
    account_id: Option<String>,
    /// The API the key is for, when it names one: a regional key's endpoint.
    base_url: Option<String>,
    /// An API-key profile's provider-specific values (Microsoft Foundry's endpoint and
    /// deployments).
    metadata: std::collections::BTreeMap<String, String>,
}

/// The profile metadata key a regional or plan key keeps its endpoint under.
pub const KEY_BASE_URL_METADATA: &str = "baseUrl";

const REFRESH_TOKEN_UNKNOWN_MESSAGE: &str =
    "Your access token could not be refreshed. Please log out and sign in again.";

#[derive(Debug, Error)]
pub enum RefreshTokenError {
    #[error("{0}")]
    Permanent(#[from] RefreshTokenFailedError),
    #[error(transparent)]
    Transient(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalAuthRefreshReason {
    Unauthorized,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalAuthRefreshContext {
    pub reason: ExternalAuthRefreshReason,
}

/// Pluggable auth provider used by `AuthManager` for externally managed auth flows.
///
/// Implementations own the current auth value and any source-specific refresh mechanism.
pub trait ExternalAuth: Send + Sync {
    /// Returns the provider's current auth value.
    fn resolve(&self) -> ExternalAuthFuture<'_, CodexAuth>;

    /// Refreshes auth and makes the returned value current for future `resolve()` calls.
    fn refresh(&self, context: ExternalAuthRefreshContext) -> ExternalAuthFuture<'_, CodexAuth>;

    /// Maps a provider error into the retry policy used by external-auth reload and recovery.
    fn classify_error(&self, error: std::io::Error) -> RefreshTokenError {
        RefreshTokenError::Transient(error)
    }
}

pub type ExternalAuthFuture<'a, T> = Pin<Box<dyn Future<Output = std::io::Result<T>> + Send + 'a>>;

impl From<RefreshTokenError> for std::io::Error {
    fn from(err: RefreshTokenError) -> Self {
        match err {
            RefreshTokenError::Permanent(failed) => std::io::Error::other(failed),
            RefreshTokenError::Transient(inner) => inner,
        }
    }
}

impl CodexAuth {
    /// Returns the effective backend auth mode.
    pub fn auth_mode(&self) -> AuthMode {
        match self {
            Self::ApiKey(_) => AuthMode::ApiKey,
        }
    }

    /// Returns the precise kind of credentials backing this authentication.
    pub fn api_auth_mode(&self) -> AuthMode {
        match self {
            Self::ApiKey(_) => AuthMode::ApiKey,
        }
    }

    /// Returns `None` if `auth_mode() != AuthMode::ApiKey`.
    pub fn api_key(&self) -> Option<&str> {
        match self {
            Self::ApiKey(auth) => Some(auth.api_key.as_str()),
        }
    }

    /// Returns the token string used for bearer authentication.
    pub fn get_token(&self) -> Result<String, std::io::Error> {
        match self {
            Self::ApiKey(auth) => Ok(auth.api_key.clone()),
        }
    }

    /// An API key from outside the credential profiles, such as an environment variable.
    pub fn from_api_key(api_key: &str) -> Self {
        Self::ApiKey(ApiKeyAuth {
            api_key: api_key.to_owned(),
            profile_id: None,
            kind: CredentialKind::ApiKey,
            account_id: None,
            base_url: None,
            metadata: Default::default(),
        })
    }

    /// The kind of credential the bearer is: a key, a token or a sign-in's access token.
    pub fn credential_kind(&self) -> CredentialKind {
        match self {
            Self::ApiKey(auth) => auth.kind,
        }
    }

    /// The provider's account id, for a sign-in that names one.
    pub fn account_id(&self) -> Option<&str> {
        match self {
            Self::ApiKey(auth) => auth.account_id.as_deref(),
        }
    }

    /// The API the credential is for, when it names one.
    pub fn base_url(&self) -> Option<&str> {
        match self {
            Self::ApiKey(auth) => auth.base_url.as_deref(),
        }
    }

    /// A value an API-key profile keeps for its provider.
    pub fn metadata(&self, key: &str) -> Option<&str> {
        match self {
            Self::ApiKey(auth) => auth.metadata.get(key).map(String::as_str),
        }
    }

    /// The credential profile this came from, when it came from one.
    pub fn profile_id(&self) -> Option<&str> {
        match self {
            Self::ApiKey(auth) => auth.profile_id.as_deref(),
        }
    }

    /// The request credential a stored profile gives: its key, its token while it has not
    /// expired, or its sign-in's access token (refreshed by [`AuthManager::auth_for_model`]).
    fn from_profile(profile_id: &str, credential: &ProfileCredential) -> Option<Self> {
        let (api_key, account_id, base_url) = match credential {
            ProfileCredential::ApiKey { key, metadata, .. } => (
                key.trim(),
                None,
                metadata.get(KEY_BASE_URL_METADATA).cloned(),
            ),
            ProfileCredential::Token { token, expires, .. } => {
                if matches!(
                    resolve_token_expiry_state(*expires, now_ms(), /*expiring_within_ms*/ 0),
                    TokenExpiryState::Expired | TokenExpiryState::InvalidExpires
                ) {
                    return None;
                }
                (token.trim(), None, None)
            }
            ProfileCredential::OAuth {
                access, metadata, ..
            } => (access.trim(), metadata.account_id.clone(), None),
        };
        (!api_key.is_empty()).then(|| {
            Self::ApiKey(ApiKeyAuth {
                api_key: api_key.to_string(),
                profile_id: Some(profile_id.to_string()),
                kind: credential.kind(),
                account_id,
                base_url,
                metadata: match credential {
                    ProfileCredential::ApiKey { metadata, .. } => metadata.clone(),
                    ProfileCredential::Token { .. } | ProfileCredential::OAuth { .. } => {
                        Default::default()
                    }
                },
            })
        })
    }
}

pub const OPENAI_API_KEY_ENV_VAR: &str = "OPENAI_API_KEY";
pub const CODEX_API_KEY_ENV_VAR: &str = "CODEX_API_KEY";

pub fn read_codex_api_key_from_env() -> Option<String> {
    read_non_empty_env_var(CODEX_API_KEY_ENV_VAR)
}

/// The error of a request whose only credential is a sign-in JT no longer uses.
fn removed_failure(message: String) -> RefreshTokenFailedError {
    RefreshTokenFailedError::new(RefreshTokenFailedReason::Other, message)
}

/// The first set key variable the registry names for a provider. A variable holding an
/// account token (`*_OAUTH_TOKEN`) is not an API key and is skipped.
fn provider_env_api_key(provider: &str) -> Option<String> {
    registry_provider(provider)?
        .env_vars
        .iter()
        .filter(|name| !name.ends_with("_OAUTH_TOKEN"))
        .find_map(|name| read_non_empty_env_var(name))
}

fn read_non_empty_env_var(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Internal cached auth state.
#[derive(Clone)]
struct CachedAuth {
    auth: Option<CodexAuth>,
    /// Permanent refresh failure cached for the current auth snapshot so
    /// later refresh attempts for the same credentials fail fast without network.
    permanent_refresh_failure: Option<AuthScopedRefreshFailure>,
}

#[derive(Clone)]
struct AuthScopedRefreshFailure {
    auth: CodexAuth,
    error: RefreshTokenFailedError,
}

impl Debug for CachedAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedAuth")
            .field(
                "auth_mode",
                &self.auth.as_ref().map(CodexAuth::api_auth_mode),
            )
            .field(
                "permanent_refresh_failure",
                &self
                    .permanent_refresh_failure
                    .as_ref()
                    .map(|failure| failure.error.reason),
            )
            .finish()
    }
}

enum UnauthorizedRecoveryStep {
    ExternalRefresh,
    Done,
}

// UnauthorizedRecovery is a state machine that handles an attempt to refresh the authentication when requests
// to API fail with 401 status code.
// The client calls next() every time it encounters a 401 error, one time per retry.
// For API key based authentication, we don't do anything and let the error bubble to the user.
//
// For external auth sources, UnauthorizedRecovery retries once by asking the
// configured provider to refresh and caching the returned auth through the same
// path used by other auth sources.
pub struct UnauthorizedRecovery {
    manager: Arc<AuthManager>,
    step: UnauthorizedRecoveryStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnauthorizedRecoveryStepResult {
    auth_state_changed: Option<bool>,
}

impl UnauthorizedRecoveryStepResult {
    pub fn auth_state_changed(&self) -> Option<bool> {
        self.auth_state_changed
    }
}

impl UnauthorizedRecovery {
    fn new(manager: Arc<AuthManager>) -> Self {
        let step = if manager.has_external_auth() {
            UnauthorizedRecoveryStep::ExternalRefresh
        } else {
            UnauthorizedRecoveryStep::Done
        };
        Self { manager, step }
    }

    pub fn has_next(&self) -> bool {
        self.manager.has_refreshable_external_auth()
            && !matches!(self.step, UnauthorizedRecoveryStep::Done)
    }

    pub fn unavailable_reason(&self) -> &'static str {
        if !self.manager.has_external_auth() {
            return "no_external_auth";
        }
        if matches!(self.step, UnauthorizedRecoveryStep::Done) {
            "recovery_exhausted"
        } else {
            "ready"
        }
    }

    pub fn mode_name(&self) -> &'static str {
        "external"
    }

    pub fn step_name(&self) -> &'static str {
        match self.step {
            UnauthorizedRecoveryStep::ExternalRefresh => "external_refresh",
            UnauthorizedRecoveryStep::Done => "done",
        }
    }

    pub async fn next(&mut self) -> Result<UnauthorizedRecoveryStepResult, RefreshTokenError> {
        if !self.has_next() {
            return Err(RefreshTokenError::Permanent(RefreshTokenFailedError::new(
                RefreshTokenFailedReason::Other,
                "No more recovery steps available.",
            )));
        }

        match self.step {
            UnauthorizedRecoveryStep::ExternalRefresh => {
                self.manager.refresh_token_from_authority().await?;
                self.step = UnauthorizedRecoveryStep::Done;
                return Ok(UnauthorizedRecoveryStepResult {
                    auth_state_changed: Some(true),
                });
            }
            UnauthorizedRecoveryStep::Done => {}
        }
        Ok(UnauthorizedRecoveryStepResult {
            auth_state_changed: None,
        })
    }
}

/// The credential owner every part of JT shares. Requests ask it for a provider's
/// credential, which it takes from the provider's credential profiles in the data folder
/// (read fresh for each request, so a change in the settings applies at once), else from
/// `CODEX_API_KEY` when enabled, else from the provider's key variables. A command-backed provider has its own manager holding only
/// that command's token.
pub struct AuthManager {
    codex_home: PathBuf,
    profiles: ProfileStore,
    /// The command-backed token, or the fixed credential a test installs.
    inner: RwLock<CachedAuth>,
    enable_codex_api_key_env: bool,
    refresh_lock: Semaphore,
    external_auth: RwLock<Option<Arc<dyn ExternalAuth>>>,
    /// What renews each provider's sign-ins.
    sign_in_refreshers: RwLock<SignInRefreshers>,
}

/// Configuration view required to construct a shared [`AuthManager`].
///
/// The primary implementation is `codex_core::config::Config`; this trait keeps
/// `codex-login` independent from `codex-core`.
pub trait AuthManagerConfig {
    /// Returns the data folder that holds the credential files.
    fn codex_home(&self) -> PathBuf;
}

impl Debug for AuthManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthManager")
            .field("codex_home", &self.codex_home)
            .field("inner", &self.inner)
            .field("enable_codex_api_key_env", &self.enable_codex_api_key_env)
            .field("has_external_auth", &self.has_external_auth())
            .finish_non_exhaustive()
    }
}

impl AuthManager {
    /// The data folder that holds JT's credential files.
    pub fn codex_home(&self) -> &Path {
        &self.codex_home
    }

    /// The data folder's credential profiles.
    pub fn profiles(&self) -> &ProfileStore {
        &self.profiles
    }

    /// Replaces what renews the providers' sign-ins.
    pub fn set_sign_in_refreshers(&self, refreshers: SignInRefreshers) {
        match self.sign_in_refreshers.write() {
            Ok(mut current) => *current = refreshers,
            Err(poisoned) => *poisoned.into_inner() = refreshers,
        }
    }

    fn sign_in_refreshers(&self) -> SignInRefreshers {
        match self.sign_in_refreshers.read() {
            Ok(refreshers) => refreshers.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl AuthManager {
    pub fn new(codex_home: PathBuf, enable_codex_api_key_env: bool) -> Self {
        Self::with_cached_auth(
            codex_home,
            enable_codex_api_key_env,
            /*auth*/ None,
            None,
        )
    }

    fn with_cached_auth(
        codex_home: PathBuf,
        enable_codex_api_key_env: bool,
        auth: Option<CodexAuth>,
        external_auth: Option<Arc<dyn ExternalAuth>>,
    ) -> Self {
        Self {
            profiles: ProfileStore::new(&codex_home),
            codex_home,
            inner: RwLock::new(CachedAuth {
                auth,
                permanent_refresh_failure: None,
            }),
            enable_codex_api_key_env,
            refresh_lock: Semaphore::new(/*permits*/ 1),
            external_auth: RwLock::new(external_auth),
            sign_in_refreshers: RwLock::new(crate::accounts::default_sign_in_refreshers()),
        }
    }

    /// Create an AuthManager whose OpenAI credential is `auth`, for testing only.
    pub fn from_auth_for_testing(auth: CodexAuth) -> Arc<Self> {
        Self::from_optional_auth_for_testing(Some(auth))
    }

    /// Create an AuthManager with an optional fixed credential, for testing only.
    pub(crate) fn from_optional_auth_for_testing(auth: Option<CodexAuth>) -> Arc<Self> {
        Arc::new(Self::with_cached_auth(
            PathBuf::from("non-existent"),
            /*enable_codex_api_key_env*/ false,
            auth,
            /*external_auth*/ None,
        ))
    }

    /// Create an AuthManager whose OpenAI credential is `auth`, over a data folder, for
    /// testing only.
    pub fn from_auth_for_testing_with_home(auth: CodexAuth, codex_home: PathBuf) -> Arc<Self> {
        Arc::new(Self::with_cached_auth(
            codex_home,
            /*enable_codex_api_key_env*/ false,
            Some(auth),
            /*external_auth*/ None,
        ))
    }

    pub fn external_bearer_only(config: ModelProviderAuthInfo) -> Arc<Self> {
        Arc::new(Self::with_cached_auth(
            PathBuf::from("non-existent"),
            /*enable_codex_api_key_env*/ false,
            /*auth*/ None,
            Some(Arc::new(BearerTokenRefresher::new(config))),
        ))
    }

    /// The credential a request to `provider` (a provider id whose profiles to use) takes:
    /// a command's token, else the first usable profile in the provider's order, else
    /// `CODEX_API_KEY` for OpenAI when enabled, else the first of the provider's key variables
    /// the registry names that is set. `None` when there is none.
    #[instrument(level = "trace", skip_all)]
    pub async fn auth_for(&self, provider: &str) -> Option<CodexAuth> {
        self.auth_for_model(provider, /*model*/ None).await
    }

    /// Resolves a credential while applying cooldowns only to the requested model. A sign-in
    /// that cannot be refreshed is skipped; [`Self::request_auth_for_model`] reports it.
    pub async fn auth_for_model(&self, provider: &str, model: Option<&str>) -> Option<CodexAuth> {
        match self.request_auth_for_model(provider, model).await {
            Ok(auth) => auth,
            Err(error) => {
                tracing::warn!("{error}");
                None
            }
        }
    }

    /// The credential a request takes, refreshing a sign-in that is due. A sign-in whose refresh
    /// fails is recorded against its profile and the next profile is tried; when none serves, the
    /// first refresh failure is the error, before any environment key.
    pub async fn request_auth_for_model(
        &self,
        provider: &str,
        model: Option<&str>,
    ) -> Result<Option<CodexAuth>, RefreshTokenFailedError> {
        if self.has_external_auth() {
            self.reload().await;
            return Ok(self.cached_auth());
        }
        if provider == OPENAI_PROVIDER_ID
            && let Some(auth) = self.cached_auth()
        {
            return Ok(Some(auth));
        }
        let mut refresh_failure: Option<RefreshTokenFailedError> = None;
        let mut removed = None;
        match self
            .profiles
            .order(provider, /*preferred*/ None, model.map(Some), now_ms())
        {
            Ok((order, profiles)) => {
                removed = profiles
                    .profiles
                    .values()
                    .filter(|credential| credential.provider() == provider)
                    .find_map(removed_sign_in);
                let refreshers = self.sign_in_refreshers();
                for profile_id in &order {
                    let Some(credential) = profiles.profiles.get(profile_id) else {
                        continue;
                    };
                    let credential = if matches!(credential, ProfileCredential::OAuth { .. }) {
                        match resolve_sign_in(&self.profiles, &refreshers, profile_id).await {
                            Ok(Some(credential)) => credential,
                            Ok(None) => continue,
                            Err(failure) => {
                                if let Err(error) = self.profiles.mark_failure(
                                    profile_id,
                                    failure.reason,
                                    model,
                                    now_ms(),
                                ) {
                                    tracing::warn!("failed to record a sign-in failure: {error}");
                                }
                                refresh_failure.get_or_insert(failure.error);
                                continue;
                            }
                        }
                    } else {
                        credential.clone()
                    };
                    if let Some(auth) = CodexAuth::from_profile(profile_id, &credential) {
                        return Ok(Some(auth));
                    }
                }
            }
            Err(err) => tracing::warn!("failed to read the credential profiles: {err}"),
        }
        if let Some(failure) = refresh_failure {
            return Err(failure);
        }
        match (self.outside_auth(provider), removed) {
            (Some(auth), _) if auth.api_key().is_some_and(is_claude_subscription_token) => {
                Err(removed_failure(CLAUDE_SUBSCRIPTION_REMOVED.to_string()))
            }
            (None, Some(message)) => Err(removed_failure(message)),
            (auth, _) => Ok(auth),
        }
    }

    /// [`Self::auth_for`] without reloading a command's token first.
    pub fn stored_auth_for(&self, provider: &str) -> Option<CodexAuth> {
        self.stored_auth_for_model(provider, /*model*/ None)
    }

    /// Model-scoped credential selection without refreshing command-backed auth.
    pub fn stored_auth_for_model(&self, provider: &str, model: Option<&str>) -> Option<CodexAuth> {
        if self.has_external_auth() {
            return self.cached_auth();
        }
        // A test's fixed credential stands for OpenAI's, as the one login did before profiles.
        if provider == OPENAI_PROVIDER_ID
            && let Some(auth) = self.cached_auth()
        {
            return Some(auth);
        }
        match self
            .profiles
            .order(provider, /*preferred*/ None, model.map(Some), now_ms())
        {
            Ok((order, profiles)) => {
                if let Some(auth) = order.iter().find_map(|profile_id| {
                    let credential = profiles.profiles.get(profile_id)?;
                    CodexAuth::from_profile(profile_id, credential)
                }) {
                    return Some(auth);
                }
            }
            Err(err) => tracing::warn!("failed to read the credential profiles: {err}"),
        }
        self.outside_auth(provider)
    }

    /// A key from outside the profiles: `CODEX_API_KEY` for OpenAI when enabled, else the
    /// first of the provider's key variables the registry names that is set.
    fn outside_auth(&self, provider: &str) -> Option<CodexAuth> {
        if provider == OPENAI_PROVIDER_ID
            && self.enable_codex_api_key_env
            && let Some(api_key) = read_codex_api_key_from_env()
        {
            return Some(CodexAuth::from_api_key(&api_key));
        }
        provider_env_api_key(provider).map(|api_key| CodexAuth::from_api_key(&api_key))
    }

    /// The command-backed token or the fixed test credential, without refreshing.
    fn cached_auth(&self) -> Option<CodexAuth> {
        self.inner
            .read()
            .ok()
            .and_then(|cached| cached.auth.clone())
    }

    pub fn refresh_failure_for_auth(&self, auth: &CodexAuth) -> Option<RefreshTokenFailedError> {
        self.inner.read().ok().and_then(|cached| {
            cached
                .permanent_refresh_failure
                .as_ref()
                .filter(|failure| Self::auths_equal_for_refresh(Some(auth), Some(&failure.auth)))
                .map(|failure| failure.error.clone())
        })
    }

    /// Reloads a command-backed token. Returns whether it changed.
    pub async fn reload(&self) -> bool {
        let Some(external_auth) = self.external_auth_provider() else {
            return false;
        };
        let new_auth = self.load_external_auth(external_auth.as_ref()).await;
        self.set_cached_auth(new_auth)
    }

    fn auths_equal_for_refresh(a: Option<&CodexAuth>, b: Option<&CodexAuth>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => a.api_key() == b.api_key(),
            _ => false,
        }
    }

    fn auths_equal(a: Option<&CodexAuth>, b: Option<&CodexAuth>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// Records a permanent refresh failure only if the failed refresh was
    /// attempted against the auth snapshot that is still cached.
    fn record_permanent_refresh_failure_if_unchanged(
        &self,
        attempted_auth: &CodexAuth,
        error: &RefreshTokenFailedError,
    ) {
        if let Ok(mut guard) = self.inner.write() {
            let current_auth_matches =
                Self::auths_equal_for_refresh(Some(attempted_auth), guard.auth.as_ref());
            if current_auth_matches {
                guard.permanent_refresh_failure = Some(AuthScopedRefreshFailure {
                    auth: attempted_auth.clone(),
                    error: error.clone(),
                });
            }
        }
    }

    async fn load_external_auth(&self, external_auth: &dyn ExternalAuth) -> Option<CodexAuth> {
        let cached_auth = self.cached_auth();
        if cached_auth
            .as_ref()
            .is_some_and(|auth| self.refresh_failure_for_auth(auth).is_some())
        {
            return cached_auth;
        }
        match self.resolve_external_auth(external_auth).await {
            Ok(auth) => Some(auth),
            Err(err) => {
                tracing::error!("Failed to resolve external auth: {err}");
                match err {
                    RefreshTokenError::Permanent(error) => {
                        if let Some(auth) = cached_auth.as_ref() {
                            self.record_permanent_refresh_failure_if_unchanged(auth, &error);
                        }
                        cached_auth
                    }
                    RefreshTokenError::Transient(_) => None,
                }
            }
        }
    }

    fn set_cached_auth(&self, new_auth: Option<CodexAuth>) -> bool {
        if let Ok(mut guard) = self.inner.write() {
            let previous = guard.auth.as_ref();
            let changed = !AuthManager::auths_equal(previous, new_auth.as_ref());
            let auth_changed_for_refresh =
                !Self::auths_equal_for_refresh(previous, new_auth.as_ref());
            if auth_changed_for_refresh {
                guard.permanent_refresh_failure = None;
            }
            tracing::info!("Reloaded auth, changed: {changed}");
            guard.auth = new_auth;
            changed
        } else {
            false
        }
    }

    pub async fn set_external_auth(
        &self,
        external_auth: Arc<dyn ExternalAuth>,
    ) -> Result<(), RefreshTokenError> {
        self.install_external_auth(external_auth).await
    }

    async fn install_external_auth(
        &self,
        external_auth: Arc<dyn ExternalAuth>,
    ) -> Result<(), RefreshTokenError> {
        let auth = self.resolve_external_auth(external_auth.as_ref()).await?;
        let mut external_auth_slot = self.external_auth.write().map_err(|_| {
            RefreshTokenError::Transient(std::io::Error::other("external auth lock is poisoned"))
        })?;
        *external_auth_slot = Some(external_auth);
        drop(external_auth_slot);
        if let Ok(mut guard) = self.inner.write() {
            guard.permanent_refresh_failure = None;
        }
        self.commit_external_auth(auth)
    }

    pub fn clear_external_auth(&self) {
        if let Ok(mut external_auth) = self.external_auth.write()
            && external_auth.take().is_some()
        {
            self.set_cached_auth(/*new_auth*/ None);
        }
    }

    pub fn has_external_auth(&self) -> bool {
        self.external_auth_provider().is_some()
    }

    pub fn codex_api_key_env_enabled(&self) -> bool {
        self.enable_codex_api_key_env
    }

    /// Convenience constructor returning an `Arc` wrapper.
    pub fn shared(codex_home: PathBuf, enable_codex_api_key_env: bool) -> Arc<Self> {
        Arc::new(Self::new(codex_home, enable_codex_api_key_env))
    }

    /// Builds a shared manager over a configuration's data folder.
    pub fn shared_from_config(
        config: &impl AuthManagerConfig,
        enable_codex_api_key_env: bool,
    ) -> Arc<Self> {
        Self::shared(config.codex_home(), enable_codex_api_key_env)
    }

    pub fn unauthorized_recovery(self: &Arc<Self>) -> UnauthorizedRecovery {
        UnauthorizedRecovery::new(Arc::clone(self))
    }

    fn external_auth_provider(&self) -> Option<Arc<dyn ExternalAuth>> {
        self.external_auth
            .read()
            .ok()
            .and_then(|external_auth| external_auth.clone())
    }

    fn has_refreshable_external_auth(&self) -> bool {
        self.has_external_auth()
    }

    async fn resolve_external_auth(
        &self,
        external_auth: &dyn ExternalAuth,
    ) -> Result<CodexAuth, RefreshTokenError> {
        let auth = external_auth
            .resolve()
            .await
            .map_err(|error| external_auth.classify_error(error))?;
        Ok(auth)
    }

    /// Attempt to refresh the current auth token from the authority that issued
    /// it and update the shared cache. If the token refresh fails, returns the
    /// error to the caller.
    pub async fn refresh_token_from_authority(&self) -> Result<(), RefreshTokenError> {
        let _refresh_guard = self.refresh_lock.acquire().await.map_err(|_| {
            RefreshTokenError::Permanent(RefreshTokenFailedError::new(
                RefreshTokenFailedReason::Other,
                REFRESH_TOKEN_UNKNOWN_MESSAGE.to_string(),
            ))
        })?;
        self.refresh_token_from_authority_impl().await
    }

    async fn refresh_token_from_authority_impl(&self) -> Result<(), RefreshTokenError> {
        let attempted_auth = self.cached_auth();
        if let Some(error) = attempted_auth
            .as_ref()
            .and_then(|auth| self.refresh_failure_for_auth(auth))
        {
            return Err(RefreshTokenError::Permanent(error));
        }
        let result = self
            .refresh_external_auth(ExternalAuthRefreshReason::Unauthorized)
            .await;
        if let Some(attempted_auth) = attempted_auth.as_ref()
            && let Err(RefreshTokenError::Permanent(error)) = &result
        {
            self.record_permanent_refresh_failure_if_unchanged(attempted_auth, error);
        }
        result
    }

    async fn refresh_external_auth(
        &self,
        reason: ExternalAuthRefreshReason,
    ) -> Result<(), RefreshTokenError> {
        let Some(external_auth) = self.external_auth_provider() else {
            return Err(RefreshTokenError::Transient(std::io::Error::other(
                "external auth is not configured",
            )));
        };
        let context = ExternalAuthRefreshContext { reason };

        let refreshed = external_auth
            .refresh(context)
            .await
            .map_err(|error| external_auth.classify_error(error))?;
        self.commit_external_auth(refreshed)?;
        Ok(())
    }

    fn commit_external_auth(&self, auth: CodexAuth) -> Result<(), RefreshTokenError> {
        self.set_cached_auth(Some(auth));
        Ok(())
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
