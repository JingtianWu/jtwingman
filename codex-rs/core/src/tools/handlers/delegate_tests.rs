use pretty_assertions::assert_eq;

use serde_json::Value;

use super::*;

#[test]
fn strategy_and_speed_take_their_names() {
    assert_eq!(
        (
            strategy(None).ok(),
            strategy(Some("plan")).ok(),
            strategy(Some("goal")).ok(),
            strategy(Some("later")).is_err(),
            speed(Some("fast")).ok(),
            speed(None).ok(),
            speed(Some("slow")).is_err(),
        ),
        (
            Some(Strategy::Execute),
            Some(Strategy::Plan),
            Some(Strategy::Goal),
            true,
            Some(Some(Speed::Fast)),
            Some(None),
            true,
        )
    );
}

#[test]
fn only_the_instruction_is_required() {
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    assert_eq!(
        (tool.name.as_str(), &schema["required"]),
        (TOOL_NAME, &json!(["instruction"]))
    );
}

#[test]
fn the_executor_is_one_jt_can_start() {
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    assert_eq!(
        schema["properties"]["executor"]["enum"],
        json!([
            "codex",
            "claude",
            "gemini",
            "computer_use",
            "browser_use",
            "pdf_form"
        ])
    );
}

/// `delegate` starts only the executors it offers: the briefing agent starts from a schedule
/// only, though the tool's schema is not strict.
#[test]
fn delegate_starts_no_executor_it_does_not_offer() {
    assert_eq!(
        (
            delegated_executor(None).ok(),
            delegated_executor(Some("computer_use".to_string())).ok(),
            delegated_executor(Some("briefing".to_string())).map_err(|error| error.to_string()),
        ),
        (
            Some("codex".to_string()),
            Some("computer_use".to_string()),
            Err(
                "failed to parse function arguments: unknown executor `briefing`: use codex, \
                 claude, gemini, computer_use, browser_use, pdf_form"
                    .to_string()
            ),
        )
    );
}

/// A goal's objective carries its completion contract as a labelled block, with the fields that
/// are set in their order, so the executor works toward what done means.
#[test]
fn a_goal_carries_its_contract_in_the_objective() {
    let contract = GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7 is booked".to_string(),
        verification: " The booking confirmation ".to_string(),
        constraints: String::new(),
        boundaries: "Rosa's own booking page".to_string(),
        stop_when: "Rosa's asks for a deposit".to_string(),
    };
    assert_eq!(
        instruction(
            "  Keep trying for a table at Rosa's on Friday at 7 for two\n".to_string(),
            Strategy::Goal,
            Some(contract),
        )
        .ok(),
        Some(
            "Keep trying for a table at Rosa's on Friday at 7 for two\n\n\
             Completion contract:\n\
             - Outcome: A table for two at Rosa's on Friday at 7 is booked\n\
             - Verification: The booking confirmation\n\
             - Boundaries: Rosa's own booking page\n\
             - Stop when blocked: Rosa's asks for a deposit"
                .to_string()
        )
    );
}

/// A goal without a contract, or with an empty one, is its objective alone; a contract belongs
/// only to a goal.
#[test]
fn a_contract_is_only_for_a_goal() {
    assert_eq!(
        (
            instruction(" Keep the tests green ".to_string(), Strategy::Goal, None).ok(),
            instruction(
                "Keep the tests green".to_string(),
                Strategy::Goal,
                Some(GoalContract::default()),
            )
            .ok(),
            instruction(" Fix the build ".to_string(), Strategy::Execute, None).ok(),
            instruction(
                "Fix the build".to_string(),
                Strategy::Execute,
                Some(GoalContract::default()),
            )
            .map_err(|error| error.to_string()),
        ),
        (
            Some("Keep the tests green".to_string()),
            Some("Keep the tests green".to_string()),
            Some(" Fix the build ".to_string()),
            Err(
                "failed to parse function arguments: contract is only for strategy goal"
                    .to_string()
            ),
        )
    );
}

/// A goal's objective, with its contract, is at most 4,000 characters, as Codex allows.
#[test]
fn a_goal_objective_over_4000_characters_is_refused() {
    let contract = GoalContract {
        outcome: "Booked".to_string(),
        ..GoalContract::default()
    };
    // The objective alone fits; its contract block takes it past the limit.
    let objective = "x".repeat(3_990);
    assert_eq!(
        (
            instruction("x".repeat(4_000), Strategy::Goal, None).is_ok(),
            instruction("x".repeat(4_001), Strategy::Goal, None).map_err(|error| error.to_string()),
            instruction(objective, Strategy::Goal, Some(contract))
                .map_err(|error| error.to_string()),
        ),
        (
            true,
            Err(
                "failed to parse function arguments: goal objective must be at most 4000 \
                 characters"
                    .to_string()
            ),
            Err(
                "failed to parse function arguments: goal objective must be at most 4000 \
                 characters"
                    .to_string()
            ),
        )
    );
}

/// A goal's objective is not empty once trimmed, even when its contract is set.
#[test]
fn an_empty_goal_objective_is_refused() {
    let contract = GoalContract {
        outcome: "Booked".to_string(),
        ..GoalContract::default()
    };
    assert_eq!(
        instruction(" \n ".to_string(), Strategy::Goal, Some(contract))
            .map_err(|error| error.to_string()),
        Err("failed to parse function arguments: goal objective must not be empty".to_string())
    );
}

/// The schema offers the contract's five fields, all optional.
#[test]
fn the_contract_has_five_optional_fields() {
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    let contract = &schema["properties"]["contract"];
    let mut fields = contract["properties"]
        .as_object()
        .expect("the contract's fields")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    fields.sort();
    assert_eq!(
        (fields, &contract["required"]),
        (
            vec![
                "boundaries".to_string(),
                "constraints".to_string(),
                "outcome".to_string(),
                "stop_when".to_string(),
                "verification".to_string(),
            ],
            &Value::Null,
        )
    );
}

/// A goal has no token budget unless the call gives one. The schema offers the budget as an
/// optional integer, and none of `delegate`'s arguments is a money amount.
#[test]
fn a_goal_without_token_budget_has_none() {
    let args: DelegateArgs = serde_json::from_value(json!({
        "instruction": "Keep trying for a table at Rosa's on Friday at 7 for two",
        "strategy": "goal",
    }))
    .expect("the call's arguments");
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    let mut arguments = schema["properties"]
        .as_object()
        .expect("the arguments")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    arguments.sort();
    assert_eq!(
        (
            token_budget(args.token_budget, Strategy::Goal).ok(),
            token_budget(Some(5_000), Strategy::Goal).ok(),
            &schema["properties"]["token_budget"]["type"],
            &schema["required"],
            arguments,
        ),
        (
            Some(None),
            Some(Some(5_000)),
            &json!("integer"),
            &json!(["instruction"]),
            [
                "app",
                "attachments",
                "browser",
                "contract",
                "executor",
                "instruction",
                "model",
                "reasoning_effort",
                "speed",
                "strategy",
                "token_budget",
            ]
            .map(str::to_string)
            .to_vec(),
        )
    );
}

/// A token budget is positive, as Codex requires, and belongs only to a goal.
#[test]
fn a_non_positive_token_budget_is_refused() {
    let positive =
        "failed to parse function arguments: goal budgets must be positive when provided";
    assert_eq!(
        (
            token_budget(Some(0), Strategy::Goal).map_err(|error| error.to_string()),
            token_budget(Some(-1), Strategy::Goal).map_err(|error| error.to_string()),
            token_budget(Some(1), Strategy::Goal).ok(),
            token_budget(Some(5_000), Strategy::Execute).map_err(|error| error.to_string()),
        ),
        (
            Err(positive.to_string()),
            Err(positive.to_string()),
            Some(Some(1)),
            Err(
                "failed to parse function arguments: token_budget is only for strategy goal"
                    .to_string()
            ),
        )
    );
}

/// Slow thinking can start a form task: `delegate` offers `pdf_form`, and its description says
/// when to choose it and that the values are the user's.
#[test]
fn delegate_offers_the_pdf_form_agent() {
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    let description = schema["properties"]["executor"]["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        (
            delegated_executor(Some("pdf_form".to_string())).ok(),
            description.contains("pdf_form fills a PDF form into a new copy"),
            description.contains("only the values the user gave, never invented ones"),
        ),
        (Some("pdf_form".to_string()), true, true)
    );
}

/// JT's policy refusals reach the model as refusals, not as arguments that failed to parse: the
/// paused `delegate` and `computer_use` on JT keep their words alone, while an argument the tool
/// cannot take is still told so.
#[tokio::test]
async fn policy_refusals_reach_the_model_without_the_parse_prefix() {
    let (session, mut turn) = crate::session::tests::make_session_and_context().await;
    let data = tempfile::tempdir().expect("data folder");
    let mut config = (*turn.config).clone();
    config.codex_home = codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(data.path())
        .expect("an absolute path");
    config.executor_adapters_dir = None;
    turn.config = std::sync::Arc::new(config);
    let session = std::sync::Arc::new(session);
    let turn = std::sync::Arc::new(turn);
    let delegate = |arguments: Value| {
        let invocation = ToolInvocation {
            session: std::sync::Arc::clone(&session),
            step_context: crate::session::step_context::StepContext::for_test(
                std::sync::Arc::clone(&turn),
            ),
            turn: std::sync::Arc::clone(&turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: std::sync::Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: "call-1".to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        };
        async move {
            match DelegateHandler.handle(invocation).await {
                Ok(output) => Ok(output.log_output()),
                Err(FunctionCallError::RespondToModel(message)) => Err(message),
                Err(error) => panic!("{error}"),
            }
        }
    };

    let on_jt = delegate(json!({
        "executor": COMPUTER_USE_EXECUTOR_ID,
        "instruction": "Open the settings",
        "app": "JT",
    }))
    .await;
    let no_app = delegate(json!({
        "executor": COMPUTER_USE_EXECUTOR_ID,
        "instruction": "Open the settings",
    }))
    .await;
    codex_scheduler::pause(data.path(), Some("going out"), /*now_ms*/ 1_000).expect("pause");
    let paused = delegate(json!({
        "executor": CLAUDE_CODE_EXECUTOR_ID,
        "instruction": "Fix the build",
    }))
    .await;

    assert_eq!(
        [on_jt, no_app, paused],
        [
            Err("JT is JT itself, and computer_use never acts on JT: give another app".to_string()),
            Err(
                "failed to parse function arguments: computer_use operates one application: give \
                 it as app"
                    .to_string()
            ),
            Err("JT is paused; new work is on hold until you resume everything.".to_string()),
        ]
    );
}
