//! Which of a provider's profiles a request uses, in which order.

use super::EpochMs;
use super::ProfileCredential;
use super::Profiles;
use super::removed::removed_sign_in;
use super::usage::clear_expired_cooldowns;
use super::usage::is_profile_in_cooldown;
use super::usage::resolve_profile_unusable_until;

/// A token's expiry as of now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenExpiryState {
    Missing,
    Valid,
    Expiring,
    Expired,
    InvalidExpires,
}

/// Classifies a token expiry; `expiring_within_ms` marks a token that is still valid but
/// close to its end.
pub fn resolve_token_expiry_state(
    expires: Option<EpochMs>,
    now: EpochMs,
    expiring_within_ms: EpochMs,
) -> TokenExpiryState {
    let Some(expires) = expires else {
        return TokenExpiryState::Missing;
    };
    if expires <= 0 {
        return TokenExpiryState::InvalidExpires;
    }
    let remaining = expires - now;
    if remaining <= 0 {
        TokenExpiryState::Expired
    } else if expiring_within_ms > 0 && remaining <= expiring_within_ms {
        TokenExpiryState::Expiring
    } else {
        TokenExpiryState::Valid
    }
}

/// Why a profile can or cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileEligibilityReason {
    Ok,
    ProfileMissing,
    ProviderMismatch,
    MissingCredential,
    InvalidExpires,
    Expired,
    /// A sign-in JT no longer uses.
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileEligibility {
    pub eligible: bool,
    pub reason: ProfileEligibilityReason,
}

impl ProfileEligibility {
    fn ok() -> Self {
        Self {
            eligible: true,
            reason: ProfileEligibilityReason::Ok,
        }
    }

    fn not(reason: ProfileEligibilityReason) -> Self {
        Self {
            eligible: false,
            reason,
        }
    }
}

/// Whether a stored credential can be used: it must not be a sign-in JT no longer uses, a key or
/// token must be present, a token must not have expired, and a sign-in must hold an access or a refresh token (an expired access
/// token is refreshed before use).
pub fn evaluate_credential_eligibility(
    credential: &ProfileCredential,
    now: EpochMs,
) -> ProfileEligibility {
    if removed_sign_in(credential).is_some() {
        return ProfileEligibility::not(ProfileEligibilityReason::Removed);
    }
    match credential {
        ProfileCredential::ApiKey { key, .. } => {
            if key.trim().is_empty() {
                ProfileEligibility::not(ProfileEligibilityReason::MissingCredential)
            } else {
                ProfileEligibility::ok()
            }
        }
        ProfileCredential::Token { token, expires, .. } => {
            if token.trim().is_empty() {
                return ProfileEligibility::not(ProfileEligibilityReason::MissingCredential);
            }
            match resolve_token_expiry_state(*expires, now, 0) {
                TokenExpiryState::InvalidExpires => {
                    ProfileEligibility::not(ProfileEligibilityReason::InvalidExpires)
                }
                TokenExpiryState::Expired => {
                    ProfileEligibility::not(ProfileEligibilityReason::Expired)
                }
                _ => ProfileEligibility::ok(),
            }
        }
        ProfileCredential::OAuth {
            access, refresh, ..
        } => {
            if access.trim().is_empty() && refresh.trim().is_empty() {
                ProfileEligibility::not(ProfileEligibilityReason::MissingCredential)
            } else {
                ProfileEligibility::ok()
            }
        }
    }
}

fn profile_eligibility(
    profiles: &Profiles,
    provider: &str,
    profile_id: &str,
    now: EpochMs,
) -> ProfileEligibility {
    let Some(credential) = profiles.profiles.get(profile_id) else {
        return ProfileEligibility::not(ProfileEligibilityReason::ProfileMissing);
    };
    if credential.provider() != provider {
        return ProfileEligibility::not(ProfileEligibilityReason::ProviderMismatch);
    }
    evaluate_credential_eligibility(credential, now)
}

/// The order in which a request tries a provider's usable profiles. The user's order wins;
/// without one, sign-ins come before tokens before API keys, live ones before expired ones,
/// least recently used first, so healthy profiles share the load. Profiles cooling down
/// follow, soonest available first. `preferred` leads when it is usable. Expired cooldowns
/// are cleared on the way, so their profiles can be tried again.
pub fn resolve_profile_order(
    profiles: &mut Profiles,
    provider: &str,
    preferred: Option<&str>,
    for_model: Option<Option<&str>>,
    now: EpochMs,
) -> Vec<String> {
    clear_expired_cooldowns(profiles, now);
    let explicit = profiles.order.get(provider).cloned();
    let stored = profiles.provider_profile_ids(provider);
    let base = explicit.clone().unwrap_or_else(|| stored.clone());
    let is_valid = |id: &String| profile_eligibility(profiles, provider, id, now).eligible;
    let mut filtered: Vec<String> = base.iter().filter(|id| is_valid(id)).cloned().collect();
    // An order whose profiles are all gone falls back to the provider's stored profiles.
    let mut repaired = false;
    if filtered.is_empty()
        && explicit.is_some()
        && base.iter().all(|id| !profiles.profiles.contains_key(id))
    {
        filtered = stored.iter().filter(|id| is_valid(id)).cloned().collect();
        repaired = true;
    }
    let mut seen = std::collections::BTreeSet::new();
    filtered.retain(|id| seen.insert(id.clone()));

    let mut available = Vec::new();
    let mut cooling = Vec::new();
    for id in filtered {
        if is_profile_in_cooldown(profiles, &id, now, for_model) {
            let until = profiles
                .usage_stats
                .get(&id)
                .and_then(|stats| resolve_profile_unusable_until(stats, for_model))
                .unwrap_or(now);
            cooling.push((id, until));
        } else {
            available.push(id);
        }
    }
    let mut ordered = if explicit.as_ref().is_some_and(|order| !order.is_empty()) && !repaired {
        available
    } else {
        order_by_kind(available, profiles, now)
    };
    cooling.sort_by_key(|(_, until)| *until);
    ordered.extend(cooling.into_iter().map(|(id, _)| id));
    if let Some(preferred) = preferred
        && let Some(index) = ordered.iter().position(|id| id == preferred)
    {
        let id = ordered.remove(index);
        ordered.insert(0, id);
    }
    ordered
}

/// A stored profile's state for a choice that covers every model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileState {
    Ready,
    /// Skipped until `until` after a failure.
    CoolingDown {
        until: EpochMs,
    },
    /// Skipped until `until` after a billing or permanent sign-in failure.
    Disabled {
        until: EpochMs,
    },
    /// A token past its expiry. A sign-in past its expiry is refreshed, so it stays ready.
    Expired,
    /// A sign-in JT no longer uses.
    Unsupported,
}

/// The state of a stored profile.
pub fn profile_state(profiles: &Profiles, profile_id: &str, now: EpochMs) -> ProfileState {
    if profiles
        .profiles
        .get(profile_id)
        .is_some_and(|credential| removed_sign_in(credential).is_some())
    {
        return ProfileState::Unsupported;
    }
    if let Some(stats) = profiles.usage_stats.get(profile_id)
        && is_profile_in_cooldown(profiles, profile_id, now, Some(None))
    {
        let until = resolve_profile_unusable_until(stats, Some(None)).unwrap_or(now);
        return if stats.disabled_until.is_some_and(|disabled| now < disabled) {
            ProfileState::Disabled { until }
        } else {
            ProfileState::CoolingDown { until }
        };
    }
    match profiles.profiles.get(profile_id) {
        Some(ProfileCredential::Token { expires, .. })
            if matches!(
                resolve_token_expiry_state(*expires, now, 0),
                TokenExpiryState::Expired | TokenExpiryState::InvalidExpires
            ) =>
        {
            ProfileState::Expired
        }
        _ => ProfileState::Ready,
    }
}

/// Every stored profile of a provider, in the order requests try them for a choice that
/// covers every model, followed by those requests skip, in stored order.
pub fn listed_profile_order(profiles: &Profiles, provider: &str, now: EpochMs) -> Vec<String> {
    let mut ordered = resolve_profile_order(&mut profiles.clone(), provider, None, Some(None), now);
    for id in profiles.provider_profile_ids(provider) {
        if !ordered.contains(&id) {
            ordered.push(id);
        }
    }
    ordered
}

fn order_by_kind(ids: Vec<String>, profiles: &Profiles, now: EpochMs) -> Vec<String> {
    let mut scored: Vec<(u8, u8, EpochMs, String)> = ids
        .into_iter()
        .map(|id| {
            let credential = profiles.profiles.get(&id);
            let kind_score = match credential {
                Some(ProfileCredential::OAuth { .. }) => 0,
                Some(ProfileCredential::Token { .. }) => 1,
                Some(ProfileCredential::ApiKey { .. }) => 2,
                None => 3,
            };
            // An expired sign-in stays usable through a refresh, but a live one goes first so
            // a stale one's one-time refresh token is not spent while a live peer exists.
            let expiry_score = match credential {
                Some(ProfileCredential::OAuth { expires, .. })
                    if resolve_token_expiry_state(Some(*expires), now, 0)
                        == TokenExpiryState::Expired =>
                {
                    1
                }
                _ => 0,
            };
            let last_used = profiles
                .usage_stats
                .get(&id)
                .and_then(|stats| stats.last_used)
                .unwrap_or(0);
            (kind_score, expiry_score, last_used, id)
        })
        .collect();
    // Stable, so ties keep their stored order.
    scored.sort_by_key(|(kind, expiry, last_used, _)| (*kind, *expiry, *last_used));
    scored.into_iter().map(|(_, _, _, id)| id).collect()
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
