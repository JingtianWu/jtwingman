use pretty_assertions::assert_eq;

use super::*;
use crate::workers::Caller;

/// Anthropic and Qwen Cloud search with their own search unless a search provider is set;
/// every other provider searches with OpenAI's.
#[test]
fn a_provider_searches_with_its_own_search_unless_one_is_set() {
    assert_eq!(
        ProviderSearch::of("anthropic", None),
        Some(ProviderSearch::Anthropic)
    );
    assert_eq!(ProviderSearch::of("qwen", None), Some(ProviderSearch::Qwen));
    assert_eq!(ProviderSearch::of("anthropic", Some("openai")), None);
    assert_eq!(ProviderSearch::of("qwen", Some("openai")), None);
    for other in [
        "openai",
        "qwen-token-plan",
        "amazon-bedrock-mantle",
        "openrouter",
    ] {
        assert_eq!(ProviderSearch::of(other, None), None, "{other}");
    }
}

/// Both thinking modes keep schedules, fast thinking only by proposing, keeping, listing and
/// changing them: pausing, resuming and removing act at once, so they take thinking deeper. A
/// background agent's task, a scheduled run or a briefing among them, cannot make one at all,
/// whoever asked for it. JT's server for coding agents has no such tool either.
#[test]
fn fast_thinking_offers_schedule_with_its_allowed_actions() {
    use crate::tools::handlers::ScheduleHandler;
    use crate::tools::registry::ToolExecutor as _;

    let schedule = ToolName::plain("schedule");
    assert_eq!(
        [
            ThinkingMode::Fast,
            ThinkingMode::Slow,
            ThinkingMode::Worker(WorkerProfile::ComputerUse),
            ThinkingMode::Worker(WorkerProfile::BrowserUse),
            ThinkingMode::Worker(WorkerProfile::PdfForm),
        ]
        .map(|mode| mode.offers_tool(&schedule, /*mcp_server*/ None)),
        [true, true, false, false, false]
    );
    let offered_to = |mode: ThinkingMode, caller: Option<&Caller>| {
        mode.offers_tool_for(caller, &schedule, /*mcp_server*/ None)
    };
    assert_eq!(
        every_mode()
            .iter()
            .map(|case| (case.label, offered_to(case.mode, case.caller.as_ref())))
            .collect::<Vec<_>>(),
        vec![
            ("fast thinking", true),
            ("slow thinking", true),
            ("computer_use for slow thinking", false),
            ("computer_use for a coding agent", false),
            ("browser_use for slow thinking", false),
            ("browser_use for a coding agent", false),
            ("briefing", false),
            ("pdf_form", false),
        ]
    );
    assert!(!codex_agent_tools::TOOL_NAMES.contains(&"schedule"));

    let actions = |handler: ScheduleHandler| {
        let codex_tools::ToolSpec::Function(tool) = handler.spec() else {
            panic!("schedule is a function");
        };
        serde_json::to_value(&tool.parameters).expect("schema serializes")["properties"]["action"]
            ["enum"]
            .clone()
    };
    assert_eq!(
        (
            actions(ScheduleHandler::for_fast_thinking()),
            actions(ScheduleHandler::new()),
        ),
        (
            serde_json::json!(["create", "confirm", "list", "update"]),
            serde_json::json!([
                "create", "confirm", "list", "update", "pause", "resume", "remove"
            ]),
        )
    );
}

/// Slow thinking reads videos' transcripts; fast thinking thinks deeper
/// for them, and no background agent's task reads one.
#[test]
fn slow_thinking_reads_transcripts_fast_thinking_does_not() {
    let read_transcript = ToolName::plain("read_transcript");
    assert_eq!(
        every_mode()
            .iter()
            .map(|case| {
                (
                    case.label,
                    case.mode.offers_tool_for(
                        case.caller.as_ref(),
                        &read_transcript,
                        /*mcp_server*/ None,
                    ),
                )
            })
            .collect::<Vec<_>>(),
        vec![
            ("fast thinking", false),
            ("slow thinking", true),
            ("computer_use for slow thinking", false),
            ("computer_use for a coding agent", false),
            ("browser_use for slow thinking", false),
            ("browser_use for a coding agent", false),
            ("briefing", false),
            ("pdf_form", false),
        ]
    );
}

/// Slow thinking lists the user's inbox and dismisses from it; fast
/// thinking thinks deeper for it, and no background agent's task touches the inbox.
#[test]
fn slow_thinking_offers_the_inbox() {
    let inbox = ToolName::plain("inbox");
    assert_eq!(
        every_mode()
            .iter()
            .map(|case| {
                (
                    case.label,
                    case.mode.offers_tool_for(
                        case.caller.as_ref(),
                        &inbox,
                        /*mcp_server*/ None,
                    ),
                )
            })
            .collect::<Vec<_>>(),
        vec![
            ("fast thinking", false),
            ("slow thinking", true),
            ("computer_use for slow thinking", false),
            ("computer_use for a coding agent", false),
            ("browser_use for slow thinking", false),
            ("browser_use for a coding agent", false),
            ("briefing", false),
            ("pdf_form", false),
        ]
    );
    assert!(!codex_agent_tools::TOOL_NAMES.contains(&"inbox"));
}

/// Which modes offer `tool`, for each mode and caller in `every_mode`.
fn offered_by_each_mode(tool: &str) -> Vec<(&'static str, bool)> {
    let tool = ToolName::plain(tool);
    every_mode()
        .iter()
        .map(|case| {
            (
                case.label,
                case.mode
                    .offers_tool_for(case.caller.as_ref(), &tool, /*mcp_server*/ None),
            )
        })
        .collect()
}

/// Media control is in both thinking modes, and the user's shortcuts in slow thinking only;
/// no background agent's task gets either.
#[test]
fn media_control_and_run_shortcut_are_offered_as_approved() {
    assert_eq!(
        offered_by_each_mode("media_control"),
        vec![
            ("fast thinking", true),
            ("slow thinking", true),
            ("computer_use for slow thinking", false),
            ("computer_use for a coding agent", false),
            ("browser_use for slow thinking", false),
            ("browser_use for a coding agent", false),
            ("briefing", false),
            ("pdf_form", false),
        ]
    );
    assert_eq!(
        offered_by_each_mode("run_shortcut"),
        vec![
            ("fast thinking", false),
            ("slow thinking", true),
            ("computer_use for slow thinking", false),
            ("computer_use for a coding agent", false),
            ("browser_use for slow thinking", false),
            ("browser_use for a coding agent", false),
            ("briefing", false),
            ("pdf_form", false),
        ]
    );
}

/// The user's Reminders and Notes are in slow thinking only, since they change the user's data;
/// fast thinking thinks deeper for them, and no background agent's task gets them.
#[test]
fn reminders_and_notes_are_offered_to_slow_thinking_only() {
    for tool in ["reminders", "notes"] {
        assert_eq!(
            offered_by_each_mode(tool),
            vec![
                ("fast thinking", false),
                ("slow thinking", true),
                ("computer_use for slow thinking", false),
                ("computer_use for a coding agent", false),
                ("browser_use for slow thinking", false),
                ("browser_use for a coding agent", false),
                ("briefing", false),
                ("pdf_form", false),
            ],
            "{tool}"
        );
    }
}

/// Tools that tell the user something on the model's own initiative. JT's code alone decides
/// what reaches the user unasked, through the inbox, so no mode offers them.
const MESSAGES_TO_THE_USER: [&str; 2] = ["send_message_to_user_async", "request_user_input_async"];

/// Words that name the inbox or notice path: a tool so named raises items or notifies.
const NOTICE_PATH_WORDS: [&str; 4] = ["notice", "notif", "inbox", "raise"];

/// The names in `names` on the inbox or notice path.
fn on_the_notice_path<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    names
        .into_iter()
        .filter(|name| {
            let name = name.to_ascii_lowercase();
            NOTICE_PATH_WORDS.iter().any(|word| name.contains(word))
                || MESSAGES_TO_THE_USER
                    .iter()
                    .any(|message| name.ends_with(message))
        })
        .collect()
}

/// Slow thinking's inbox tool, the one offered tool on the inbox path: it only lists the inbox
/// and dismisses items from it, so it raises nothing and tells the user nothing.
const INBOX_TOOL: &str = "functions.inbox";

/// The names in `names` that may raise items or notify: those on the inbox or notice path, apart
/// from the inbox tool, whose only actions are listing and dismissing.
fn raising_or_notifying<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    use crate::tools::registry::ToolExecutor as _;

    let codex_tools::ToolSpec::Function(tool) = crate::tools::handlers::InboxHandler.spec() else {
        panic!("inbox is a function");
    };
    assert_eq!(
        serde_json::to_value(&tool.parameters).expect("schema serializes")["properties"]["action"]
            ["enum"],
        serde_json::json!(["list", "dismiss"]),
        "the inbox tool only lists and dismisses"
    );
    on_the_notice_path(names)
        .into_iter()
        .filter(|name| *name != INBOX_TOOL && *name != "inbox")
        .collect()
}

/// A coding agent's caller, as its delegation's tasks carry it.
fn coding_agent() -> Caller {
    Caller::CodingAgent {
        executor: codex_executor::CLAUDE_CODE_EXECUTOR_ID.to_string(),
        delegation: "dlg_caller".to_string(),
        steps: 100,
        work_time: std::time::Duration::from_secs(1800),
    }
}

/// A mode a turn thinks in, for the caller its task runs for, and every tool it may be offered,
/// as `namespace.name` (MCP tools as `mcp__<server>.<tool>`).
struct ModeCase {
    label: &'static str,
    mode: ThinkingMode,
    caller: Option<Caller>,
    allowed: &'static [&'static str],
}

/// Every mode JT thinks in, with what each may be offered. Each tool listed was checked to
/// raise no inbox item and send no `notice/*` itself: news of work reaches the inbox only from
/// JT's own code (the inbox feed reading delegation records, the scheduler firing a schedule),
/// never from a tool's call. Slow thinking's `inbox` tool only lists the inbox and removes the
/// items the user has it dismiss, which clients hear of as they do of the HUD's dismissal. A
/// tool joins a list only after the same check.
fn every_mode() -> Vec<ModeCase> {
    const BROWSER_USE: &[&str] = &[
        "functions.browser_use_result",
        "functions.request_confirmation",
        "mcp__browser.browser",
    ];
    vec![
        ModeCase {
            label: "fast thinking",
            mode: ThinkingMode::Fast,
            caller: None,
            allowed: &[
                "clock.curr_time",
                "functions.manage_delegation",
                "functions.resolve_request",
                "functions.schedule",
                "functions.open_app",
                "functions.close_window",
                "functions.browser_action",
                "functions.open_file",
                "functions.media_control",
                "functions.look_at_screen",
            ],
        },
        ModeCase {
            label: "slow thinking",
            mode: ThinkingMode::Slow,
            caller: None,
            allowed: &[
                "clock.curr_time",
                "functions.read_file",
                "functions.view_image",
                "functions.read_transcript",
                "web.run",
                "functions.web_search",
                "functions.delegate",
                "functions.manage_delegation",
                "functions.schedule",
                "functions.remain_silent",
                "functions.wait_for_user",
                "functions.open_app",
                "functions.close_window",
                "functions.browser_action",
                "functions.open_file",
                "functions.find_files",
                "functions.inbox",
                "functions.media_control",
                "functions.reminders",
                "functions.notes",
                "functions.run_shortcut",
                "functions.explain_with_sketch",
                "functions.look_at_screen",
                "mcp__notes.append",
            ],
        },
        ModeCase {
            label: "computer_use for slow thinking",
            mode: ThinkingMode::Worker(WorkerProfile::ComputerUse),
            caller: Some(Caller::SlowThinking),
            allowed: &[
                "functions.open_app",
                "functions.close_window",
                "functions.browser_action",
                "functions.open_file",
                "functions.computer_use_result",
                "functions.request_confirmation",
                "mcp__cua_driver.click",
            ],
        },
        ModeCase {
            label: "computer_use for a coding agent",
            mode: ThinkingMode::Worker(WorkerProfile::ComputerUse),
            caller: Some(coding_agent()),
            allowed: &[
                "functions.computer_use_result",
                "functions.request_confirmation",
                "mcp__cua_driver.click",
            ],
        },
        ModeCase {
            label: "browser_use for slow thinking",
            mode: ThinkingMode::Worker(WorkerProfile::BrowserUse),
            caller: Some(Caller::SlowThinking),
            allowed: BROWSER_USE,
        },
        ModeCase {
            label: "browser_use for a coding agent",
            mode: ThinkingMode::Worker(WorkerProfile::BrowserUse),
            caller: Some(coding_agent()),
            allowed: BROWSER_USE,
        },
        ModeCase {
            label: "briefing",
            mode: ThinkingMode::Worker(WorkerProfile::Briefing),
            caller: None,
            allowed: &[
                "web.run",
                "functions.web_search",
                "functions.briefing_result",
            ],
        },
        ModeCase {
            label: "pdf_form",
            mode: ThinkingMode::Worker(WorkerProfile::PdfForm),
            caller: Some(Caller::SlowThinking),
            allowed: &[
                "functions.inspect_pdf_form",
                "functions.fill_pdf_form",
                "functions.pdf_form_result",
            ],
        },
    ]
}

/// A tool's name from its `namespace.name` form.
fn tool_named(canonical_name: &str) -> ToolName {
    match canonical_name.split_once('.') {
        Some(("functions", name)) => ToolName::plain(name),
        Some((namespace, name)) => ToolName::namespaced(namespace, name),
        None => ToolName::plain(canonical_name),
    }
}

/// The MCP server of a tool in the `mcp__<server>.<tool>` form.
fn mcp_server_of(canonical_name: &str) -> Option<&str> {
    canonical_name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once('.'))
        .map(|(server, _)| server)
}

/// No mode offers a tool that raises inbox items or notifies: each mode's fixed tools and the
/// MCP servers it drives are exactly its allowed ones, none of them is on the inbox or notice
/// path but slow thinking's `inbox` tool, which only lists and dismisses, and JT's server for
/// coding agents offers only its four task tools.
#[test]
fn no_mode_offers_a_tool_that_raises_notices() {
    let every_fixed_tool = [
        ThinkingMode::Fast,
        ThinkingMode::Slow,
        ThinkingMode::Worker(WorkerProfile::ComputerUse),
        ThinkingMode::Worker(WorkerProfile::BrowserUse),
        ThinkingMode::Worker(WorkerProfile::Briefing),
        ThinkingMode::Worker(WorkerProfile::PdfForm),
    ]
    .into_iter()
    .flat_map(ThinkingMode::tools)
    .copied()
    .chain(MESSAGES_TO_THE_USER)
    .collect::<std::collections::BTreeSet<_>>();
    // JT's bundled servers, and a user's own.
    let servers = [BROWSER_SERVER, CUA_DRIVER_SERVER, "notes"];
    for case in every_mode() {
        let caller = case.caller.as_ref();
        let offered = every_fixed_tool
            .iter()
            .copied()
            .filter(|name| {
                case.mode
                    .offers_tool_for(caller, &tool_named(name), /*mcp_server*/ None)
            })
            .collect::<std::collections::BTreeSet<_>>();
        let allowed = case
            .allowed
            .iter()
            .copied()
            .filter(|name| mcp_server_of(name).is_none())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(offered, allowed, "{}", case.label);
        let offered_servers = servers
            .into_iter()
            .filter(|server| {
                case.mode
                    .offers_tool_for(caller, &ToolName::plain("any"), Some(server))
            })
            .collect::<Vec<_>>();
        let allowed_servers = case
            .allowed
            .iter()
            .filter_map(|name| mcp_server_of(name))
            .collect::<Vec<_>>();
        assert_eq!(offered_servers, allowed_servers, "{}", case.label);
        assert_eq!(
            raising_or_notifying(case.allowed.iter().copied()),
            Vec::<&str>::new(),
            "{}",
            case.label
        );
        assert_eq!(
            on_the_notice_path(case.allowed.iter().copied()),
            if case.mode == ThinkingMode::Slow {
                vec![INBOX_TOOL]
            } else {
                Vec::new()
            },
            "{}",
            case.label
        );
    }
    assert_eq!(
        codex_agent_tools::TOOL_NAMES,
        ["computer_use", "browser_use", "task_wait", "task_cancel"]
    );
    assert_eq!(
        on_the_notice_path(codex_agent_tools::TOOL_NAMES),
        Vec::<&str>::new()
    );
}

/// A coding agent's `computer_use` task is held to its one app, which cua-driver serves: JT's
/// quick tools, which open any app, file or browser tab, are not offered to it. Slow thinking's
/// tasks keep them.
#[test]
fn a_coding_agents_task_gets_no_quick_tools() {
    let coding_agent = crate::workers::Caller::CodingAgent {
        executor: codex_executor::CLAUDE_CODE_EXECUTOR_ID.to_string(),
        delegation: "dlg_caller".to_string(),
        steps: 100,
        work_time: std::time::Duration::from_secs(1800),
    };
    let task = ThinkingMode::Worker(WorkerProfile::ComputerUse);
    let offered = |caller: Option<&crate::workers::Caller>| {
        [
            "open_app",
            "close_window",
            "browser_action",
            "open_file",
            "computer_use_result",
            "request_confirmation",
        ]
        .into_iter()
        .filter(|name| {
            task.offers_tool_for(caller, &ToolName::plain(*name), /*mcp_server*/ None)
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(
        (
            offered(Some(&coding_agent)),
            offered(Some(&crate::workers::Caller::SlowThinking)),
            offered(None),
            task.offers_tool_for(
                Some(&coding_agent),
                &ToolName::plain("click"),
                Some(CUA_DRIVER_SERVER)
            ),
        ),
        (
            vec!["computer_use_result", "request_confirmation"],
            vec![
                "open_app",
                "close_window",
                "browser_action",
                "open_file",
                "computer_use_result",
                "request_confirmation",
            ],
            vec![
                "open_app",
                "close_window",
                "browser_action",
                "open_file",
                "computer_use_result",
                "request_confirmation",
            ],
            true,
        )
    );
}

/// Both thinking modes look at the screen; no background agent's task does, whoever it runs
/// for, so screen frames never reach a worker thread through the look.
#[test]
fn only_the_two_thinking_modes_look_at_the_screen() {
    let look = ToolName::plain("look_at_screen");
    let looks = |mode: ThinkingMode, caller: Option<&Caller>| {
        mode.offers_tool_for(caller, &look, /*mcp_server*/ None)
    };
    assert_eq!(
        [
            looks(ThinkingMode::Fast, None),
            looks(ThinkingMode::Slow, None),
            looks(
                ThinkingMode::Worker(WorkerProfile::ComputerUse),
                Some(&Caller::SlowThinking)
            ),
            looks(
                ThinkingMode::Worker(WorkerProfile::ComputerUse),
                Some(&coding_agent())
            ),
            looks(
                ThinkingMode::Worker(WorkerProfile::BrowserUse),
                Some(&Caller::SlowThinking)
            ),
            looks(ThinkingMode::Worker(WorkerProfile::Briefing), None),
            looks(
                ThinkingMode::Worker(WorkerProfile::PdfForm),
                Some(&Caller::SlowThinking)
            ),
        ],
        [true, true, false, false, false, false, false]
    );
}

/// The briefing agent searches the web and reports: no MCP server, no confirmation, none of
/// JT's quick tools, schedules or reminders.
#[test]
fn the_briefing_agent_has_only_web_search_and_its_result() {
    let briefing = ThinkingMode::Worker(WorkerProfile::Briefing);
    let offered = |namespace: Option<&str>, name: &str, mcp_server: Option<&str>| {
        let tool = match namespace {
            Some(namespace) => ToolName::namespaced(namespace, name),
            None => ToolName::plain(name),
        };
        briefing.offers_tool(&tool, mcp_server)
    };
    assert_eq!(
        [
            offered(Some("web"), "run", None),
            offered(None, "web_search", None),
            offered(None, "briefing_result", None),
            offered(None, "request_confirmation", None),
            offered(None, "schedule", None),
            offered(None, "open_app", None),
            offered(None, "delegate", None),
            offered(Some("clock"), "curr_time", None),
            offered(None, "click", Some(CUA_DRIVER_SERVER)),
            offered(None, "browser", Some(BROWSER_SERVER)),
            offered(None, "lookup", Some("users_server")),
        ],
        [
            true, true, true, false, false, false, false, false, false, false, false
        ]
    );
    assert_eq!(
        (
            WorkerProfile::of(&SessionSource::Internal(InternalSessionSource::Briefing)),
            WorkerProfile::Briefing.executor_id(),
            WorkerProfile::Briefing.result_tool(),
            briefing.searches_the_web(),
        ),
        (
            Some(WorkerProfile::Briefing),
            codex_executor::BRIEFING_EXECUTOR_ID,
            "briefing_result",
            false,
        )
    );
}

/// A `pdf_form` task reads and fills the form and ends with its result: no app, browser, web
/// search, confirmation or conversation tool.
#[test]
fn the_pdf_form_agent_has_only_its_tools() {
    let pdf_form = ThinkingMode::Worker(WorkerProfile::PdfForm);
    let offered = |namespace: Option<&str>, name: &str, mcp_server: Option<&str>| {
        let tool = match namespace {
            Some(namespace) => ToolName::namespaced(namespace, name),
            None => ToolName::plain(name),
        };
        pdf_form.offers_tool(&tool, mcp_server)
    };
    assert_eq!(
        [
            offered(None, "inspect_pdf_form", None),
            offered(None, "fill_pdf_form", None),
            offered(None, "pdf_form_result", None),
            offered(None, "request_confirmation", None),
            offered(None, "read_file", None),
            offered(None, "delegate", None),
            offered(None, "open_app", None),
            offered(None, "open_file", None),
            offered(Some("web"), "run", None),
            offered(None, "web_search", None),
            offered(None, "click", Some(CUA_DRIVER_SERVER)),
            offered(None, "browser", Some(BROWSER_SERVER)),
            offered(None, "lookup", Some("users_server")),
        ],
        [
            true, true, true, false, false, false, false, false, false, false, false, false, false
        ]
    );
    assert_eq!(
        (
            WorkerProfile::of(&SessionSource::Internal(InternalSessionSource::PdfForm)),
            WorkerProfile::PdfForm.executor_id(),
            WorkerProfile::PdfForm.result_tool(),
            WorkerProfile::PdfForm.acts(),
            pdf_form.searches_the_web(),
        ),
        (
            Some(WorkerProfile::PdfForm),
            codex_executor::PDF_FORM_EXECUTOR_ID,
            "pdf_form_result",
            true,
            false,
        )
    );
}

/// A stand-in for a tool an extension serves, such as JT's desktop tools and `web.run`.
struct StandInTool(ToolName);

impl<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>> for StandInTool {
    fn tool_name(&self) -> ToolName {
        self.0.clone()
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        let function = codex_tools::FunctionTool {
            name: self.0.name.clone(),
            description: "Stand-in tool.".to_string(),
            strict: false,
            deferred: false,
            parameters: codex_tools::JsonSchema::default(),
            output_schema: None,
        };
        match &self.0.namespace {
            Some(namespace) => codex_tools::ToolSpec::Namespace(codex_tools::ToolNamespace {
                name: namespace.clone(),
                description: "Stand-in tools.".to_string(),
                tools: vec![codex_tools::NamespaceTool::Function(function)],
            }),
            None => codex_tools::ToolSpec::Function(function),
        }
    }

    fn handle<'a>(
        &'a self,
        _call: codex_tools::ToolCall<'call>,
    ) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async {
            Ok(
                Box::new(codex_tools::JsonToolOutput::new(serde_json::json!({})))
                    as Box<dyn codex_tools::ToolOutput>,
            )
        })
    }
}

/// An MCP tool of `server`, as a connected server lists it.
fn mcp_tool(server: &str, name: &str) -> crate::tools::registry::RegisteredTool {
    let info = codex_mcp::ToolInfo {
        server_name: server.to_string(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: name.to_string(),
        callable_namespace: format!("mcp__{server}"),
        namespace_description: Some(format!("Tools from {server}.")),
        tool: rmcp::model::Tool::new(
            name.to_string(),
            format!("{name} stand-in"),
            std::sync::Arc::new(rmcp::model::object(serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            }))),
        ),
        openai_file_input_optional_fields: Default::default(),
        connector_id: None,
        connector_name: None,
        plugin_display_names: Vec::new(),
    };
    crate::tools::registry::RegisteredTool {
        runtime: std::sync::Arc::new(
            crate::tools::handlers::McpHandler::new(info).expect("MCP tool spec should build"),
        ),
        exposure: codex_tools::ToolExposure::Direct,
    }
}

/// The tool plan a real turn of each mode makes, with stand-ins for the extension tools, JT's
/// bundled MCP servers and a user's own, offers only that mode's allowed tools: the tools that
/// message the user, built for every turn of a conversation whose model declares them, and the
/// bundled servers other modes drive are filtered out, and nothing the model sees is on the
/// inbox or notice path but slow thinking's `inbox` tool, offered to slow thinking alone.
#[tokio::test]
async fn a_turn_of_each_mode_is_offered_only_its_allowed_tools() {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    for case in every_mode() {
        let (_session, mut turn) = crate::session::tests::make_session_and_context().await;
        let mut config = (*turn.config).clone();
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("the full tool set can be turned off");
        config.worker_caller = case.caller.clone();
        turn.config = Arc::new(config);
        turn.multi_agent_version = codex_protocol::protocol::MultiAgentVersion::Disabled;
        crate::session::tests::update_turn_settings_for_test(&mut turn, |settings| {
            let model_info = Arc::make_mut(&mut settings.model_info);
            model_info.tool_mode = Some(codex_protocol::openai_models::ToolMode::Direct);
            model_info
                .experimental_supported_tools
                .extend(MESSAGES_TO_THE_USER.map(str::to_string));
        });
        match case.mode {
            ThinkingMode::Fast => {
                turn.extension_data
                    .insert(crate::realtime_tools::RealtimeRuntime {
                        origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
                    });
            }
            ThinkingMode::Slow => {}
            ThinkingMode::Worker(profile) => {
                turn.session_source = SessionSource::Internal(match profile {
                    WorkerProfile::ComputerUse => InternalSessionSource::ComputerUse,
                    WorkerProfile::BrowserUse => InternalSessionSource::BrowserUse,
                    WorkerProfile::Briefing => InternalSessionSource::Briefing,
                    WorkerProfile::PdfForm => InternalSessionSource::PdfForm,
                });
            }
        }
        assert_eq!(ThinkingMode::of(&turn), Some(case.mode), "{}", case.label);

        let model_info = turn.model_info();
        let mcp =
            codex_mcp::McpBinding::empty(crate::session::tests::mcp_config_for_test(&turn.config));
        let mut registry = crate::tools::spec_plan::build_core_tool_registry(
            &turn,
            model_info,
            &turn.environments,
            &mcp,
        );
        let extension_tools = [
            "functions.open_app",
            "functions.close_window",
            "functions.browser_action",
            "functions.open_file",
            "functions.find_files",
            "functions.media_control",
            "functions.reminders",
            "functions.notes",
            "functions.look_at_screen",
            "web.run",
        ]
        .map(|name| {
            Arc::new(StandInTool(tool_named(name)))
                as Arc<dyn for<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>>>
        });
        let hosted_specs = crate::tools::spec_plan::append_source_tools(
            &turn,
            model_info,
            &mut registry,
            vec![
                mcp_tool(BROWSER_SERVER, "browser"),
                mcp_tool(CUA_DRIVER_SERVER, "click"),
                mcp_tool("notes", "append"),
            ],
            extension_tools,
            &[],
        );
        let built: BTreeSet<String> = registry
            .entries()
            .map(|entry| canonical(&entry.runtime.tool_name()))
            .collect();
        let router = crate::tools::router::ToolRouter::from_registry(
            &turn,
            model_info,
            registry,
            hosted_specs,
            &Default::default(),
        );
        let offered: BTreeSet<String> = router
            .registered_tool_names_for_test()
            .iter()
            .map(canonical)
            .collect();
        let visible: Vec<String> = router
            .model_visible_specs()
            .iter()
            .map(|spec| spec.name().to_string())
            .collect();

        let not_allowed = offered
            .iter()
            .filter(|name| !case.allowed.contains(&name.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(not_allowed, Vec::<String>::new(), "{}", case.label);
        if !matches!(case.mode, ThinkingMode::Worker(_)) {
            for message in MESSAGES_TO_THE_USER {
                let name = format!("functions.{message}");
                assert!(
                    built.contains(&name),
                    "{}: {name} is built before the filter: {built:?}",
                    case.label
                );
            }
        }
        assert_eq!(
            raising_or_notifying(
                offered
                    .iter()
                    .map(String::as_str)
                    .chain(visible.iter().map(String::as_str))
            ),
            Vec::<&str>::new(),
            "{}",
            case.label
        );
        assert_eq!(
            offered.contains(INBOX_TOOL),
            case.mode == ThinkingMode::Slow,
            "{}",
            case.label
        );
        assert_eq!(
            offered.contains("functions.schedule"),
            matches!(case.mode, ThinkingMode::Fast | ThinkingMode::Slow),
            "{}",
            case.label
        );
    }
}
