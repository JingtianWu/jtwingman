use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

/// The mode option as an executor offers it: each mode's value, description and kind.
fn modes(entries: &[(&str, &str, &str)]) -> Vec<SessionConfigOption> {
    vec![
        serde_json::from_value(json!({
            "id": "mode",
            "name": "Mode",
            "currentValue": entries[0].0,
            "options": entries.iter().map(|(value, description, kind)| json!({
                "value": value,
                "name": value,
                "description": description,
                "_meta": { "kind": kind },
            })).collect::<Vec<_>>(),
        }))
        .expect("mode option"),
    ]
}

/// codex-acp's modes: its `read-only` mode writes in its working folder without asking.
fn codex() -> Vec<SessionConfigOption> {
    modes(&[
        (
            "read-only",
            "Always ask to edit external files and use the internet",
            "standard",
        ),
        (
            "agent",
            "Only ask for actions detected as potentially unsafe",
            "auto_review",
        ),
        (
            "agent-full-access",
            "Unrestricted access to the internet and any file on your computer",
            "full_access",
        ),
    ])
}

/// claude-agent-acp's modes, Accept edits listed first to show the order does not decide.
fn claude_code() -> Vec<SessionConfigOption> {
    modes(&[
        (
            "acceptEdits",
            "Automatically accept all file edits",
            "standard",
        ),
        ("default", "Always ask before making changes", "standard"),
        ("plan", "Create a plan before making changes", "plan"),
        ("auto", "Claude handles permission decisions", "auto_review"),
    ])
}

#[test]
fn read_only_work_runs_only_in_a_mode_that_asks_before_any_change() {
    let refused = |result: Result<Option<String>>| match result {
        Err(DelegationError::Refused(message)) => Some(message),
        _ => None,
    };
    assert_eq!(
        (
            mode_for(&claude_code(), Authority::ReadOnly).ok(),
            refused(mode_for(&codex(), Authority::ReadOnly)),
            // No mode option at all: nothing to set it to, so the work does not start.
            refused(mode_for(&[], Authority::ReadOnly)),
        ),
        (
            Some(Some("default".to_string())),
            Some(NO_ASKING_MODE.to_string()),
            Some(NO_ASKING_MODE.to_string()),
        )
    );
}

#[test]
fn other_authorities_keep_their_modes() {
    assert_eq!(
        [
            mode_for(&codex(), Authority::AskUser).ok(),
            mode_for(&codex(), Authority::Reviewed).ok(),
            mode_for(&codex(), Authority::FullAccess).ok(),
            mode_for(&[], Authority::AskUser).ok(),
        ],
        [
            Some(Some("read-only".to_string())),
            Some(Some("agent".to_string())),
            Some(Some("agent-full-access".to_string())),
            Some(None),
        ]
    );
}

/// A goal's budget is offered only by a goal control that says its `set` takes one, as JT's
/// patched codex-acp does; a stock codex-acp, or an executor without goal control, offers none.
#[test]
fn a_goal_budget_is_offered_only_when_advertised() {
    let meta = |value: serde_json::Value| value.as_object().cloned();
    let control = json!({
        "version": 1,
        "controlMethod": "_session/goal",
        "actions": ["set", "pause", "resume", "clear"],
    });
    let mut budgeted = control.clone();
    budgeted["tokenBudget"] = json!(true);
    let mut elsewhere = budgeted.clone();
    elsewhere["controlMethod"] = json!("_session/other");
    assert_eq!(
        (
            offers_goal_budget(meta(json!({ "goal": budgeted })).as_ref()),
            offers_goal_budget(meta(json!({ "goal": control })).as_ref()),
            offers_goal_budget(meta(json!({ "goal": elsewhere })).as_ref()),
            offers_goal_budget(meta(json!({ "steering": { "supported": true } })).as_ref()),
            offers_goal_budget(None),
        ),
        (true, false, false, false, false)
    );
}
