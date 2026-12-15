//! The prompts of a goal JT drives itself: its judge's, which decide after each turn whether the
//! goal is done, blocked, still open, or waiting, and the continuation that sends the executor on
//! when it is not done.

use codex_utils_template::Template;
use std::sync::LazyLock;

const JUDGE_SYSTEM: &str = include_str!("../templates/goal/judge_system.md");

static JUDGE_USER: LazyLock<Template> = LazyLock::new(|| {
    Template::parse(include_str!("../templates/goal/judge_user.md").trim_end())
        .unwrap_or_else(|err| panic!("goal judge prompt must parse: {err}"))
});

static JUDGE_USER_CONTRACT: LazyLock<Template> = LazyLock::new(|| {
    Template::parse(include_str!("../templates/goal/judge_user_contract.md").trim_end())
        .unwrap_or_else(|err| panic!("goal judge contract prompt must parse: {err}"))
});

static CONTINUATION: LazyLock<Template> = LazyLock::new(|| {
    Template::parse(include_str!("../templates/goal/continuation.md").trim_end())
        .unwrap_or_else(|err| panic!("goal continuation prompt must parse: {err}"))
});

static CONTINUATION_CONTRACT: LazyLock<Template> = LazyLock::new(|| {
    Template::parse(include_str!("../templates/goal/continuation_contract.md").trim_end())
        .unwrap_or_else(|err| panic!("goal contract continuation prompt must parse: {err}"))
});

/// The judge's instructions: the four verdicts and the one-line JSON reply.
pub fn judge_system() -> &'static str {
    JUDGE_SYSTEM.trim_end()
}

/// What the judge is asked about a goal without a completion contract: the goal, the executor's
/// latest reply and the time now.
pub fn judge_user(goal: &str, response: &str, current_time: &str) -> String {
    JUDGE_USER
        .render([
            ("goal", goal),
            ("response", response),
            ("current_time", current_time),
        ])
        .unwrap_or_else(|err| panic!("goal judge prompt must render: {err}"))
}

/// What the judge is asked about a goal with a completion contract, given as its labelled block:
/// done only on the contract's verification, with evidence.
pub fn judge_user_contract(
    goal: &str,
    contract_block: &str,
    response: &str,
    current_time: &str,
) -> String {
    JUDGE_USER_CONTRACT
        .render([
            ("goal", goal),
            ("contract_block", contract_block),
            ("response", response),
            ("current_time", current_time),
        ])
        .unwrap_or_else(|err| panic!("goal judge contract prompt must render: {err}"))
}

/// What the executor is told when the judge finds a goal without a completion contract not done
/// yet: the judge's reason and the goal, and to take the next step.
pub fn continuation(reason: &str, goal: &str) -> String {
    CONTINUATION
        .render([("reason", reason), ("goal", goal)])
        .unwrap_or_else(|err| panic!("goal continuation prompt must render: {err}"))
}

/// What the executor is told when the judge finds a goal with a completion contract, given as its
/// labelled block, not done yet: to work toward the contract's outcome and prove it.
pub fn continuation_contract(reason: &str, goal: &str, contract_block: &str) -> String {
    CONTINUATION_CONTRACT
        .render([
            ("reason", reason),
            ("goal", goal),
            ("contract_block", contract_block),
        ])
        .unwrap_or_else(|err| panic!("goal contract continuation prompt must render: {err}"))
}

#[cfg(test)]
#[path = "goal_tests.rs"]
mod tests;
