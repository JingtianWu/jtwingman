//! Profile health: failures cool a profile down or disable it for a while, and success clears
//! its record.

use super::EpochMs;
use super::FailureReason;
use super::ProfileUsageStats;
use super::Profiles;
use std::collections::BTreeMap;

/// Highest priority first, when naming why every profile is unavailable.
const FAILURE_REASON_PRIORITY: [FailureReason; 13] = [
    FailureReason::AuthPermanent,
    FailureReason::Auth,
    FailureReason::SessionExpired,
    FailureReason::Billing,
    FailureReason::Format,
    FailureReason::ModelNotFound,
    FailureReason::Overloaded,
    FailureReason::Timeout,
    FailureReason::RateLimit,
    FailureReason::EmptyResponse,
    FailureReason::NoErrorDetails,
    FailureReason::Unclassified,
    FailureReason::Unknown,
];

const FAILURE_WINDOW_MS: EpochMs = 24 * 60 * 60 * 1000;
// Without a provider reset, failed probes after rate limits back off up to one day.
const RATE_LIMIT_BACKOFF_BASE_MS: EpochMs = 30_000;
const RATE_LIMIT_BACKOFF_MAX_MS: EpochMs = 24 * 60 * 60 * 1000;
// Billing disables start short so a key can be retried soon after a recharge.
const BILLING_BACKOFF_BASE_MS: EpochMs = 10 * 60 * 1000;
const BILLING_BACKOFF_MAX_MS: EpochMs = 24 * 60 * 60 * 1000;
// Some providers return auth-looking errors during incidents, so these recover quickly.
const AUTH_PERMANENT_BACKOFF_BASE_MS: EpochMs = 10 * 60 * 1000;
const AUTH_PERMANENT_BACKOFF_MAX_MS: EpochMs = 60 * 60 * 1000;

/// Providers that manage rate limits and failover across keys themselves.
fn cooldown_bypassed_for_provider(provider: Option<&str>) -> bool {
    matches!(provider, Some("openrouter" | "kilocode"))
}

/// Failures that cool down only the failing model, so other models of the same profile can
/// still be tried; the rest cool down the whole profile.
fn is_model_scoped(reason: Option<FailureReason>) -> bool {
    matches!(
        reason,
        Some(FailureReason::RateLimit | FailureReason::Timeout | FailureReason::ModelNotFound)
    )
}

/// The transient-failure cooldown for an error count.
fn cooldown_ms(error_count: u32) -> EpochMs {
    match error_count.max(1) {
        1 => 30_000,
        2 => 60_000,
        _ => 5 * 60_000,
    }
}

fn capped_exponential_backoff_ms(count: u32, base_ms: EpochMs, max_ms: EpochMs) -> EpochMs {
    let base_ms = base_ms.max(1);
    let max_ms = max_ms.max(base_ms);
    let max_exponent = ((max_ms as f64) / (base_ms as f64)).log2().ceil().max(0.0) as u32;
    let exponent = count.max(1).saturating_sub(1).min(max_exponent);
    base_ms.saturating_mul(1_i64 << exponent).min(max_ms)
}

/// The latest active window that makes a profile unusable. With `for_model` given as
/// `Some(None)` the caller asks for every model, so a model-scoped cooldown does not count.
pub fn resolve_profile_unusable_until(
    stats: &ProfileUsageStats,
    for_model: Option<Option<&str>>,
) -> Option<EpochMs> {
    let cooldown_until = if for_model == Some(None)
        && is_model_scoped(stats.cooldown_reason)
        && stats.cooldown_model.is_some()
    {
        None
    } else {
        stats.cooldown_until
    };
    [cooldown_until, stats.disabled_until]
        .into_iter()
        .flatten()
        .filter(|until| *until > 0)
        .max()
}

fn is_active_window(until: Option<EpochMs>, now: EpochMs) -> bool {
    until.is_some_and(|until| until > 0 && now < until)
}

/// `for_model`: none when the model is not known, `Some(None)` for every model.
fn cooldown_scoped_to_different_model(
    stats: &ProfileUsageStats,
    for_model: Option<Option<&str>>,
) -> bool {
    let Some(for_model) = for_model else {
        return false;
    };
    is_model_scoped(stats.cooldown_reason)
        && stats
            .cooldown_model
            .as_deref()
            .is_some_and(|model| for_model.is_none_or(|for_model| for_model != model))
}

/// Whether a profile is cooling down or disabled for a request. `for_model` is none when the
/// model is not known and `Some(None)` for a choice that covers every model, which a
/// cooldown scoped to one model does not stop.
pub fn is_profile_in_cooldown(
    profiles: &Profiles,
    profile_id: &str,
    now: EpochMs,
    for_model: Option<Option<&str>>,
) -> bool {
    let provider = profiles
        .profiles
        .get(profile_id)
        .map(super::ProfileCredential::provider);
    if cooldown_bypassed_for_provider(provider) {
        return false;
    }
    let Some(stats) = profiles.usage_stats.get(profile_id) else {
        return false;
    };
    // A model-scoped cooldown on another model does not stop this one; a disable still does.
    if cooldown_scoped_to_different_model(stats, for_model)
        && !is_active_window(stats.disabled_until, now)
    {
        return false;
    }
    resolve_profile_unusable_until(stats, for_model).is_some_and(|until| now < until)
}

/// Clears every expired window; when nothing is left active, the error counts start again,
/// keeping only the rate-limit count, which success alone clears. Returns whether anything
/// changed.
pub fn clear_expired_cooldowns(profiles: &mut Profiles, now: EpochMs) -> bool {
    let expired = |until: Option<EpochMs>| until.is_some_and(|until| until > 0 && now >= until);
    let mut mutated = false;
    for stats in profiles.usage_stats.values_mut() {
        let mut changed = false;
        if expired(stats.cooldown_until) {
            stats.cooldown_until = None;
            stats.cooldown_reason = None;
            stats.cooldown_model = None;
            changed = true;
        }
        if expired(stats.disabled_until) {
            stats.disabled_until = None;
            stats.disabled_reason = None;
            changed = true;
        }
        if changed && resolve_profile_unusable_until(stats, None).is_none() {
            stats.error_count = Some(0);
            let rate_limit = stats.failure_counts.get(&FailureReason::RateLimit).copied();
            stats.failure_counts = rate_limit
                .map(|count| BTreeMap::from([(FailureReason::RateLimit, count)]))
                .unwrap_or_default();
        }
        mutated |= changed;
    }
    mutated
}

fn keep_active_window_or(existing: Option<EpochMs>, now: EpochMs, recomputed: EpochMs) -> EpochMs {
    match existing {
        Some(until) if until > now => until,
        _ => recomputed,
    }
}

/// A profile's record after a failure: the failure is counted and the profile cools down
/// (or, for billing and permanent auth failures, is disabled) for a window that grows with
/// repeated failures. An active window is never extended by retries within it.
pub fn compute_next_usage_stats(
    existing: &ProfileUsageStats,
    now: EpochMs,
    reason: FailureReason,
    model: Option<&str>,
) -> ProfileUsageStats {
    let window_expired = existing
        .last_failure_at
        .is_some_and(|at| at > 0 && now - at > FAILURE_WINDOW_MS);
    // Stale counts from an expired cooldown must not escalate the next window.
    let previous_cooldown_expired =
        resolve_profile_unusable_until(existing, None).is_some_and(|until| now >= until);
    let reset = window_expired || previous_cooldown_expired;
    let next_error_count = if reset {
        1
    } else {
        existing.error_count.unwrap_or(0) + 1
    };
    let mut failure_counts = if reset {
        existing
            .failure_counts
            .get(&FailureReason::RateLimit)
            .map(|count| BTreeMap::from([(FailureReason::RateLimit, *count)]))
            .unwrap_or_default()
    } else {
        existing.failure_counts.clone()
    };
    *failure_counts.entry(reason).or_insert(0) += 1;

    let mut updated = ProfileUsageStats {
        error_count: Some(next_error_count),
        failure_counts,
        last_failure_at: Some(now),
        ..existing.clone()
    };

    if matches!(
        reason,
        FailureReason::Billing | FailureReason::AuthPermanent
    ) {
        let count = updated.failure_counts.get(&reason).copied().unwrap_or(1);
        let (base, max) = if reason == FailureReason::Billing {
            (BILLING_BACKOFF_BASE_MS, BILLING_BACKOFF_MAX_MS)
        } else {
            (
                AUTH_PERMANENT_BACKOFF_BASE_MS,
                AUTH_PERMANENT_BACKOFF_MAX_MS,
            )
        };
        let backoff = capped_exponential_backoff_ms(count, base, max);
        updated.disabled_until = Some(keep_active_window_or(
            existing.disabled_until,
            now,
            now + backoff,
        ));
        updated.disabled_reason = Some(reason);
        return updated;
    }

    let backoff = if reason == FailureReason::RateLimit {
        capped_exponential_backoff_ms(
            updated
                .failure_counts
                .get(&FailureReason::RateLimit)
                .copied()
                .unwrap_or(1),
            RATE_LIMIT_BACKOFF_BASE_MS,
            RATE_LIMIT_BACKOFF_MAX_MS,
        )
    } else {
        cooldown_ms(next_error_count)
    };
    updated.cooldown_until = Some(keep_active_window_or(
        existing.cooldown_until,
        now,
        now + backoff,
    ));
    let cooldown_active = existing.cooldown_until.is_some_and(|until| until > now);
    if cooldown_active {
        // The latest reason wins, so a profile-wide failure blocks every model.
        updated.cooldown_reason = Some(reason);
        updated.cooldown_model = match (&existing.cooldown_model, model) {
            // Another model failing during the window widens it to every model.
            (Some(existing_model), Some(model)) if existing_model != model => None,
            // An unknown model during a model-scoped window widens it too.
            (Some(_), None) if is_model_scoped(Some(reason)) => None,
            _ if !is_model_scoped(Some(reason)) => None,
            _ => existing.cooldown_model.clone(),
        };
    } else {
        updated.cooldown_reason = Some(reason);
        updated.cooldown_model = if is_model_scoped(Some(reason)) {
            model.map(str::to_string)
        } else {
            None
        };
    }
    updated
}

/// Records a failure through a profile. Providers that manage failover themselves, and
/// failures without any details, leave no record.
pub(super) fn mark_failure(
    profiles: &mut Profiles,
    profile_id: &str,
    reason: FailureReason,
    model: Option<&str>,
    now: EpochMs,
) -> bool {
    let Some(credential) = profiles.profiles.get(profile_id) else {
        return false;
    };
    if cooldown_bypassed_for_provider(Some(credential.provider()))
        || reason == FailureReason::NoErrorDetails
    {
        return false;
    }
    let existing = profiles
        .usage_stats
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    let next = compute_next_usage_stats(&existing, now, reason, model);
    profiles.usage_stats.insert(profile_id.to_string(), next);
    true
}

/// Records a success through a profile: it becomes the provider's last good profile, and
/// its failure record is cleared.
pub(super) fn mark_success(
    profiles: &mut Profiles,
    provider: &str,
    profile_id: &str,
    now: EpochMs,
) -> bool {
    if profiles
        .profiles
        .get(profile_id)
        .is_none_or(|credential| credential.provider() != provider)
    {
        return false;
    }
    profiles
        .last_good
        .insert(provider.to_string(), profile_id.to_string());
    let existing = profiles.usage_stats.remove(profile_id).unwrap_or_default();
    profiles.usage_stats.insert(
        profile_id.to_string(),
        ProfileUsageStats {
            last_used: Some(now),
            last_probe_at: Some(now),
            last_failure_at: existing.last_failure_at,
            ..ProfileUsageStats::default()
        },
    );
    true
}

/// The most likely reason every one of `profile_ids` is unavailable: an active disable's
/// reason first, then cooldown reasons, then counted failures.
pub fn resolve_profiles_unavailable_reason(
    profiles: &Profiles,
    profile_ids: &[String],
    now: EpochMs,
) -> Option<FailureReason> {
    let mut scores: BTreeMap<FailureReason, u64> = BTreeMap::new();
    for profile_id in profile_ids {
        let Some(stats) = profiles.usage_stats.get(profile_id) else {
            continue;
        };
        if is_active_window(stats.disabled_until, now)
            && let Some(reason) = stats.disabled_reason
        {
            *scores.entry(reason).or_insert(0) += 1_000;
            continue;
        }
        if !is_active_window(stats.cooldown_until, now) {
            continue;
        }
        if let Some(reason) = stats.cooldown_reason {
            *scores.entry(reason).or_insert(0) += 1_000;
            continue;
        }
        let mut recorded = false;
        for (reason, count) in &stats.failure_counts {
            if *count > 0 {
                *scores.entry(*reason).or_insert(0) += u64::from(*count);
                recorded = true;
            }
        }
        if !recorded {
            *scores.entry(FailureReason::Unknown).or_insert(0) += 1;
        }
    }
    let mut best = None;
    let mut best_score = 0;
    for reason in FAILURE_REASON_PRIORITY {
        if let Some(score) = scores.get(&reason)
            && (best.is_none() || *score > best_score)
        {
            best = Some(reason);
            best_score = *score;
        }
    }
    best
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
