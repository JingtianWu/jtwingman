use pretty_assertions::assert_eq;

use super::*;

fn ran(name: &str, end: ToolEnd) -> StepOutcome {
    StepOutcome::Ran {
        tool: ToolName::plain(name),
        end,
    }
}

#[test]
fn a_tool_is_followed_by_three_more_steps_then_a_report() {
    let mut steps = ThinkingSteps::new();
    let mut kinds = Vec::new();
    for _ in 0..4 {
        assert!(steps.advance(ran("clock", ToolEnd::Succeeded)));
        kinds.push(steps.kind().clone());
    }
    assert_eq!(
        kinds,
        vec![
            StepKind::Act,
            StepKind::Act,
            StepKind::Act,
            StepKind::Report {
                limit_reached: true
            }
        ]
    );
    // A refused call in the report gets one more chance, then the turn ends.
    assert!(steps.advance(StepOutcome::NoToolRan { refused: true }));
    assert!(!steps.advance(StepOutcome::NoToolRan { refused: true }));
}

#[test]
fn an_answer_or_accepted_work_ends_the_turn() {
    assert!(!ThinkingSteps::new().advance(StepOutcome::NoToolRan { refused: false }));
    assert!(!ThinkingSteps::new().advance(ran("delegate", ToolEnd::Succeeded)));
}

#[test]
fn invalid_arguments_get_one_correction_and_failures_a_report() {
    let mut steps = ThinkingSteps::new();
    assert!(steps.advance(ran("manage_delegation", ToolEnd::InvalidArguments)));
    assert_eq!(
        steps.kind(),
        &StepKind::Correct(ToolName::plain("manage_delegation"))
    );
    assert!(steps.advance(ran("manage_delegation", ToolEnd::InvalidArguments)));
    assert_eq!(
        steps.kind(),
        &StepKind::Report {
            limit_reached: false
        }
    );
    let mut failed = ThinkingSteps::new();
    assert!(failed.advance(ran("clock", ToolEnd::Failed)));
    assert_eq!(
        failed.kind(),
        &StepKind::Report {
            limit_reached: false
        }
    );
}

#[test]
fn a_step_refuses_what_it_does_not_allow() {
    let clock = ToolName::plain("clock");
    let report = StepKind::Report {
        limit_reached: false,
    };
    let correct = StepKind::Correct(ToolName::plain("manage_delegation"));
    assert_eq!(
        (
            StepKind::Act.refusal(&clock, 0).is_none(),
            StepKind::Act.refusal(&clock, 1).is_some(),
            report.refusal(&clock, 0).is_some(),
            correct.refusal(&clock, 0).is_some(),
            correct
                .refusal(&ToolName::plain("manage_delegation"), 0)
                .is_none(),
        ),
        (true, true, true, true, true)
    );
}

fn worker(max_steps: u16) -> ThinkingSteps {
    ThinkingSteps::with_policy(StepPolicy::Worker {
        max_steps,
        finish: "computer_use_result",
    })
}

#[test]
fn a_task_acts_until_its_last_step_which_only_finishes() {
    let mut steps = worker(8);
    // Failures go back to the model, and a success ends nothing.
    for (index, end) in [
        ToolEnd::Failed,
        ToolEnd::Succeeded,
        ToolEnd::InvalidArguments,
    ]
    .into_iter()
    .chain(std::iter::repeat_n(ToolEnd::Succeeded, 3))
    .enumerate()
    {
        assert_eq!(steps.kind(), &StepKind::Act, "step {index}");
        assert!(steps.advance(ran("click", end)));
    }
    // From three quarters of the steps, the step carries the budget.
    assert_eq!(steps.kind(), &StepKind::Act);
    assert!(
        steps
            .budget_note()
            .is_some_and(|note| note.contains("7 of the task's 8"))
    );
    assert!(steps.advance(ran("click", ToolEnd::Succeeded)));
    // The last step offers only the result, and refuses anything else.
    assert_eq!(
        steps.kind(),
        &StepKind::Finish(ToolName::plain("computer_use_result"))
    );
    assert!(
        steps
            .budget_note()
            .is_some_and(|note| note.contains("last step"))
    );
    assert!(
        steps
            .kind()
            .refusal(&ToolName::plain("click"), /*earlier_calls*/ 0)
            .is_some()
    );
    assert_eq!(
        steps
            .kind()
            .refusal(&ToolName::plain("computer_use_result"), 0),
        None
    );
    assert!(!steps.advance(ran("click", ToolEnd::Succeeded)));
}

#[test]
fn a_task_ends_with_its_result_or_an_answer() {
    let mut steps = worker(30);
    assert!(steps.budget_note().is_none());
    assert!(!steps.advance(ran("computer_use_result", ToolEnd::Succeeded)));
    let mut steps = worker(30);
    assert!(!steps.advance(StepOutcome::NoToolRan { refused: false }));
    // A result the host could not take is one more failure, not the end.
    let mut steps = worker(30);
    assert!(steps.advance(ran("computer_use_result", ToolEnd::InvalidArguments)));
}

#[test]
fn five_failures_in_a_row_leave_only_the_result() {
    let mut steps = worker(30);
    for _ in 0..4 {
        assert!(steps.advance(ran("click", ToolEnd::Failed)));
        assert_eq!(steps.kind(), &StepKind::Act);
    }
    assert!(steps.advance(ran("click", ToolEnd::Failed)));
    assert_eq!(
        steps.kind(),
        &StepKind::Finish(ToolName::plain("computer_use_result"))
    );
    // A success in between starts the count again.
    let mut steps = worker(30);
    for end in [ToolEnd::Failed; 4] {
        assert!(steps.advance(ran("click", end)));
    }
    assert!(steps.advance(ran("click", ToolEnd::Succeeded)));
    assert!(steps.advance(ran("click", ToolEnd::Failed)));
    assert_eq!(steps.kind(), &StepKind::Act);
}

#[test]
fn each_step_of_a_batch_counts_against_the_task() {
    let mut steps = ThinkingSteps::with_policy(StepPolicy::Worker {
        max_steps: 6,
        finish: "computer_use_result",
    });
    // A batch of four steps, then the task has one step before its last.
    steps.count_batch(4);
    assert!(steps.advance(ran("run_steps", ToolEnd::Succeeded)));
    assert_eq!((steps.taken(), steps.kind()), (4, &StepKind::Act));
    assert!(steps.advance(ran("get_window_state", ToolEnd::Succeeded)));
    assert_eq!(
        steps.kind(),
        &StepKind::Finish(ToolName::plain("computer_use_result"))
    );

    // Slow thinking's steps are not a task's: a batch counts once.
    let mut thinking = ThinkingSteps::new();
    thinking.count_batch(4);
    assert_eq!(thinking.taken(), 0);
}

/// What waited for the user, resolved, ends the turn; resolved with a further request in the
/// same words, the rest is routed in a step of its own, after which the steps go on as usual. A
/// refused resolution is reported.
#[test]
fn a_resolve_with_a_further_request_routes_the_rest() {
    use codex_prompts::steps::Step;
    assert!(!ThinkingSteps::new().advance(ran("resolve_request", ToolEnd::Succeeded)));

    let mut steps = ThinkingSteps::new();
    assert!(steps.advance(ran("resolve_request", ToolEnd::SucceededWithFurtherRequest)));
    assert_eq!(
        (steps.kind().clone(), steps.prompt_step()),
        (StepKind::Act, Step::PostConfirmation)
    );
    assert!(steps.advance(ran("clock", ToolEnd::Succeeded)));
    assert_eq!(
        (steps.kind().clone(), steps.prompt_step()),
        (StepKind::Act, Step::Continuation)
    );

    let mut refused = ThinkingSteps::new();
    assert!(refused.advance(ran("resolve_request", ToolEnd::Failed)));
    assert_eq!(
        refused.kind(),
        &StepKind::Report {
            limit_reached: false
        }
    );
}
