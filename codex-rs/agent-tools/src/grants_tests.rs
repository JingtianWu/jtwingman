use pretty_assertions::assert_eq;

use super::*;

fn scope(delegation: &str) -> GrantScope {
    GrantScope {
        delegation: delegation.to_string(),
        attempt: 1,
        conversation: "conversation-1".to_string(),
        caller_executor: "codex".to_string(),
        budget: TaskBudget {
            steps: 100,
            work_time: Duration::from_secs(30 * 60),
        },
    }
}

#[test]
fn each_grant_is_a_fresh_random_token_bound_to_its_scope() {
    let grants = Grants::default();
    let first = grants.mint(scope("delegation-1"));
    let second = grants.mint(scope("delegation-1"));

    assert_ne!(first, second);
    for token in [&first, &second] {
        assert_eq!(token.as_str().len(), TOKEN_BYTES * 2);
        assert!(token.as_str().bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
    assert_eq!(
        grants.resolve(first.as_str()).as_deref(),
        Some(&scope("delegation-1"))
    );
    assert_eq!(format!("{first:?}"), "GrantToken(..)");
}

#[test]
fn only_a_live_grant_resolves() {
    let grants = Grants::default();
    let token = grants.mint(scope("delegation-1"));
    let (kept, last) = token.as_str().split_at(token.as_str().len() - 1);
    let wrong = format!("{kept}{}", if last == "0" { "1" } else { "0" });

    assert_eq!(grants.resolve(""), None);
    assert_eq!(grants.resolve(&wrong), None);
    assert_eq!(grants.resolve(&token.as_str()[1..]), None);
    assert!(grants.revoke(&token));
    assert!(!grants.revoke(&token));
    assert_eq!(grants.resolve(token.as_str()), None);
    // Grants end with the process: another backend's grants know nothing of these.
    assert_eq!(Grants::default().resolve(token.as_str()), None);
}

#[test]
fn a_delegation_s_grants_are_revoked_together_and_only_they() {
    let grants = Grants::default();
    let first = grants.mint(scope("delegation-1"));
    let reloaded = grants.mint(scope("delegation-1"));
    let other = grants.mint(scope("delegation-2"));

    assert_eq!(grants.revoke_delegation("delegation-1"), 2);

    assert_eq!(
        [&first, &reloaded, &other].map(|token| grants.resolve(token.as_str()).is_some()),
        [false, false, true]
    );
}

#[test]
fn a_suspended_delegation_s_grants_resolve_again_once_resumed() {
    let grants = Grants::default();
    let first = grants.mint(scope("delegation-1"));
    let other = grants.mint(scope("delegation-2"));
    let resolves =
        |grants: &Grants| [&first, &other].map(|token| grants.resolve(token.as_str()).is_some());

    grants.suspend_through("delegation-1", 1);
    let suspended = resolves(&grants);
    grants.resume_delegation("delegation-1");
    let resumed = resolves(&grants);
    grants.suspend_through("delegation-1", 1);
    grants.revoke_delegation("delegation-1");
    grants.resume_delegation("delegation-1");

    assert_eq!(
        (suspended, resumed, resolves(&grants)),
        ([false, true], [true, true], [false, true])
    );
}

#[test]
fn only_grants_of_a_delegation_s_earlier_runs_end_with_them() {
    let grants = Grants::default();
    let failed_run = grants.mint(scope("delegation-1"));
    let retried = grants.mint(GrantScope {
        attempt: 2,
        ..scope("delegation-1")
    });
    let other = grants.mint(scope("delegation-2"));

    assert_eq!(grants.revoke_earlier("delegation-1", 2), 1);
    assert_eq!(grants.revoke_earlier("delegation-1", 2), 0);

    assert_eq!(
        [&failed_run, &retried, &other].map(|token| grants.resolve(token.as_str()).is_some()),
        [false, true, true]
    );
}

#[test]
fn only_grants_of_a_delegation_s_runs_through_an_attempt_are_suspended() {
    let grants = Grants::default();
    let stopped_run = grants.mint(scope("delegation-1"));
    let later_run = grants.mint(GrantScope {
        attempt: 2,
        ..scope("delegation-1")
    });
    let other = grants.mint(scope("delegation-2"));

    grants.suspend_through("delegation-1", 1);

    assert_eq!(
        [&stopped_run, &later_run, &other].map(|token| grants.resolve(token.as_str()).is_some()),
        [false, true, true]
    );
}
