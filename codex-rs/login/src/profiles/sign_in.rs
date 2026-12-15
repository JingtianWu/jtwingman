//! Account sign-ins at request time: a sign-in's access token is used until five minutes before it
//! expires; then the provider's refresher renews it under a per-profile lock, so one process
//! refreshes while the others wait and read the result.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs::File;
use std::fs::OpenOptions;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::Instant;

use super::EpochMs;
use super::FailureReason;
use super::OAuthMetadata;
use super::ProfileCredential;
use super::ProfileStore;
use super::ProfileStoreError;
use super::TokenExpiryState;
use super::now_ms;
use super::resolve_token_expiry_state;
use codex_protocol::auth::RefreshTokenFailedError;
use codex_protocol::auth::RefreshTokenFailedReason;

/// How long before expiry a sign-in is refreshed.
pub const REFRESH_MARGIN_MS: EpochMs = 5 * 60 * 1000;
/// How long one refresh may take.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a process waits for another's refresh of the same profile (the lock's stale limit).
const REFRESH_LOCK_TIMEOUT: Duration = Duration::from_secs(180);
const REFRESH_LOCK_RETRY: Duration = Duration::from_millis(100);

/// What a provider's token endpoint returns for a refresh; fields it leaves out keep their
/// stored values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshedSignIn {
    pub access: String,
    pub refresh: Option<String>,
    pub expires: EpochMs,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub id_token: Option<String>,
    pub account_id: Option<String>,
}

/// Why a refresh failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    /// The provider refused the refresh token: the user has to sign in again.
    #[error("{0}")]
    Rejected(String),
    /// The refresh did not complete; a later one may.
    #[error("{0}")]
    Failed(String),
}

/// A refresh in progress.
pub type RefreshFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RefreshedSignIn, RefreshError>> + Send + 'a>>;

/// Renews one provider's sign-ins.
pub trait SignInRefresher: Send + Sync + Debug {
    fn refresh<'a>(&'a self, credential: &'a ProfileCredential) -> RefreshFuture<'a>;
}

/// The refreshers JT has, by provider id.
#[derive(Debug, Clone, Default)]
pub struct SignInRefreshers {
    by_provider: BTreeMap<String, Arc<dyn SignInRefresher>>,
}

impl SignInRefreshers {
    pub fn with(mut self, provider: &str, refresher: Arc<dyn SignInRefresher>) -> Self {
        self.by_provider.insert(provider.to_string(), refresher);
        self
    }

    pub fn get(&self, provider: &str) -> Option<&Arc<dyn SignInRefresher>> {
        self.by_provider.get(provider)
    }
}

/// A sign-in that could not be used: the reason recorded against its profile and the error the
/// request reports: a refused refresh token is permanent, other failures are not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInFailure {
    pub reason: FailureReason,
    pub error: RefreshTokenFailedError,
}

impl SignInFailure {
    fn refresh(provider: &str, error: RefreshError) -> Self {
        match error {
            RefreshError::Rejected(message) => Self {
                reason: FailureReason::AuthPermanent,
                error: RefreshTokenFailedError::new(
                    RefreshTokenFailedReason::Revoked,
                    format!("Refreshing the {provider} sign-in failed: {message}. Sign in again."),
                ),
            },
            RefreshError::Failed(message) => Self {
                reason: FailureReason::Auth,
                error: RefreshTokenFailedError::new(
                    RefreshTokenFailedReason::Other,
                    format!(
                        "Refreshing the {provider} sign-in failed: {message}. Try again or sign in again."
                    ),
                ),
            },
        }
    }

    fn no_refresher(provider: &str) -> Self {
        Self {
            reason: FailureReason::AuthPermanent,
            error: RefreshTokenFailedError::new(
                RefreshTokenFailedReason::Expired,
                format!(
                    "The {provider} sign-in has expired and JT cannot refresh it. Sign in again."
                ),
            ),
        }
    }

    fn store(provider: &str, error: ProfileStoreError) -> Self {
        Self::refresh(provider, RefreshError::Failed(error.to_string()))
    }
}

/// Whether a sign-in's access token is valid beyond the given refresh margin.
fn has_usable_access(
    credential: &ProfileCredential,
    now: EpochMs,
    refresh_margin_ms: EpochMs,
) -> bool {
    matches!(
        credential,
        ProfileCredential::OAuth { access, expires, .. }
            if !access.trim().is_empty()
                && resolve_token_expiry_state(Some(*expires), now, refresh_margin_ms)
                    == TokenExpiryState::Valid
    )
}

/// The refreshed fields merged into the stored sign-in.
fn merged(stored: &ProfileCredential, refreshed: RefreshedSignIn) -> ProfileCredential {
    let mut credential = stored.clone();
    if let ProfileCredential::OAuth {
        access,
        refresh,
        expires,
        email,
        display_name,
        metadata,
        ..
    } = &mut credential
    {
        *access = refreshed.access;
        *expires = refreshed.expires;
        if let Some(token) = refreshed.refresh.filter(|token| !token.is_empty()) {
            *refresh = token;
        }
        if refreshed.email.is_some() {
            *email = refreshed.email;
        }
        if refreshed.display_name.is_some() {
            *display_name = refreshed.display_name;
        }
        let metadata: &mut OAuthMetadata = metadata;
        if refreshed.id_token.is_some() {
            metadata.id_token = refreshed.id_token;
        }
        if refreshed.account_id.is_some() {
            metadata.account_id = refreshed.account_id;
        }
    }
    credential
}

/// One in-process queue per profile, so a process refreshes a profile once at a time.
fn profile_queue(key: String) -> Arc<Semaphore> {
    static QUEUES: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut queues = match QUEUES.lock() {
        Ok(queues) => queues,
        Err(poisoned) => poisoned.into_inner(),
    };
    queues
        .entry(key)
        .or_insert_with(|| Arc::new(Semaphore::new(/*permits*/ 1)))
        .clone()
}

fn refresh_lock_path(store: &ProfileStore, profile_id: &str) -> PathBuf {
    let name: String = profile_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    store.folder().join(format!(".refresh-{name}.lock"))
}

/// Holds the profile's refresh lock across processes.
async fn lock_refresh(path: &Path) -> Result<File, ProfileStoreError> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    let deadline = Instant::now() + REFRESH_LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(REFRESH_LOCK_RETRY).await;
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(ProfileStoreError::LockTimeout),
            Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
        }
    }
}

/// The sign-in `profile_id` with an access token good to use, refreshed first when it is due.
/// `None` when the profile is gone or is not a sign-in.
pub async fn resolve_sign_in(
    store: &ProfileStore,
    refreshers: &SignInRefreshers,
    profile_id: &str,
) -> Result<Option<ProfileCredential>, SignInFailure> {
    let provider = profile_id
        .split(':')
        .next()
        .unwrap_or(profile_id)
        .to_string();
    let profiles = store
        .load()
        .map_err(|error| SignInFailure::store(&provider, error))?;
    let Some(credential @ ProfileCredential::OAuth { .. }) = profiles.profiles.get(profile_id)
    else {
        return Ok(None);
    };
    if has_usable_access(credential, now_ms(), REFRESH_MARGIN_MS) {
        return Ok(Some(credential.clone()));
    }
    let provider = credential.provider().to_string();
    let queue = profile_queue(format!("{}\u{0}{profile_id}", store.folder().display()));
    // The queue is never closed, so a permit always comes.
    let _queued = queue.acquire().await.ok();
    let _lock = lock_refresh(&refresh_lock_path(store, profile_id))
        .await
        .map_err(|error| SignInFailure::store(&provider, error))?;
    // Another process may have refreshed while this one waited.
    let profiles = store
        .load()
        .map_err(|error| SignInFailure::store(&provider, error))?;
    let Some(attempted @ ProfileCredential::OAuth { .. }) = profiles.profiles.get(profile_id)
    else {
        return Ok(None);
    };
    if has_usable_access(attempted, now_ms(), REFRESH_MARGIN_MS) {
        return Ok(Some(attempted.clone()));
    }
    let Some(refresher) = refreshers.get(&provider) else {
        return Err(SignInFailure::no_refresher(&provider));
    };
    let result = match tokio::time::timeout(REFRESH_TIMEOUT, refresher.refresh(attempted)).await {
        Ok(result) => result,
        Err(_) => Err(RefreshError::Failed("the refresh timed out".to_string())),
    };
    let result = result.and_then(|refreshed| {
        let candidate = merged(attempted, refreshed);
        if has_usable_access(&candidate, now_ms(), /*refresh_margin_ms*/ 0) {
            Ok(candidate)
        } else {
            Err(RefreshError::Failed(
                "the refresh returned an unusable token".to_string(),
            ))
        }
    });
    let error = match result {
        Ok(candidate) => {
            let stored = store
                .update(|profiles| {
                    let current = profiles.profiles.get(profile_id);
                    // A sign-in replaced meanwhile (signed in again, removed) keeps what is there.
                    if current != Some(attempted) {
                        return (current.cloned(), false);
                    }
                    profiles.upsert(profile_id, candidate.clone());
                    (Some(candidate.clone()), true)
                })
                .map_err(|error| SignInFailure::store(&provider, error))?;
            match stored {
                Some(credential)
                    if has_usable_access(&credential, now_ms(), /*refresh_margin_ms*/ 0) =>
                {
                    return Ok(Some(credential));
                }
                Some(_) => RefreshError::Failed("the refreshed token expires at once".to_string()),
                None => return Ok(None),
            }
        }
        Err(error) => error,
    };
    // A sign-in renewed or replaced meanwhile still serves the request.
    if let Ok(profiles) = store.load()
        && let Some(current) = profiles.profiles.get(profile_id)
        && current != attempted
        && has_usable_access(current, now_ms(), REFRESH_MARGIN_MS)
    {
        return Ok(Some(current.clone()));
    }
    Err(SignInFailure::refresh(&provider, error))
}

#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod tests;
