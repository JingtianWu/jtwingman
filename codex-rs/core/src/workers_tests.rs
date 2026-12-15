use pretty_assertions::assert_eq;

use super::*;

#[test]
fn a_prompt_reads_as_its_text_and_attachments() {
    let params = json!({"sessionId": "s", "prompt": [
        {"type": "text", "text": "Open the newest note."},
        {"type": "resource_link", "name": "notes", "uri": "file:///notes.md"},
    ]});
    assert_eq!(
        prompt_text(&params),
        "Open the newest note.\n\nAttached: file:///notes.md"
    );
}

#[test]
fn the_final_step_accepts_the_result_tools_default_namespace() {
    use crate::session::thinking_steps::StepKind;
    use codex_tools::ToolName;

    let last = StepKind::Finish(ToolName::plain("computer_use_result"));
    assert_eq!(
        last.refusal(&ToolName::namespaced("functions", "computer_use_result"), 0),
        None
    );
    assert!(
        last.refusal(&ToolName::namespaced("other", "computer_use_result"), 0)
            .is_some()
    );
}

/// The receipt counts the task's journal, which the model's history and its compaction never
/// touch; an action still under way when the task ends may or may not have happened.
#[test]
fn a_receipt_counts_the_outcomes_in_the_tasks_journal() {
    let action = |id: &str, outcome: ActionOutcome| Action {
        id: id.to_string(),
        title: Some("click".to_string()),
        kind: Some("other".to_string()),
        started_at: 1,
        ended_at: None,
        outcome,
        attempt: 1,
    };
    assert_eq!(
        Receipt::of(&[
            action("1", ActionOutcome::Succeeded),
            action("2", ActionOutcome::Failed),
            action("3", ActionOutcome::Unknown),
            action("4", ActionOutcome::Running),
        ]),
        Receipt {
            succeeded: 1,
            failed: 1,
            unknown: 2,
        }
    );
}

#[test]
fn completed_stands_only_on_a_look_after_the_last_action() {
    use codex_history::entry::NewEntry;
    use codex_protocol::tool_call::ToolCallEntry;
    use codex_protocol::tool_call::ToolKind;
    use codex_protocol::tool_call::ToolOutput;
    use codex_protocol::tool_call::ToolResultEntry;

    let call = |id: &str, namespace: Option<&str>, name: &str, arguments: Value| {
        NewEntry::new(EntryBody::ToolCall(ToolCallEntry {
            kind: ToolKind::Function,
            call_id: Some(id.to_string()),
            name: name.to_string(),
            namespace: namespace.map(str::to_string),
            arguments: arguments.to_string(),
            encrypted_arguments: None,
            thought_signature: None,
        }))
    };
    let output = |id: &str, text: &str, success: bool| {
        NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some(id.to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Text(text.to_string()),
            success: Some(success),
        }))
    };
    let driver = Some("mcp__cua_driver__");
    let done = json!({ "state": "completed", "message": "The note is open." });
    let ended = |entries: Vec<NewEntry>| {
        let mut outcome = TaskOutcome::default();
        outcome.record(&entries, WorkerProfile::ComputerUse);
        outcome.result.map(|result| result.state)
    };

    // A look after the last action: completed.
    assert_eq!(
        ended(vec![
            call("1", driver, "click", json!({})),
            output("1", "Clicked.", true),
            call("2", driver, "get_window_state", json!({})),
            output("2", "Notes is open.", true),
            call("3", None, "computer_use_result", done.clone()),
            output("3", "ok", true),
        ]),
        Some(WorkerState::Completed)
    );
    // An action after the look, a failed look, or no look at all: failed.
    for entries in [
        vec![
            call("1", driver, "get_window_state", json!({})),
            output("1", "Notes is open.", true),
            call("2", driver, "click", json!({})),
            output("2", "Clicked.", true),
        ],
        vec![
            call("1", driver, "get_window_state", json!({})),
            output("1", "No window.", false),
        ],
        Vec::new(),
    ] {
        let mut entries = entries;
        entries.push(call("9", None, "computer_use_result", done.clone()));
        entries.push(output("9", "ok", true));
        assert_eq!(ended(entries), Some(WorkerState::Failed));
    }
    // An action whose outcome is unknown is still an action; a run of steps that observes counts
    // as the look after it.
    let mut outcome = TaskOutcome::default();
    outcome.record(
        &[
            call("1", driver, "click", json!({})),
            output(
                "1",
                "Outcome unknown: the driver did not answer in time.",
                false,
            ),
            call(
                "2",
                driver,
                "run_steps",
                json!({ "steps": [], "observe": {} }),
            ),
        ],
        WorkerProfile::ComputerUse,
    );
    outcome.record_batch_result(&codex_protocol::mcp::CallToolResult {
        content: Vec::new(),
        structured_content: Some(json!({"observation": {"tool": "get_window_state", "ok": true}})),
        is_error: None,
        meta: None,
    });
    outcome.record(
        &[
            output("2", "Done; Notes is open.", true),
            call("3", None, "computer_use_result", done),
            output("3", "ok", true),
        ],
        WorkerProfile::ComputerUse,
    );
    assert_eq!(
        outcome.result.as_ref().map(|result| result.state),
        Some(WorkerState::Completed)
    );
}

#[test]
fn a_failure_waits_once_for_a_look_at_an_action_that_may_have_worked() {
    use codex_history::entry::NewEntry;
    use codex_protocol::tool_call::ToolCallEntry;
    use codex_protocol::tool_call::ToolKind;
    use codex_protocol::tool_call::ToolOutput;
    use codex_protocol::tool_call::ToolResultEntry;

    let ran = |id: &str, namespace: Option<&str>, name: &str, text: &str, success: bool| {
        [
            NewEntry::new(EntryBody::ToolCall(ToolCallEntry {
                kind: ToolKind::Function,
                call_id: Some(id.to_string()),
                name: name.to_string(),
                namespace: namespace.map(str::to_string),
                arguments: "{}".to_string(),
                encrypted_arguments: None,
                thought_signature: None,
            })),
            NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some(id.to_string()),
                name: None,
                namespace: None,
                output: ToolOutput::Text(text.to_string()),
                success: Some(success),
            })),
        ]
    };
    let driver = Some("mcp__cua_driver__");
    let hotkey = ran("1", driver, "hotkey", "Pressed.", true);
    let look = ran("2", driver, "get_window_state", "Chrome.", true);
    let refused = ran("3", driver, "click", "It was not sent.", false);
    let asked = |calls: Vec<[NewEntry; 2]>| {
        let mut outcome = TaskOutcome::default();
        outcome.record(&calls.concat(), WorkerProfile::ComputerUse);
        (
            outcome.ask_to_look_before_failing(),
            outcome.ask_to_look_before_failing(),
        )
    };

    assert_eq!(
        [
            asked(Vec::new()),
            // Nothing was sent, so there is nothing to see.
            asked(vec![refused.clone()]),
            // It is asked once for an unseen action.
            asked(vec![hotkey.clone()]),
            asked(vec![hotkey.clone(), refused.clone()]),
            asked(vec![ran(
                "4",
                driver,
                "click",
                "Outcome unknown: the driver did not answer in time.",
                false
            )]),
            asked(vec![ran(
                "5",
                None,
                "browser_action",
                r#"{"state":"failed","message":"-","browser_navigation":{"phase":"creating"}}"#,
                false
            )]),
            asked(vec![ran(
                "6",
                None,
                "browser_action",
                r#"{"state":"failed","message":"The selected app is no longer available."}"#,
                false
            )]),
            // Once it has looked, a later refused call asks for no other look.
            asked(vec![hotkey.clone(), look.clone(), refused]),
            asked(vec![hotkey.clone(), look, hotkey]),
        ],
        [
            (false, false),
            (false, false),
            (true, false),
            (true, false),
            (true, false),
            (true, false),
            (false, false),
            (false, false),
            (true, false),
        ]
    );
}

#[test]
fn a_task_names_its_caller_and_objective_to_the_tasks_behind_it() {
    let coding_agent = Caller::CodingAgent {
        executor: codex_executor::CLAUDE_CODE_EXECUTOR_ID.to_string(),
        delegation: "dlg_caller".to_string(),
        steps: CODING_AGENT_STEPS,
        work_time: CODING_AGENT_WORK_TIME,
    };
    let task = lane_task(
        "dlg_task".to_string(),
        &coding_agent,
        "Application: Notes\n\nOpen the newest note.",
    );
    let long = lane_task(
        "dlg_long".to_string(),
        &Caller::SlowThinking,
        &"x".repeat(500),
    );

    assert_eq!(
        (
            queued_line(2, Some(&task)),
            queued_line(1, None),
            long.objective.chars().count(),
            long.caller,
        ),
        (
            "Queued for the desktop at position 2, behind computer_use task dlg_task for Claude \
             Code (\"Open the newest note.\").\n"
                .to_string(),
            "Queued for the desktop at position 1.\n".to_string(),
            LANE_OBJECTIVE_CHARS + 1,
            "slow thinking".to_string(),
        )
    );
}

#[tokio::test]
async fn web_search_is_offered_by_the_search_provider_or_qwen_clouds_own() {
    use codex_model_provider_info::ModelProviderInfo;
    use codex_model_provider_info::WireApi;
    use codex_protocol::config_types::WebSearchMode;

    let openai = crate::config::test_config().await;
    let mut off = crate::config::test_config().await;
    off.web_search_mode
        .set(WebSearchMode::Disabled)
        .expect("web search can be turned off");
    let mut qwen = crate::config::test_config().await;
    qwen.model_provider_id = "qwen".to_string();
    qwen.model_provider = ModelProviderInfo {
        name: "Qwen Cloud".to_string(),
        wire_api: WireApi::Responses,
        ..Default::default()
    };
    // A search provider chosen on Qwen Cloud: its search, not Qwen's own.
    let mut chosen = qwen.clone();
    chosen.service_providers.web_search = Some("search".to_string());
    chosen.model_providers.insert(
        "search".to_string(),
        ModelProviderInfo {
            name: "Search".to_string(),
            supports_standalone_web_search: true,
            ..Default::default()
        },
    );
    let mut qwen_off = qwen.clone();
    qwen_off
        .web_search_mode
        .set(WebSearchMode::Disabled)
        .expect("web search can be turned off");

    let offers = [&openai, &off, &qwen, &chosen, &qwen_off].map(|config| {
        let offer = WebSearchOffer::of(config);
        (offer.provider, offer.qwen, offer.any())
    });

    assert_eq!(
        offers,
        [
            (true, false, true),
            (false, false, false),
            (false, true, true),
            (true, false, true),
            (false, false, false),
        ]
    );
}

fn jt_and_apps() -> (app_scope::JtApp, Vec<Value>) {
    (
        app_scope::JtApp::new(Some("com.jtwingman.jt".to_string()), Some(4242)),
        vec![
            json!({"pid": 4242, "name": "HUD"}),
            json!({"pid": 7, "name": "Wingman", "bundle_id": "com.jtwingman.jt"}),
            json!({"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"}),
        ],
    )
}

/// Slow thinking's task whose app is JT, by name or as the driver lists JT, by its pid or bundle
/// id, ends before it does anything; another app resolves as before.
#[test]
fn a_task_whose_app_resolves_to_jt_does_nothing() {
    let (jt, apps) = jt_and_apps();
    let resolve = |records: Option<&[Value]>, app: &str| {
        app_record(records, app, &jt, &Caller::SlowThinking).map(Option::<&Value>::cloned)
    };
    let refused = |app: &str| {
        Err(format!(
            "{app} is JT itself, and computer_use never acts on JT, so nothing was done."
        ))
    };
    assert_eq!(
        [
            resolve(Some(&apps), "HUD"),
            resolve(Some(&apps), "Wingman"),
            resolve(Some(&apps), "JT"),
            resolve(None, "JT.app"),
            resolve(Some(&apps), "Notes"),
            resolve(None, "Notes"),
        ],
        [
            refused("HUD"),
            refused("Wingman"),
            refused("JT"),
            refused("JT.app"),
            Ok(Some(apps[2].clone())),
            Ok(None),
        ]
    );
}

/// A coding agent's task for JT is refused before the user is asked to allow it.
#[test]
fn a_coding_agent_cannot_be_approved_for_jt() {
    let (jt, apps) = jt_and_apps();
    let coding_agent = Caller::CodingAgent {
        executor: codex_executor::CLAUDE_CODE_EXECUTOR_ID.to_string(),
        delegation: "dlg_jt".to_string(),
        steps: CODING_AGENT_STEPS,
        work_time: CODING_AGENT_WORK_TIME,
    };
    let resolve =
        |app: &str| app_record(Some(&apps), app, &jt, &coding_agent).map(Option::<&Value>::cloned);
    let refused = |app: &str| {
        Err(format!(
            "{app} is JT itself, and computer_use never acts on JT, so Claude Code cannot be \
             allowed to operate it. Nothing was done."
        ))
    };
    assert_eq!(
        [
            resolve("com.jtwingman.jt"),
            resolve("Wingman"),
            resolve("HUD"),
            resolve("Notes"),
        ],
        [
            refused("com.jtwingman.jt"),
            refused("Wingman"),
            refused("HUD"),
            Ok(Some(apps[2].clone())),
        ]
    );
}
