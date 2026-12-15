use super::*;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

fn response(question_id: &str, answers: &[&str]) -> RequestUserInputResponse {
    RequestUserInputResponse {
        answers: HashMap::from([(
            question_id.to_string(),
            RequestUserInputAnswer {
                answers: answers.iter().map(ToString::to_string).collect(),
            },
        )]),
    }
}

fn annotations(
    read_only: Option<bool>,
    destructive: Option<bool>,
    open_world: Option<bool>,
) -> ToolAnnotations {
    ToolAnnotations::from_raw(
        /*title*/ None,
        read_only,
        destructive,
        /*idempotent_hint*/ None,
        open_world,
    )
}

fn mcp_auto(always: bool) -> ToolCallAsk {
    ToolCallAsk::McpApprovalMode {
        approval_policy: AskForApproval::OnRequest,
        session: true,
        always,
    }
}

fn mcp_per_call() -> ToolCallAsk {
    ToolCallAsk::McpApprovalMode {
        approval_policy: AskForApproval::OnRequest,
        session: false,
        always: false,
    }
}

fn tool_call(
    mcp_server: Option<&str>,
    arguments: Option<serde_json::Value>,
    ask: ToolCallAsk,
) -> ApprovalAction {
    ApprovalAction::ToolCall {
        id: "call".to_string(),
        tool_name: "lookup".to_string(),
        mcp_server: mcp_server.map(str::to_string),
        arguments,
        ask,
    }
}

fn labels(ask: ToolCallAsk) -> Vec<String> {
    tool_call_approval_question("q".to_string(), &tool_call(None, None, ask))
        .options
        .unwrap_or_default()
        .into_iter()
        .map(|option| option.label)
        .collect()
}

#[test]
fn the_question_offers_what_its_reason_allows() {
    assert_eq!(
        labels(ToolCallAsk::Rule),
        ["Allow", "Allow for this session", "Deny"]
    );
    assert_eq!(
        labels(mcp_auto(/*always*/ true)),
        ["Allow", "Allow for this session", "Always allow", "Deny"]
    );
    assert_eq!(
        labels(mcp_auto(/*always*/ false)),
        ["Allow", "Allow for this session", "Deny"]
    );
    assert_eq!(labels(mcp_per_call()), ["Allow", "Deny"]);
}

#[test]
fn the_question_names_the_tool_its_server_and_the_arguments() {
    let question = tool_call_approval_question(
        "q".to_string(),
        &tool_call(None, /*arguments*/ None, ToolCallAsk::Rule),
    );
    assert_eq!(question.question, "Allow JT to run the tool \"lookup\"?");

    let question = tool_call_approval_question(
        "q".to_string(),
        &tool_call(
            Some("docs"),
            Some(serde_json::json!({"query": "rust", "limit": 3})),
            mcp_auto(/*always*/ true),
        ),
    );
    assert_eq!(
        question.question,
        "Allow the docs MCP server to run tool \"lookup\"?\n\n{\"limit\":3,\"query\":\"rust\"}"
    );
}

/// The names an MCP server supplies are cut short in the question, so the sentence voice speaks
/// for it stays short however long they are.
#[test]
fn the_spoken_question_cuts_long_server_and_tool_names_short() {
    let long = "n".repeat(500);
    let question = tool_call_approval_question(
        format!("{TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX}_call"),
        &ApprovalAction::ToolCall {
            id: "call".to_string(),
            tool_name: long.clone(),
            mcp_server: Some(long),
            arguments: Some(serde_json::json!({ "to": "sam" })),
            ask: mcp_per_call(),
        },
    );
    let spoken = crate::reasoning_delegation::notice_for(
        &codex_protocol::protocol::EventMsg::RequestUserInput(
            codex_protocol::request_user_input::RequestUserInputEvent {
                call_id: "call".to_string(),
                turn_id: "turn".to_string(),
                questions: vec![question],
                is_blocking: true,
                auto_resolution_ms: None,
            },
        ),
    );
    let short = format!("{}…", "n".repeat(64));
    assert_eq!(
        spoken,
        Some(format!(
            "Allow the {short} MCP server to run tool \"{short}\"?"
        ))
    );
}

#[test]
fn answers_are_read_by_the_options_offered() {
    let answer =
        |answers: &[&str], ask| tool_call_approval_answer(Some(&response("q", answers)), "q", ask);
    assert_eq!(answer(&["Allow"], ToolCallAsk::Rule), Some("Allow"));
    assert_eq!(
        answer(&["Allow for this session"], ToolCallAsk::Rule),
        Some("Allow for this session")
    );
    assert_eq!(
        answer(&["Always allow"], mcp_auto(/*always*/ true)),
        Some("Always allow")
    );
    assert_eq!(answer(&["Deny"], ToolCallAsk::Rule), Some("Deny"));
    // A choice that was not offered counts as the strongest offered allow below it.
    assert_eq!(
        answer(&["Always allow"], mcp_auto(/*always*/ false)),
        Some("Allow for this session")
    );
    assert_eq!(
        answer(&["Always allow"], ToolCallAsk::Rule),
        Some("Allow for this session")
    );
    assert_eq!(
        answer(&["Allow for this session"], mcp_per_call()),
        Some("Allow")
    );
    // Anything else declines.
    assert_eq!(answer(&["maybe later"], ToolCallAsk::Rule), Some("Deny"));
    assert_eq!(answer(&[], ToolCallAsk::Rule), Some("Deny"));
}

#[test]
fn an_unanswered_question_has_no_answer() {
    assert_eq!(
        tool_call_approval_answer(None, "q", ToolCallAsk::Rule),
        None
    );
    assert_eq!(
        tool_call_approval_answer(Some(&response("other", &["Allow"])), "q", ToolCallAsk::Rule),
        None
    );
}

#[test]
fn an_mcp_tool_no_rule_names_follows_its_approval_mode() {
    let ask = |mode, annotations: Option<ToolAnnotations>, selected_plugin| {
        mcp_approval_mode_ask(
            mode,
            annotations.as_ref(),
            AskForApproval::OnRequest,
            &PermissionProfile::read_only(),
            selected_plugin,
        )
    };
    let read_only = Some(annotations(Some(true), None, None));
    let writes = Some(annotations(Some(false), Some(true), Some(true)));

    // `auto`: read-only runs; anything else asks, with the session and lasting grants.
    assert_eq!(ask(AppToolApproval::Auto, read_only.clone(), false), None);
    assert_eq!(
        ask(AppToolApproval::Auto, None, false),
        Some(mcp_auto(/*always*/ true))
    );
    // A selected plugin's server keeps no lasting grant.
    assert_eq!(
        ask(AppToolApproval::Auto, writes.clone(), true),
        Some(mcp_auto(/*always*/ false))
    );
    // `prompt` asks every call, even a read-only tool.
    assert_eq!(
        ask(AppToolApproval::Prompt, read_only.clone(), false),
        Some(mcp_per_call())
    );
    // `writes` asks for what is not read-only.
    assert_eq!(ask(AppToolApproval::Writes, read_only, false), None);
    assert_eq!(
        ask(AppToolApproval::Writes, writes.clone(), false),
        Some(mcp_per_call())
    );
    // `approve` runs.
    assert_eq!(ask(AppToolApproval::Approve, writes, false), None);
}

#[test]
fn never_with_full_access_runs_mcp_tools_in_every_mode() {
    let destructive = annotations(Some(false), Some(true), Some(true));
    for mode in [
        AppToolApproval::Auto,
        AppToolApproval::Prompt,
        AppToolApproval::Writes,
        AppToolApproval::Approve,
    ] {
        assert_eq!(
            mcp_approval_mode_ask(
                mode,
                Some(&destructive),
                AskForApproval::Never,
                &PermissionProfile::Disabled,
                /*selected_plugin_server*/ false,
            ),
            None
        );
    }
}

#[test]
fn approval_required_when_read_only_false_and_destructive() {
    let annotations = annotations(Some(false), Some(true), /*open_world*/ None);
    assert_eq!(requires_mcp_tool_approval(Some(&annotations)), true);
}

#[test]
fn approval_required_when_read_only_false_and_open_world() {
    let annotations = annotations(Some(false), /*destructive*/ None, Some(true));
    assert_eq!(requires_mcp_tool_approval(Some(&annotations)), true);
}

#[test]
fn approval_required_when_destructive_even_if_read_only_true() {
    let annotations = annotations(Some(true), Some(true), Some(true));
    assert_eq!(requires_mcp_tool_approval(Some(&annotations)), true);
}

#[test]
fn approval_required_when_annotations_are_absent() {
    assert_eq!(requires_mcp_tool_approval(/*annotations*/ None), true);
}

#[test]
fn approval_not_required_when_read_only_and_other_hints_are_absent() {
    let annotations = annotations(
        Some(true),
        /*destructive*/ None,
        /*open_world*/ None,
    );
    assert_eq!(requires_mcp_tool_approval(Some(&annotations)), false);
}

#[test]
fn writes_mode_requires_approval_for_non_read_only_tools() {
    let annotations = annotations(Some(false), Some(false), Some(false));
    assert_eq!(
        requires_mcp_tool_approval_for_mode(Some(&annotations), AppToolApproval::Writes),
        true
    );
    assert_eq!(
        requires_mcp_tool_approval_for_mode(/*annotations*/ None, AppToolApproval::Writes),
        true
    );
}

#[test]
fn writes_mode_does_not_require_approval_for_read_only_tools() {
    let annotations = annotations(Some(true), Some(true), Some(true));
    assert_eq!(
        requires_mcp_tool_approval_for_mode(Some(&annotations), AppToolApproval::Writes),
        false
    );
}
