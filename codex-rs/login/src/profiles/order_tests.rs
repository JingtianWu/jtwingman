use super::*;
use crate::profiles::FailureReason;
use crate::profiles::ProfileUsageStats;
use crate::profiles::usage::mark_failure;
use pretty_assertions::assert_eq;

const NOW: EpochMs = 1_800_000_000_000;

fn api_key(provider: &str) -> ProfileCredential {
    ProfileCredential::ApiKey {
        provider: provider.to_string(),
        key: "sk-test".to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    }
}

fn token(provider: &str, expires: Option<EpochMs>) -> ProfileCredential {
    ProfileCredential::Token {
        provider: provider.to_string(),
        token: "tok".to_string(),
        expires,
        email: None,
        display_name: None,
    }
}

fn oauth(provider: &str, expires: EpochMs) -> ProfileCredential {
    ProfileCredential::OAuth {
        provider: provider.to_string(),
        access: "access".to_string(),
        refresh: "refresh".to_string(),
        expires,
        email: None,
        display_name: None,
        metadata: Box::default(),
    }
}

fn used(profiles: &mut Profiles, id: &str, last_used: EpochMs) {
    profiles.usage_stats.insert(
        id.to_string(),
        ProfileUsageStats {
            last_used: Some(last_used),
            ..ProfileUsageStats::default()
        },
    );
}

#[test]
fn sign_ins_come_before_tokens_before_keys_and_live_before_expired() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:key", api_key("p"));
    profiles.upsert("p:token", token("p", None));
    profiles.upsert("p:expired-sign-in", oauth("p", NOW - 1));
    profiles.upsert("p:sign-in", oauth("p", NOW + 60_000));
    profiles.upsert("other:key", api_key("other"));
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW),
        vec!["p:sign-in", "p:expired-sign-in", "p:token", "p:key"]
    );
}

#[test]
fn profiles_of_one_kind_go_least_recently_used_first() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:a", api_key("p"));
    profiles.upsert("p:b", api_key("p"));
    profiles.upsert("p:c", api_key("p"));
    used(&mut profiles, "p:a", NOW - 10);
    used(&mut profiles, "p:b", NOW - 30);
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW),
        vec!["p:c", "p:b", "p:a"]
    );
}

#[test]
fn the_users_order_wins_and_profiles_cooling_down_go_last() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:a", oauth("p", NOW + 60_000));
    profiles.upsert("p:b", api_key("p"));
    profiles.upsert("p:c", api_key("p"));
    profiles.set_order(
        "p",
        vec!["p:c".to_string(), "p:b".to_string(), "p:a".to_string()],
    );
    mark_failure(&mut profiles, "p:c", FailureReason::Overloaded, None, NOW);
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW + 1),
        vec!["p:b", "p:a", "p:c"]
    );
    // The preferred profile leads when it is usable.
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", Some("p:a"), None, NOW + 1),
        vec!["p:a", "p:b", "p:c"]
    );
    // Once the cooldown has expired the user's order is back.
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW + 60_000),
        vec!["p:c", "p:b", "p:a"]
    );
}

#[test]
fn an_order_naming_only_removed_profiles_falls_back_to_the_stored_ones() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:a", api_key("p"));
    profiles
        .order
        .insert("p".to_string(), vec!["p:gone".to_string()]);
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW),
        vec!["p:a"]
    );
}

#[test]
fn expired_tokens_and_empty_keys_are_not_used() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:expired", token("p", Some(NOW - 1)));
    profiles.upsert("p:live", token("p", Some(NOW + 1_000)));
    profiles.upsert(
        "p:empty",
        ProfileCredential::ApiKey {
            provider: "p".to_string(),
            key: "  ".to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    );
    assert_eq!(
        resolve_profile_order(&mut profiles, "p", None, None, NOW),
        vec!["p:live"]
    );
    assert_eq!(
        evaluate_credential_eligibility(&profiles.profiles["p:expired"], NOW).reason,
        ProfileEligibilityReason::Expired
    );
}

#[test]
fn expiry_states() {
    assert_eq!(
        resolve_token_expiry_state(None, NOW, 0),
        TokenExpiryState::Missing
    );
    assert_eq!(
        resolve_token_expiry_state(Some(0), NOW, 0),
        TokenExpiryState::InvalidExpires
    );
    assert_eq!(
        resolve_token_expiry_state(Some(NOW), NOW, 0),
        TokenExpiryState::Expired
    );
    assert_eq!(
        resolve_token_expiry_state(Some(NOW + 1_000), NOW, 5_000),
        TokenExpiryState::Expiring
    );
    assert_eq!(
        resolve_token_expiry_state(Some(NOW + 5_001), NOW, 5_000),
        TokenExpiryState::Valid
    );
}

#[test]
fn profile_states_and_the_listed_order() {
    let mut profiles = Profiles::default();
    profiles.upsert("p:sign-in", oauth("p", NOW - 1));
    profiles.upsert("p:limited", api_key("p"));
    profiles.upsert("p:billing", api_key("p"));
    profiles.upsert("p:expired", token("p", Some(NOW - 1)));
    profiles.upsert("p:one-model", api_key("p"));
    mark_failure(
        &mut profiles,
        "p:limited",
        FailureReason::RateLimit,
        None,
        NOW,
    );
    mark_failure(
        &mut profiles,
        "p:billing",
        FailureReason::Billing,
        None,
        NOW,
    );
    mark_failure(
        &mut profiles,
        "p:one-model",
        FailureReason::RateLimit,
        Some("m"),
        NOW,
    );
    let states: Vec<(String, ProfileState)> = listed_profile_order(&profiles, "p", NOW + 1)
        .into_iter()
        .map(|id| {
            let state = profile_state(&profiles, &id, NOW + 1);
            (id, state)
        })
        .collect();
    assert_eq!(
        states,
        vec![
            // A sign-in past its expiry is refreshed, and a cooldown on one model leaves the
            // others.
            ("p:sign-in".to_string(), ProfileState::Ready),
            ("p:one-model".to_string(), ProfileState::Ready),
            (
                "p:limited".to_string(),
                ProfileState::CoolingDown {
                    until: NOW + 30_000
                }
            ),
            (
                "p:billing".to_string(),
                ProfileState::Disabled {
                    until: NOW + 600_000
                }
            ),
            ("p:expired".to_string(), ProfileState::Expired),
        ]
    );
}

#[test]
fn a_removed_account_sign_in_is_skipped_for_an_api_key() {
    for provider in ["xai", "radius", "minimax-portal"] {
        let mut profiles = Profiles::default();
        profiles.upsert("sign-in", oauth(provider, NOW + 60_000));
        profiles.upsert("key", api_key(provider));
        assert_eq!(
            resolve_profile_order(&mut profiles, provider, None, None, NOW),
            vec!["key"],
            "{provider}"
        );
        assert_eq!(
            profile_state(&profiles, "sign-in", NOW),
            ProfileState::Unsupported,
            "{provider}"
        );
    }
}
