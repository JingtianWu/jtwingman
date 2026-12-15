use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use pretty_assertions::assert_eq;

use super::*;

const HOUR_MS: EpochMs = 60 * 60 * 1000;

fn sign_in(access: &str, refresh: &str, expires: EpochMs) -> ProfileCredential {
    ProfileCredential::OAuth {
        provider: "acme".to_string(),
        access: access.to_string(),
        refresh: refresh.to_string(),
        expires,
        email: Some("me@example.com".to_string()),
        display_name: None,
        metadata: Box::new(OAuthMetadata {
            account_id: Some("acct-1".to_string()),
            ..OAuthMetadata::default()
        }),
    }
}

/// Renews with a numbered token, or fails as told; counts its calls.
#[derive(Debug)]
struct CountingRefresher {
    calls: AtomicUsize,
    outcome: Result<(), RefreshError>,
    /// Written to the store during the refresh, as another process would.
    meanwhile: Option<(ProfileStore, ProfileCredential)>,
}

impl CountingRefresher {
    fn new(outcome: Result<(), RefreshError>) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            outcome,
            meanwhile: None,
        })
    }
}

impl SignInRefresher for CountingRefresher {
    fn refresh<'a>(&'a self, credential: &'a ProfileCredential) -> RefreshFuture<'a> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let ProfileCredential::OAuth { refresh, .. } = credential else {
                panic!("a sign-in");
            };
            assert_eq!(refresh, "refresh-0");
            // Concurrent callers wait on the profile's queue while this one works.
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Some((store, replacement)) = &self.meanwhile {
                store
                    .upsert("acme:me", replacement.clone())
                    .expect("upsert");
            }
            self.outcome.clone()?;
            Ok(RefreshedSignIn {
                access: format!("access-{call}"),
                refresh: Some(format!("refresh-{call}")),
                expires: now_ms() + HOUR_MS,
                account_id: Some("acct-2".to_string()),
                ..RefreshedSignIn::default()
            })
        })
    }
}

fn refreshers(refresher: Arc<CountingRefresher>) -> SignInRefreshers {
    SignInRefreshers::default().with("acme", refresher)
}

#[tokio::test]
async fn a_fresh_sign_in_is_used_as_it_is() {
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let fresh = sign_in("access-0", "refresh-0", now_ms() + HOUR_MS);
    store.upsert("acme:me", fresh.clone()).expect("upsert");
    let refresher = CountingRefresher::new(Ok(()));
    let resolved = resolve_sign_in(&store, &refreshers(refresher.clone()), "acme:me")
        .await
        .expect("resolve");
    assert_eq!(resolved, Some(fresh));
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_sign_in_due_is_refreshed_once_for_concurrent_requests() {
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    // Within the refresh margin, so due although not yet expired.
    store
        .upsert(
            "acme:me",
            sign_in("access-0", "refresh-0", now_ms() + 60 * 1000),
        )
        .expect("upsert");
    let refresher = CountingRefresher::new(Ok(()));
    let refreshers = refreshers(refresher.clone());
    let (first, second) = tokio::join!(
        resolve_sign_in(&store, &refreshers, "acme:me"),
        resolve_sign_in(&store, &refreshers, "acme:me"),
    );
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 1);
    let first = first.expect("first").expect("a sign-in");
    assert_eq!(first, second.expect("second").expect("a sign-in"));
    let ProfileCredential::OAuth {
        access,
        refresh,
        email,
        metadata,
        ..
    } = store.load().expect("load").profiles["acme:me"].clone()
    else {
        panic!("a sign-in");
    };
    assert_eq!(
        (
            access.as_str(),
            refresh.as_str(),
            email.as_deref(),
            metadata.account_id.as_deref()
        ),
        (
            "access-1",
            "refresh-1",
            Some("me@example.com"),
            Some("acct-2")
        )
    );
}

#[tokio::test]
async fn a_refused_refresh_asks_to_sign_in_again() {
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let expired = sign_in("access-0", "refresh-0", now_ms() - 1);
    store.upsert("acme:me", expired.clone()).expect("upsert");
    let refresher =
        CountingRefresher::new(Err(RefreshError::Rejected("invalid_grant".to_string())));
    let failure = resolve_sign_in(&store, &refreshers(refresher), "acme:me")
        .await
        .expect_err("refused");
    assert_eq!(
        failure,
        SignInFailure {
            reason: FailureReason::AuthPermanent,
            error: RefreshTokenFailedError::new(
                RefreshTokenFailedReason::Revoked,
                "Refreshing the acme sign-in failed: invalid_grant. Sign in again."
            ),
        }
    );
    assert_eq!(store.load().expect("load").profiles["acme:me"], expired);

    let transient = CountingRefresher::new(Err(RefreshError::Failed("timed out".to_string())));
    let failure = resolve_sign_in(&store, &refreshers(transient), "acme:me")
        .await
        .expect_err("failed");
    assert_eq!(failure.reason, FailureReason::Auth);
}

#[tokio::test]
async fn a_sign_in_renewed_elsewhere_during_a_failed_refresh_still_serves() {
    for (access, refresh) in [("access-other", "refresh-other"), ("access-0", "refresh-0")] {
        let folder = tempfile::tempdir().expect("folder");
        let store = ProfileStore::new(folder.path());
        store
            .upsert("acme:me", sign_in("access-0", "refresh-0", now_ms() - 1))
            .expect("upsert");
        // Providers may keep both tokens while extending their expiry.
        let renewed = sign_in(access, refresh, now_ms() + HOUR_MS);
        let refresher = Arc::new(CountingRefresher {
            calls: AtomicUsize::new(0),
            outcome: Err(RefreshError::Rejected("refresh_token_reused".to_string())),
            meanwhile: Some((store.clone(), renewed.clone())),
        });
        let resolved = resolve_sign_in(&store, &refreshers(refresher), "acme:me")
            .await
            .expect("resolve");
        assert_eq!(resolved, Some(renewed));
    }
}

#[tokio::test]
async fn a_refresh_does_not_overwrite_a_new_sign_in() {
    for refresh in ["refresh-new", "refresh-0"] {
        let folder = tempfile::tempdir().expect("folder");
        let store = ProfileStore::new(folder.path());
        store
            .upsert("acme:me", sign_in("access-0", "refresh-0", now_ms() - 1))
            .expect("upsert");
        // A new access token does not imply that the provider rotated the refresh token.
        let signed_in_again = sign_in("access-new", refresh, now_ms() + HOUR_MS);
        let refresher = Arc::new(CountingRefresher {
            calls: AtomicUsize::new(0),
            outcome: Ok(()),
            meanwhile: Some((store.clone(), signed_in_again.clone())),
        });
        let resolved = resolve_sign_in(&store, &refreshers(refresher), "acme:me")
            .await
            .expect("resolve");
        assert_eq!(resolved, Some(signed_in_again.clone()));
        assert_eq!(
            store.load().expect("load").profiles["acme:me"],
            signed_in_again
        );
    }
}

#[tokio::test]
async fn a_provider_without_a_refresher_asks_to_sign_in_again() {
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    store
        .upsert("acme:me", sign_in("access-0", "refresh-0", now_ms() - 1))
        .expect("upsert");
    let failure = resolve_sign_in(&store, &SignInRefreshers::default(), "acme:me")
        .await
        .expect_err("no refresher");
    assert_eq!(
        (failure.reason, failure.error.reason),
        (
            FailureReason::AuthPermanent,
            RefreshTokenFailedReason::Expired
        )
    );
    assert_eq!(
        resolve_sign_in(&store, &SignInRefreshers::default(), "acme:other")
            .await
            .expect("missing"),
        None
    );
}

#[derive(Debug)]
struct ReturnedSignIn(RefreshedSignIn);

impl SignInRefresher for ReturnedSignIn {
    fn refresh<'a>(&'a self, _credential: &'a ProfileCredential) -> RefreshFuture<'a> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}

#[tokio::test]
async fn a_short_lived_refresh_serves_the_current_request() {
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    store
        .upsert("acme:me", sign_in("access-0", "refresh-0", now_ms() - 1))
        .expect("upsert");
    let expires = now_ms() + 60 * 1000;
    let refreshers = SignInRefreshers::default().with(
        "acme",
        Arc::new(ReturnedSignIn(RefreshedSignIn {
            access: "access-short".to_string(),
            expires,
            ..RefreshedSignIn::default()
        })),
    );
    let expected = sign_in("access-short", "refresh-0", expires);
    assert_eq!(
        resolve_sign_in(&store, &refreshers, "acme:me").await,
        Ok(Some(expected.clone()))
    );
    assert_eq!(store.load().expect("load").profiles["acme:me"], expected);
}

#[tokio::test]
async fn an_unusable_refresh_does_not_replace_stored_credentials() {
    for (access, expires) in [("", now_ms() + HOUR_MS), ("access-new", now_ms() - 1)] {
        let folder = tempfile::tempdir().expect("folder");
        let store = ProfileStore::new(folder.path());
        let original = sign_in("access-0", "refresh-0", now_ms() - 1);
        store.upsert("acme:me", original.clone()).expect("upsert");
        let refreshers = SignInRefreshers::default().with(
            "acme",
            Arc::new(ReturnedSignIn(RefreshedSignIn {
                access: access.to_string(),
                refresh: Some("refresh-new".to_string()),
                expires,
                ..RefreshedSignIn::default()
            })),
        );
        let failure = resolve_sign_in(&store, &refreshers, "acme:me")
            .await
            .expect_err("unusable refresh");
        assert_eq!(failure.reason, FailureReason::Auth);
        assert_eq!(store.load().expect("load").profiles["acme:me"], original);
    }
}
