use anyhow::Result;
use codex_core::StartThreadOptions;
use codex_core::TurnInputRequest;
use codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolResponse;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::GranularApprovalConfig;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use core_test_support::responses;
use core_test_support::responses::ResponseMock;
use core_test_support::responses::sse;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::TestCodexBuilder;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use wiremock::MockServer;

const CALL_ID: &str = "lookup-call";
const TOOL: &str = "lookup";

async fn mount_lookup_call(server: &MockServer) -> ResponseMock {
    responses::mount_sse_sequence(
        server,
        vec![
            sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_function_call(CALL_ID, TOOL, "{}"),
                responses::ev_completed("resp-1"),
            ]),
            sse(vec![
                responses::ev_response_created("resp-2"),
                responses::ev_assistant_message("msg-1", "done"),
                responses::ev_completed("resp-2"),
            ]),
        ],
    )
    .await
}

/// A thread offering one dynamic tool, `lookup`.
async fn thread_with_lookup(
    mut builder: TestCodexBuilder,
    server: &MockServer,
) -> Result<TestCodex> {
    let mut test = builder.build_with_auto_env(server).await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: TOOL.to_string(),
                description: "Looks something up.".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false,
                }),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex = thread.thread;
    test.session_configured = thread.session_configured;
    Ok(test)
}

async fn start_turn(test: &TestCodex, approval_policy: AskForApproval) -> Result<()> {
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "look it up".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(approval_policy),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

async fn answer_approval(test: &TestCodex, choice: &str) -> Result<()> {
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, CALL_ID);
    let question = &request.questions[0];
    assert_eq!(question.question, "Allow JT to run the tool \"lookup\"?");
    let answers = HashMap::from([(
        question.id.clone(),
        RequestUserInputAnswer {
            answers: vec![choice.to_string()],
        },
    )]);
    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: RequestUserInputResponse { answers },
        })
        .await?;
    Ok(())
}

async fn answer_lookup(test: &TestCodex) -> Result<()> {
    let EventMsg::DynamicToolCallRequest(request) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::DynamicToolCallRequest(_))
    })
    .await
    else {
        unreachable!("event guard guarantees DynamicToolCallRequest");
    };
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "found it".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    Ok(())
}

/// Waits for the turn to end, failing if the tool was ever called.
async fn finish_without_calling(test: &TestCodex) {
    wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(event, EventMsg::DynamicToolCallRequest(_)),
            "the tool must not be called"
        );
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
}

fn lookup_output(mock: &ResponseMock) -> String {
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    requests[1]
        .function_call_output_content_and_success(CALL_ID)
        .and_then(|(content, _)| content)
        .expect("lookup output")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_no_rule_names_runs_without_asking() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    let test = thread_with_lookup(test_codex(), &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_lookup(&test).await?;
    wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(event, EventMsg::RequestUserInput(_)),
            "a tool no rule names must not ask"
        );
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(lookup_output(&mock), "found it");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forbidden_tool_is_denied() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    // The strictest rule decides.
    let builder = test_codex().with_tool_rules(
        r#"
tool_rule(name = "lookup")
tool_rule(name = "look*", decision = "forbidden")
"#,
    );
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    finish_without_calling(&test).await;

    assert_eq!(
        lookup_output(&mock),
        "JT's authority rules do not allow the tool `lookup`."
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowed_tool_runs_without_asking() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    let builder = test_codex().with_tool_rules(r#"tool_rule(name = "lookup")"#);
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_lookup(&test).await?;
    wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(event, EventMsg::RequestUserInput(_)),
            "an allowed tool must not ask"
        );
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(lookup_output(&mock), "found it");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_rule_asks_and_runs_when_allowed() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    let builder =
        test_codex().with_tool_rules(r#"tool_rule(name = "lookup", decision = "prompt")"#);
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_approval(&test, "Allow").await?;
    answer_lookup(&test).await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(lookup_output(&mock), "found it");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_tool_is_not_run() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    let builder =
        test_codex().with_tool_rules(r#"tool_rule(name = "lookup", decision = "prompt")"#);
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_approval(&test, "Deny").await?;
    finish_without_calling(&test).await;

    assert_eq!(
        lookup_output(&mock),
        "The tool `lookup` was not run: the user declined it"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_rule_is_refused_when_approval_is_never() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_lookup_call(&server).await;
    let builder =
        test_codex().with_tool_rules(r#"tool_rule(name = "lookup", decision = "prompt")"#);
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::Never).await?;
    wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(event, EventMsg::RequestUserInput(_)),
            "approval policy never must not ask"
        );
        assert!(
            !matches!(event, EventMsg::DynamicToolCallRequest(_)),
            "the tool must not be called"
        );
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(
        lookup_output(&mock),
        "The tool `lookup` was not run: approval required by policy, but AskForApproval is set to Never"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_rule_respects_granular_rule_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for rules in [false, true] {
        let server = responses::start_mock_server().await;
        let mock = mount_lookup_call(&server).await;
        let builder =
            test_codex().with_tool_rules(r#"tool_rule(name = "lookup", decision = "prompt")"#);
        let test = thread_with_lookup(builder, &server).await?;
        start_turn(
            &test,
            AskForApproval::Granular(GranularApprovalConfig {
                rules,
                sandbox_approval: false,
                skill_approval: false,
                request_permissions: false,
                mcp_elicitations: false,
            }),
        )
        .await?;

        if rules {
            answer_approval(&test, "Allow").await?;
            answer_lookup(&test).await?;
        }
        wait_for_event(&test.codex, |event| {
            assert!(
                !matches!(event, EventMsg::RequestUserInput(_)),
                "disabled rule approvals must not ask"
            );
            assert!(
                !matches!(event, EventMsg::DynamicToolCallRequest(_)),
                "the tool must not run without approval"
            );
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;

        if rules {
            assert_eq!(lookup_output(&mock), "found it");
        } else {
            assert_eq!(
                lookup_output(&mock),
                "The tool `lookup` was not run: approval required by policy rule, but AskForApproval::Granular.rules is false"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_tool_approvals_do_not_replace_each_other() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = responses::mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_function_call("first", "exec_command", r#"{"cmd":"true"}"#),
                responses::ev_function_call("second", "exec_command", r#"{"cmd":"true"}"#),
                responses::ev_completed("resp-1"),
            ]),
            sse(vec![
                responses::ev_response_created("resp-2"),
                responses::ev_assistant_message("msg-1", "done"),
                responses::ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_tool_rules(r#"tool_rule(name = "exec_command", decision = "prompt")"#)
        .build_with_auto_env(&server)
        .await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    for _ in 0..2 {
        let request = wait_for_event_match(&test.codex, |event| match event {
            EventMsg::RequestUserInput(request) => Some(request.clone()),
            _ => None,
        })
        .await;
        // The user takes time to read the question while other calls are dispatched.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        test.codex
            .submit(Op::UserInputAnswer {
                id: request.turn_id,
                response: RequestUserInputResponse {
                    answers: HashMap::from([(
                        request.questions[0].id.clone(),
                        RequestUserInputAnswer {
                            answers: vec!["Deny".to_string()],
                        },
                    )]),
                },
            })
            .await?;
    }
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    for call_id in ["first", "second"] {
        let output = requests[1]
            .function_call_output_content_and_success(call_id)
            .and_then(|(content, _)| content)
            .expect("command output");
        assert_eq!(
            output,
            "The tool `exec_command` was not run: the user declined it"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_for_this_session_asks_once() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = responses::mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_function_call(CALL_ID, TOOL, "{}"),
                responses::ev_completed("resp-1"),
            ]),
            sse(vec![
                responses::ev_response_created("resp-2"),
                responses::ev_function_call("lookup-again", TOOL, "{}"),
                responses::ev_completed("resp-2"),
            ]),
            sse(vec![
                responses::ev_response_created("resp-3"),
                responses::ev_assistant_message("msg-1", "done"),
                responses::ev_completed("resp-3"),
            ]),
        ],
    )
    .await;
    let builder =
        test_codex().with_tool_rules(r#"tool_rule(name = "lookup", decision = "prompt")"#);
    let test = thread_with_lookup(builder, &server).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_approval(&test, "Allow for this session").await?;
    answer_lookup(&test).await?;
    // The second call runs without asking again.
    let EventMsg::DynamicToolCallRequest(request) = wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(event, EventMsg::RequestUserInput(_)),
            "an approval for the session must not ask again"
        );
        matches!(event, EventMsg::DynamicToolCallRequest(_))
    })
    .await
    else {
        unreachable!("event guard guarantees DynamicToolCallRequest");
    };
    assert_eq!(request.call_id, "lookup-again");
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: Vec::new(),
                success: true,
            },
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(mock.requests().len(), 3);
    Ok(())
}

const MCP_SERVER: &str = "rmcp";
/// A test-server tool that declares itself not read-only, so its server's `auto` mode asks.
const MCP_TOOL: &str = "get_daybreak_access";

/// A thread whose data folder configures the rmcp test server, with `tool_config` (TOML tables
/// under `[mcp_servers.rmcp]`) and, when given, tool rules.
async fn mcp_thread(
    server: &MockServer,
    tool_config: &str,
    rules: Option<&str>,
) -> Result<(TestCodex, std::path::PathBuf)> {
    let command = core_test_support::stdio_server_bin()?;
    let config = format!(
        "[mcp_servers.{MCP_SERVER}]\ncommand = {command:?}\nstartup_timeout_sec = 10\n\n\
         [mcp_servers.{MCP_SERVER}.env]\nMCP_TEST_DAYBREAK_READ_ONLY = \"false\"\n\n{tool_config}"
    );
    let mut builder = test_codex().with_pre_build_hook(move |home| {
        std::fs::write(home.join("config.toml"), config).expect("write config.toml");
    });
    if let Some(rules) = rules {
        builder = builder.with_tool_rules(rules);
    }
    let test = builder.build_with_auto_env(server).await?;
    core_test_support::wait_for_mcp_server(&test.codex, MCP_SERVER).await?;
    let config_toml = test.codex_home_path().join("config.toml");
    Ok((test, config_toml))
}

/// One turn per call: each calls `tool` once, then answers.
async fn mount_mcp_calls(server: &MockServer, calls: &[(&str, &str)]) -> ResponseMock {
    let mut events = Vec::new();
    for (index, (call_id, tool)) in calls.iter().enumerate() {
        events.push(sse(vec![
            responses::ev_response_created(&format!("resp-call-{index}")),
            responses::ev_function_call_with_namespace(
                call_id,
                &format!("mcp__{MCP_SERVER}"),
                tool,
                "{}",
            ),
            responses::ev_completed(&format!("resp-call-{index}")),
        ]));
        events.push(sse(vec![
            responses::ev_response_created(&format!("resp-done-{index}")),
            responses::ev_assistant_message(&format!("msg-{index}"), "done"),
            responses::ev_completed(&format!("resp-done-{index}")),
        ]));
    }
    responses::mount_sse_sequence(server, events).await
}

/// Waits for the gate's question, which comes before the call starts and is the only asker,
/// checks what it offers, and answers it.
async fn answer_mcp_approval(
    test: &TestCodex,
    call_id: &str,
    tool: &str,
    options: &[&str],
    choice: &str,
) -> Result<()> {
    let EventMsg::RequestUserInput(request) = wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(
                event,
                EventMsg::ElicitationRequest(_) | EventMsg::McpToolCallBegin(_)
            ),
            "the gate asks before the call starts, and nothing else asks: {event:?}"
        );
        matches!(
            event,
            EventMsg::RequestUserInput(_) | EventMsg::TurnComplete(_)
        )
    })
    .await
    else {
        panic!("the gate should ask about the MCP call");
    };
    assert_eq!(request.call_id, call_id);
    let question = &request.questions[0];
    assert_eq!(
        (
            question.question.as_str(),
            question
                .options
                .iter()
                .flatten()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>()
        ),
        (
            format!("Allow the {MCP_SERVER} MCP server to run tool \"{tool}\"?").as_str(),
            options.to_vec()
        )
    );
    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: RequestUserInputResponse {
                answers: HashMap::from([(
                    question.id.clone(),
                    RequestUserInputAnswer {
                        answers: vec![choice.to_string()],
                    },
                )]),
            },
        })
        .await?;
    Ok(())
}

/// Waits for the turn to end, failing if anything asks.
async fn finish_without_asking(test: &TestCodex) {
    wait_for_event(&test.codex, |event| {
        assert!(
            !matches!(
                event,
                EventMsg::RequestUserInput(_) | EventMsg::ElicitationRequest(_)
            ),
            "nothing should ask: {event:?}"
        );
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
}

/// The MCP call ran on the test server and its result reached the model.
fn assert_mcp_call_ran(mock: &ResponseMock, request: usize, call_id: &str) {
    let output = mock.requests()[request].function_call_output(call_id)["output"].to_string();
    assert!(
        output.contains("echo") || output.contains("sandbox"),
        "the MCP call should run on the test server: {output}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_tool_no_rule_names_is_asked_once_with_its_servers_choices() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("mcp-call", MCP_TOOL)]).await;
    let (test, _) = mcp_thread(&server, "", /*rules*/ None).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_mcp_approval(
        &test,
        "mcp-call",
        MCP_TOOL,
        &["Allow", "Allow for this session", "Always allow", "Deny"],
        "Allow",
    )
    .await?;
    finish_without_asking(&test).await;

    assert_mcp_call_ran(&mock, 1, "mcp-call");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_rule_on_an_mcp_tool_asks_once() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("mcp-call", MCP_TOOL)]).await;
    let (test, _) = mcp_thread(
        &server,
        "",
        Some(
            r#"tool_rule(mcp_server = "rmcp", name = "get_daybreak_access", decision = "prompt")"#,
        ),
    )
    .await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    // The rule decides, so its server's lasting grant is not offered.
    answer_mcp_approval(
        &test,
        "mcp-call",
        MCP_TOOL,
        &["Allow", "Allow for this session", "Deny"],
        "Allow",
    )
    .await?;
    finish_without_asking(&test).await;

    assert_mcp_call_ran(&mock, 1, "mcp-call");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allow_rule_runs_an_mcp_tool_its_server_would_ask_about() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("mcp-call", "echo")]).await;
    let (test, _) = mcp_thread(
        &server,
        "[mcp_servers.rmcp.tools.echo]\napproval_mode = \"prompt\"\n",
        Some(r#"tool_rule(mcp_server = "rmcp", name = "echo")"#),
    )
    .await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    finish_without_asking(&test).await;

    assert_mcp_call_ran(&mock, 1, "mcp-call");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_mode_asks_every_call_with_allow_and_deny() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("first", "echo"), ("second", "echo")]).await;
    let (test, _) = mcp_thread(
        &server,
        "[mcp_servers.rmcp.tools.echo]\napproval_mode = \"prompt\"\n",
        /*rules*/ None,
    )
    .await?;
    for call_id in ["first", "second"] {
        start_turn(&test, AskForApproval::OnRequest).await?;
        answer_mcp_approval(&test, call_id, "echo", &["Allow", "Deny"], "Allow").await?;
        finish_without_asking(&test).await;
    }

    assert_mcp_call_ran(&mock, 1, "first");
    assert_mcp_call_ran(&mock, 3, "second");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_for_this_session_covers_later_calls_of_an_mcp_tool() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("first", MCP_TOOL), ("second", MCP_TOOL)]).await;
    let (test, _) = mcp_thread(&server, "", /*rules*/ None).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_mcp_approval(
        &test,
        "first",
        MCP_TOOL,
        &["Allow", "Allow for this session", "Always allow", "Deny"],
        "Allow for this session",
    )
    .await?;
    finish_without_asking(&test).await;
    start_turn(&test, AskForApproval::OnRequest).await?;
    finish_without_asking(&test).await;

    assert_mcp_call_ran(&mock, 3, "second");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_allow_keeps_approve_and_later_calls_run() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let mock = mount_mcp_calls(&server, &[("first", MCP_TOOL), ("second", MCP_TOOL)]).await;
    let (test, config_toml) = mcp_thread(&server, "", /*rules*/ None).await?;
    start_turn(&test, AskForApproval::OnRequest).await?;
    answer_mcp_approval(
        &test,
        "first",
        MCP_TOOL,
        &["Allow", "Allow for this session", "Always allow", "Deny"],
        "Always allow",
    )
    .await?;
    finish_without_asking(&test).await;

    let config: toml::Value = toml::from_str(&std::fs::read_to_string(&config_toml)?)?;
    assert_eq!(
        config["mcp_servers"][MCP_SERVER]["tools"][MCP_TOOL]["approval_mode"].as_str(),
        Some("approve")
    );
    start_turn(&test, AskForApproval::OnRequest).await?;
    finish_without_asking(&test).await;

    assert_mcp_call_ran(&mock, 3, "second");
    Ok(())
}
