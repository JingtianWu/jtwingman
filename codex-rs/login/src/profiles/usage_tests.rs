use super::*;
use crate::profiles::ProfileCredential;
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

fn store_with(provider: &str, id: &str) -> Profiles {
    let mut profiles = Profiles::default();
    profiles.upsert(id, api_key(provider));
    profiles
}

#[test]
fn a_first_failure_cools_the_profile_down_for_thirty_seconds() {
    let stats = compute_next_usage_stats(
        &ProfileUsageStats::default(),
        NOW,
        FailureReason::Overloaded,
        None,
    );
    assert_eq!(stats.cooldown_until, Some(NOW + 30_000));
    assert_eq!(stats.cooldown_reason, Some(FailureReason::Overloaded));
    assert_eq!(stats.error_count, Some(1));
    assert_eq!(stats.last_failure_at, Some(NOW));
}

#[test]
fn failures_within_an_active_cooldown_do_not_extend_it() {
    let first = compute_next_usage_stats(
        &ProfileUsageStats::default(),
        NOW,
        FailureReason::Timeout,
        Some("a"),
    );
    let second = compute_next_usage_stats(&first, NOW + 10_000, FailureReason::Timeout, Some("a"));
    assert_eq!(second.cooldown_until, Some(NOW + 30_000));
    assert_eq!(second.error_count, Some(2));
    assert_eq!(second.failure_counts.get(&FailureReason::Timeout), Some(&2));
}

#[test]
fn repeated_rate_limits_back_off_exponentially_across_expired_windows() {
    let first = compute_next_usage_stats(
        &ProfileUsageStats::default(),
        NOW,
        FailureReason::RateLimit,
        Some("a"),
    );
    assert_eq!(first.cooldown_until, Some(NOW + 30_000));
    // The window expired; the rate-limit count survives, so the next window doubles.
    let later = NOW + 40_000;
    let second = compute_next_usage_stats(&first, later, FailureReason::RateLimit, Some("a"));
    assert_eq!(second.cooldown_until, Some(later + 60_000));
    assert_eq!(second.error_count, Some(1));
    assert_eq!(
        second.failure_counts.get(&FailureReason::RateLimit),
        Some(&2)
    );
}

#[test]
fn billing_failures_disable_the_profile_and_back_off() {
    let first = compute_next_usage_stats(
        &ProfileUsageStats::default(),
        NOW,
        FailureReason::Billing,
        None,
    );
    assert_eq!(first.disabled_until, Some(NOW + 10 * 60 * 1000));
    assert_eq!(first.disabled_reason, Some(FailureReason::Billing));
    assert_eq!(first.cooldown_until, None);
    let later = NOW + 11 * 60 * 1000;
    let second = compute_next_usage_stats(&first, later, FailureReason::Billing, None);
    // The expired window resets the aggregate count, and with it the billing count.
    assert_eq!(second.disabled_until, Some(later + 10 * 60 * 1000));
    let during = compute_next_usage_stats(&first, NOW + 60_000, FailureReason::Billing, None);
    assert_eq!(during.disabled_until, Some(NOW + 10 * 60 * 1000));
    assert_eq!(during.failure_counts.get(&FailureReason::Billing), Some(&2));
}

#[test]
fn a_permanent_auth_failure_disables_for_at_most_an_hour() {
    let mut stats = ProfileUsageStats::default();
    let mut now = NOW;
    for _ in 0..12 {
        stats = compute_next_usage_stats(&stats, now, FailureReason::AuthPermanent, None);
        // Within the active window, so the counts keep growing.
        now += 1_000;
    }
    assert_eq!(stats.disabled_until, Some(NOW + 10 * 60 * 1000));
    let after = stats.disabled_until.unwrap_or_default() + 1;
    let fresh = ProfileUsageStats {
        failure_counts: stats.failure_counts.clone(),
        error_count: stats.error_count,
        ..ProfileUsageStats::default()
    };
    let next = compute_next_usage_stats(&fresh, after, FailureReason::AuthPermanent, None);
    assert_eq!(next.disabled_until, Some(after + 60 * 60 * 1000));
}

#[test]
fn a_rate_limit_on_one_model_leaves_other_models_of_the_profile_usable() {
    let mut profiles = store_with("openai", "openai:default");
    assert!(mark_failure(
        &mut profiles,
        "openai:default",
        FailureReason::RateLimit,
        Some("model-a"),
        NOW,
    ));
    assert!(is_profile_in_cooldown(
        &profiles,
        "openai:default",
        NOW,
        Some(Some("model-a"))
    ));
    assert!(!is_profile_in_cooldown(
        &profiles,
        "openai:default",
        NOW,
        Some(Some("model-b"))
    ));
    // A choice that covers every model is not stopped by one model's cooldown.
    assert!(!is_profile_in_cooldown(
        &profiles,
        "openai:default",
        NOW,
        Some(None)
    ));
    // A profile-wide failure on the same profile blocks every model.
    assert!(mark_failure(
        &mut profiles,
        "openai:default",
        FailureReason::Auth,
        Some("model-a"),
        NOW + 1,
    ));
    assert!(is_profile_in_cooldown(
        &profiles,
        "openai:default",
        NOW + 1,
        Some(Some("model-b"))
    ));
}

#[test]
fn a_second_model_failing_during_a_model_cooldown_widens_it_to_every_model() {
    let first = compute_next_usage_stats(
        &ProfileUsageStats::default(),
        NOW,
        FailureReason::RateLimit,
        Some("a"),
    );
    let second = compute_next_usage_stats(&first, NOW + 1, FailureReason::RateLimit, Some("b"));
    assert_eq!(second.cooldown_model, None);
}

#[test]
fn success_makes_the_profile_last_good_and_clears_its_failures() {
    let mut profiles = store_with("anthropic", "anthropic:default");
    mark_failure(
        &mut profiles,
        "anthropic:default",
        FailureReason::Overloaded,
        None,
        NOW,
    );
    assert!(mark_success(
        &mut profiles,
        "anthropic",
        "anthropic:default",
        NOW + 5
    ));
    assert_eq!(
        profiles.last_good.get("anthropic").map(String::as_str),
        Some("anthropic:default")
    );
    assert_eq!(
        profiles.usage_stats.get("anthropic:default"),
        Some(&ProfileUsageStats {
            last_used: Some(NOW + 5),
            last_probe_at: Some(NOW + 5),
            last_failure_at: Some(NOW),
            ..ProfileUsageStats::default()
        })
    );
    assert!(!is_profile_in_cooldown(
        &profiles,
        "anthropic:default",
        NOW + 6,
        None
    ));
    // Another provider's success through this profile is not recorded.
    assert!(!mark_success(
        &mut profiles,
        "openai",
        "anthropic:default",
        NOW + 7
    ));
}

#[test]
fn failures_without_details_and_providers_that_fail_over_themselves_leave_no_record() {
    let mut profiles = store_with("openai", "openai:default");
    assert!(!mark_failure(
        &mut profiles,
        "openai:default",
        FailureReason::NoErrorDetails,
        None,
        NOW,
    ));
    let mut router = store_with("openrouter", "openrouter:default");
    assert!(!mark_failure(
        &mut router,
        "openrouter:default",
        FailureReason::RateLimit,
        None,
        NOW,
    ));
    assert!(profiles.usage_stats.is_empty());
    assert!(router.usage_stats.is_empty());
}

#[test]
fn clearing_expired_windows_restarts_the_counts_but_keeps_the_rate_limit_count() {
    let mut profiles = store_with("openai", "openai:default");
    mark_failure(
        &mut profiles,
        "openai:default",
        FailureReason::RateLimit,
        None,
        NOW,
    );
    mark_failure(
        &mut profiles,
        "openai:default",
        FailureReason::Timeout,
        None,
        NOW + 1,
    );
    assert!(clear_expired_cooldowns(&mut profiles, NOW + 10 * 60 * 1000));
    let stats = &profiles.usage_stats["openai:default"];
    assert_eq!(stats.cooldown_until, None);
    assert_eq!(stats.error_count, Some(0));
    assert_eq!(
        stats.failure_counts,
        BTreeMap::from([(FailureReason::RateLimit, 1)])
    );
    assert!(!clear_expired_cooldowns(
        &mut profiles,
        NOW + 10 * 60 * 1000
    ));
}

#[test]
fn an_active_disable_names_why_every_profile_is_unavailable() {
    let mut profiles = store_with("openai", "openai:a");
    profiles.upsert("openai:b", api_key("openai"));
    mark_failure(
        &mut profiles,
        "openai:a",
        FailureReason::RateLimit,
        None,
        NOW,
    );
    mark_failure(&mut profiles, "openai:b", FailureReason::Billing, None, NOW);
    assert_eq!(
        resolve_profiles_unavailable_reason(
            &profiles,
            &["openai:a".to_string(), "openai:b".to_string()],
            NOW + 1,
        ),
        Some(FailureReason::Billing)
    );
    assert_eq!(
        resolve_profiles_unavailable_reason(&profiles, &["openai:a".to_string()], NOW + 1),
        Some(FailureReason::RateLimit)
    );
}
