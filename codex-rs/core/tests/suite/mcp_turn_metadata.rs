#![cfg(not(target_os = "windows"))]
#![allow(clippy::unwrap_used)]

use anyhow::Result;
use codex_config::types::AppToolApproval;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_features::Feature;
use codex_history::RolloutItem;
use codex_models_manager::bundled_models_response;
use codex_protocol::items::McpToolCallStatus;
use codex_protocol::items::TurnItem;
use codex_protocol::models::PermissionProfile;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::TurnEnvironmentSelections;
use codex_protocol::protocol::TurnSettingsUpdate;
use codex_protocol::protocol::TurnSettingsUpdateOutcome;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use core_test_support::apps_test_server::AppsTestServer;
use core_test_support::apps_test_server::SEARCH_CALENDAR_CREATE_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_LIST_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_NAMESPACE;
use core_test_support::apps_test_server::recorded_apps_tool_call_by_call_id;
use core_test_support::apps_test_server::search_capable_apps_builder;
use core_test_support::responses::assert_root_turn;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::HashMap;

fn set_calendar_approval_mode(config: &mut Config, approval_mode: AppToolApproval) {
    let mut servers = config.mcp_servers.get().clone();
    servers
        .get_mut("calendar")
        .expect("configured calendar MCP")
        .default_tools_approval_mode = Some(approval_mode);
    config.mcp_servers = codex_config::Constrained::allow_any(servers);
}

async fn submit_user_turn(
    test: &TestCodex,
    text: &str,
    approval_policy: AskForApproval,
    permission_profile: PermissionProfile,
) -> Result<()> {
    let _session_model = test.session_configured.model.clone();
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(permission_profile, test.cwd.path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(TurnEnvironmentSelections::new(
                    test.config.cwd.clone(),
                    vec![test.executor_environment().selection().clone()],
                )),
                approval_policy: Some(approval_policy),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

/// Answers the authority gate's question with "Allow".
async fn allow(
    test: &TestCodex,
    request: codex_protocol::request_user_input::RequestUserInputEvent,
) -> Result<()> {
    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: RequestUserInputResponse {
                answers: HashMap::from([(
                    request.questions[0].id.clone(),
                    RequestUserInputAnswer {
                        answers: vec!["Allow".to_string()],
                    },
                )]),
            },
        })
        .await?;
    Ok(())
}

fn attribution_models(model_slugs: [&str; 2]) -> Vec<codex_protocol::openai_models::ModelInfo> {
    let base_model = bundled_models_response()
        .expect("bundled models should parse")
        .models
        .into_iter()
        .find(|model| model.slug == "gpt-5.6-terra")
        .expect("bundled gpt-5.6-terra model");
    model_slugs
        .into_iter()
        .map(|slug| {
            let mut model = base_model.clone();
            model.slug = slug.to_string();
            model
        })
        .collect()
}

async fn apply_turn_attribution_update(
    test: &TestCodex,
    request_user_input_call_id: &str,
    model: &str,
) -> Result<()> {
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, request_user_input_call_id);

    let (reply, outcome) = tokio::sync::oneshot::channel();
    test.codex
        .submit(Op::TurnSettings {
            turn_id: request.turn_id.clone(),
            update: TurnSettingsUpdate {
                model: Some(model.to_string()),
                effort: Some(Some(ReasoningEffort::High)),
                ..Default::default()
            },
            reply,
        })
        .await?;
    assert_eq!(outcome.await?, TurnSettingsUpdateOutcome::Applied);

    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: RequestUserInputResponse {
                answers: HashMap::from([(
                    "confirm_path".to_string(),
                    RequestUserInputAnswer {
                        answers: vec!["Yes (Recommended)".to_string()],
                    },
                )]),
            },
        })
        .await?;
    Ok(())
}

async fn wait_for_mcp_tool_call_item(
    test: &TestCodex,
    call_id: &str,
    status: McpToolCallStatus,
) -> Option<bool> {
    wait_for_event_match(&test.codex, |event| {
        let item = match event {
            EventMsg::ItemStarted(event) => &event.item,
            EventMsg::ItemCompleted(event) => &event.item,
            _ => return None,
        };
        let TurnItem::McpToolCall(item) = item else {
            return None;
        };
        (item.id == call_id && item.status == status).then_some(item.read_only_hint)
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approved_mcp_tool_call_metadata_records_prior_user_input_request() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "calendar-call-approval";
    let originating_item_id = "fc_calendar_approval_origin";
    let calendar_args = serde_json::to_string(&json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z"
    }))?;
    let mut response_sequence = Vec::new();

    let mut calendar_call = ev_function_call_with_namespace(
        call_id,
        SEARCH_CALENDAR_NAMESPACE,
        SEARCH_CALENDAR_CREATE_TOOL,
        &calendar_args,
    );
    calendar_call["item"]["id"] = json!(originating_item_id);
    response_sequence.push(sse(vec![
        ev_response_created("resp-1"),
        calendar_call,
        ev_completed("resp-1"),
    ]));

    response_sequence.push(sse(vec![
        ev_response_created("resp-2"),
        ev_assistant_message("msg-1", "done"),
        ev_completed("resp-2"),
    ]));
    let mock = mount_sse_sequence(&server, response_sequence).await;

    let mut builder = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_config(move |config| {
            set_calendar_approval_mode(config, AppToolApproval::Prompt);
        });
    let test = builder.build(&server).await?;

    submit_user_turn(
        &test,
        "Use [$calendar](app://calendar) to create a calendar event.",
        AskForApproval::OnRequest,
        PermissionProfile::Disabled,
    )
    .await?;

    // The gate asks before the call starts.
    let EventMsg::RequestUserInput(request) = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::RequestUserInput(_)
                | EventMsg::McpToolCallBegin(_)
                | EventMsg::TurnComplete(_)
        )
    })
    .await
    else {
        panic!("expected the MCP approval to reach the user");
    };
    assert_eq!(request.call_id, call_id);
    allow(&test, request).await?;

    let EventMsg::McpToolCallBegin(begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(begin.call_id, call_id);

    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let response_requests = mock.requests();
    assert_eq!(response_requests.len(), 2);
    let response_body = response_requests[0].body_json();
    let turn_id = response_body["client_metadata"]["turn_id"]
        .as_str()
        .expect("Responses request turn id");
    assert_root_turn(&response_body, Some(turn_id))?;
    let apps_tool_call = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    let mcp_turn_metadata = apps_tool_call
        .pointer("/params/_meta/x-codex-turn-metadata")
        .expect("MCP tools/call turn metadata");
    assert_eq!(
        mcp_turn_metadata["codex_version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        (
            mcp_turn_metadata.get("root_turn_id"),
            mcp_turn_metadata.get("parent_turn_id"),
        ),
        (None, None)
    );

    assert_eq!(
        apps_tool_call.pointer("/params/_meta/callId"),
        Some(&json!(call_id))
    );
    assert_eq!(
        apps_tool_call.pointer("/params/_meta/itemId"),
        Some(&json!(originating_item_id))
    );
    assert_eq!(
        apps_tool_call
            .pointer("/params/_meta/x-codex-turn-metadata/user_input_requested_during_turn"),
        Some(&json!(true))
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apps_default_writes_prompts_for_writes_but_not_reads() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let read_call_id = "calendar-read";
    let write_call_id = "calendar-write";
    let list_args = serde_json::to_string(&json!({}))?;
    let create_args = serde_json::to_string(&json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z"
    }))?;
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-read"),
                ev_function_call_with_namespace(
                    read_call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_LIST_TOOL,
                    &list_args,
                ),
                ev_completed("resp-read"),
            ]),
            sse(vec![
                ev_response_created("resp-write"),
                ev_function_call_with_namespace(
                    write_call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_CREATE_TOOL,
                    &create_args,
                ),
                ev_completed("resp-write"),
            ]),
            sse(vec![
                ev_response_created("resp-done"),
                ev_assistant_message("msg-done", "done"),
                ev_completed("resp-done"),
            ]),
        ],
    )
    .await;

    let mut builder = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_config(|config| {
            set_calendar_approval_mode(config, AppToolApproval::Writes);
        });
    let test = builder.build(&server).await?;

    submit_user_turn(
        &test,
        "Use [$calendar](app://calendar) to list events, then create one.",
        AskForApproval::OnRequest,
        PermissionProfile::Disabled,
    )
    .await?;

    assert_eq!(
        wait_for_mcp_tool_call_item(&test, read_call_id, McpToolCallStatus::InProgress).await,
        Some(true)
    );
    let EventMsg::McpToolCallBegin(read_begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(read_begin.call_id, read_call_id);
    assert_eq!(read_begin.read_only_hint, Some(true));

    assert_eq!(
        wait_for_mcp_tool_call_item(&test, read_call_id, McpToolCallStatus::Completed).await,
        Some(true)
    );
    // The write is asked about before it starts.
    let EventMsg::RequestUserInput(request) = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::RequestUserInput(_)
                | EventMsg::McpToolCallBegin(_)
                | EventMsg::TurnComplete(_)
        )
    })
    .await
    else {
        panic!("write app action should prompt in writes mode");
    };
    assert_eq!(request.call_id, write_call_id);
    allow(&test, request).await?;

    assert_eq!(
        wait_for_mcp_tool_call_item(&test, write_call_id, McpToolCallStatus::InProgress).await,
        Some(false)
    );
    let EventMsg::McpToolCallBegin(write_begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(write_begin.call_id, write_call_id);
    assert_eq!(write_begin.read_only_hint, Some(false));

    assert_eq!(
        wait_for_mcp_tool_call_item(&test, write_call_id, McpToolCallStatus::Completed).await,
        Some(false)
    );
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(responses.requests().len(), 3);
    recorded_apps_tool_call_by_call_id(&server, read_call_id).await;
    recorded_apps_tool_call_by_call_id(&server, write_call_id).await;

    test.codex.ensure_rollout_materialized().await;
    test.codex.flush_rollout().await?;
    let rollout_path = test.codex.rollout_path().expect("rollout path");
    let persisted_hints = tokio::fs::read_to_string(rollout_path)
        .await?
        .lines()
        .map(codex_rollout::parse_rollout_line)
        .collect::<serde_json::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|line| match line.item {
            RolloutItem::EventMsg(EventMsg::McpToolCallEnd(event))
                if event.call_id == read_call_id || event.call_id == write_call_id =>
            {
                Some((event.call_id, event.read_only_hint))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        persisted_hints,
        vec![
            (read_call_id.to_string(), Some(true)),
            (write_call_id.to_string(), Some(false)),
        ]
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_tool_call_metadata_uses_captured_step_after_request_user_input() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let request_user_input_call_id = "user-input-call";
    let calendar_call_id = "calendar-call-after-user-input";
    let request_user_input_args = json!({
        "questions": [{
            "id": "confirm_path",
            "header": "Confirm",
            "question": "Proceed with the plan?",
            "options": [{
                "label": "Yes (Recommended)",
                "description": "Continue the current plan."
            }, {
                "label": "No",
                "description": "Stop and revisit the approach."
            }]
        }]
    })
    .to_string();
    let calendar_args = serde_json::to_string(&json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z"
    }))?;
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(
                    request_user_input_call_id,
                    "request_user_input",
                    &request_user_input_args,
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call_with_namespace(
                    calendar_call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_CREATE_TOOL,
                    &calendar_args,
                ),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-1", "done"),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;

    let model_a = "mcp-metadata-a";
    let model_b = "mcp-metadata-b";
    let models = attribution_models([model_a, model_b]);
    let mut builder = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_model(model_a)
        .with_config(move |config| {
            set_calendar_approval_mode(config, AppToolApproval::Approve);
            config
                .features
                .enable(Feature::DefaultModeRequestUserInput)
                .expect("question tool enabled");
            config
                .features
                .enable(Feature::StepModelSwitching)
                .expect("test config should allow feature update");
            config.model_catalog = Some(ModelsResponse { models });
            config.model_reasoning_effort = Some(ReasoningEffort::Low);
        });
    let test = builder.build(&server).await?;

    submit_user_turn(
        &test,
        "Ask for confirmation, then create a calendar event.",
        AskForApproval::Never,
        PermissionProfile::Disabled,
    )
    .await?;

    apply_turn_attribution_update(&test, request_user_input_call_id, model_b).await?;

    let EventMsg::McpToolCallBegin(begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(begin.call_id, calendar_call_id);

    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(mock.requests().len(), 3);
    let apps_tool_call = recorded_apps_tool_call_by_call_id(&server, calendar_call_id).await;

    assert_eq!(
        apps_tool_call
            .pointer("/params/_meta/x-codex-turn-metadata/user_input_requested_during_turn"),
        Some(&json!(true))
    );
    assert_eq!(
        apps_tool_call.pointer("/params/_meta/x-codex-turn-metadata/model"),
        Some(&json!(model_b))
    );
    assert_eq!(
        apps_tool_call.pointer("/params/_meta/x-codex-turn-metadata/reasoning_effort"),
        Some(&json!("high"))
    );

    Ok(())
}
