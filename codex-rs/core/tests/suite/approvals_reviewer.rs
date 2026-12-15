//! The approvals reviewer decides a command before the user is asked: it lets it run once,
//! denies it with a reason the model reads, or leaves it to the user.

use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::ApprovalsReviewerSettings;
use codex_core::config::Constrained;
use codex_core::sandboxing::SandboxPermissions;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::SandboxPolicy;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ResponseMock;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::local_selections;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

/// A conversation in Workspace mode whose reviewer is the test's own model.
async fn reviewed_conversation(server: &MockServer) -> Result<TestCodex> {
    let mut builder = test_codex().with_config(|config| {
        config.permissions.approval_policy = Constrained::allow_any(AskForApproval::OnRequest);
        config
            .set_legacy_sandbox_policy(SandboxPolicy::new_read_only_policy())
            .expect("set sandbox policy");
        config.approvals_reviewer = ApprovalsReviewer::AutoReview;
        config.approvals_reviewer_settings = ApprovalsReviewerSettings {
            provider: Some(config.model_provider_id.clone()),
            model: config.model.clone(),
            timeout_ms: None,
        };
    });
    builder.build(server).await
}

/// The model asks to run `command` outside the sandbox; the reviewer answers `review`, and the
/// model then finishes. Returns the reviewer's request and the follow-up request.
async fn mount_escalated_command(
    server: &MockServer,
    call_id: &str,
    command: &str,
    review: &str,
) -> Result<(ResponseMock, ResponseMock)> {
    let args = json!({
        "cmd": command,
        "yield_time_ms": 10_000,
        "sandbox_permissions": SandboxPermissions::RequireEscalated,
        "justification": "write the file the user asked for",
    });
    mount_sse_once(
        server,
        sse(vec![
            ev_response_created(call_id),
            ev_function_call(call_id, "exec_command", &serde_json::to_string(&args)?),
            ev_completed(call_id),
        ]),
    )
    .await;
    let reviewer = mount_sse_once(
        server,
        sse(vec![
            ev_response_created("review"),
            ev_assistant_message("review", review),
            ev_completed("review"),
        ]),
    )
    .await;
    let follow_up = mount_sse_once(
        server,
        sse(vec![
            ev_assistant_message(call_id, "done"),
            ev_completed(call_id),
        ]),
    )
    .await;
    Ok((reviewer, follow_up))
}

async fn submit_turn(test: &TestCodex, prompt: &str) -> Result<()> {
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: prompt.into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(test.config.cwd.clone())),
                approval_policy: Some(AskForApproval::OnRequest),
                sandbox_policy: Some(SandboxPolicy::new_read_only_policy()),
                model: Some(test.session_configured.model.clone()),
                effort: Some(None),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

/// The first approval request, if one comes before the turn ends.
async fn approval_request(
    test: &TestCodex,
) -> Option<codex_protocol::protocol::ExecApprovalRequestEvent> {
    match wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await
    {
        EventMsg::ExecApprovalRequest(request) => Some(request),
        _ => None,
    }
}

fn touch(test: &TestCodex, name: &str) -> Result<(std::path::PathBuf, String)> {
    let target = test.cwd.path().join(name);
    let command = format!(
        "echo hello > {}",
        shlex::try_join([target.to_string_lossy().as_ref()])?
    );
    Ok((target, command))
}

#[tokio::test(flavor = "current_thread")]
async fn an_allowed_command_runs_without_asking_the_user() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    let (target, command) = touch(&test, "allowed.txt")?;
    let (reviewer, follow_up) = mount_escalated_command(
        &server,
        "allowed",
        &command,
        r#"{"decision":"allow","risk":"low","rationale":"writes the requested file"}"#,
    )
    .await?;

    submit_turn(&test, "write hello to allowed.txt").await?;
    assert!(approval_request(&test).await.is_none());

    assert_eq!(std::fs::read_to_string(&target)?, "hello\n");
    let review = reviewer.single_request().body_json();
    assert_eq!(review["max_output_tokens"], json!(1024));
    assert!(review.to_string().contains("JT's command safety reviewer"));
    assert!(review.to_string().contains("write hello to allowed.txt"));
    assert!(review.to_string().contains("allowed.txt"));
    let output = follow_up.single_request().function_call_output("allowed");
    assert!(!output.to_string().contains("denied"), "{output}");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_loaded_conversation_uses_the_refreshed_reviewer_model() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    let mut config = test.config.clone();
    config.approvals_reviewer_settings.model = Some("gpt-6-sol".to_string());
    test.codex.refresh_runtime_config(config).await;

    let (target, command) = touch(&test, "refreshed.txt")?;
    let (reviewer, follow_up) = mount_escalated_command(
        &server,
        "refreshed",
        &command,
        r#"{"decision":"allow","risk":"low","rationale":"writes the requested file"}"#,
    )
    .await?;
    submit_turn(&test, "write hello to refreshed.txt").await?;
    let approval = approval_request(&test).await;
    assert!(approval.is_none(), "{approval:?}");
    assert_eq!(std::fs::read_to_string(&target)?, "hello\n");
    assert_eq!(
        reviewer.single_request().body_json()["model"],
        json!("gpt-6-sol")
    );
    assert_eq!(
        follow_up.single_request().body_json()["model"],
        json!(test.session_configured.model)
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_denied_command_tells_the_model_why_without_asking_the_user() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    let (target, command) = touch(&test, "denied.txt")?;
    let (_reviewer, follow_up) = mount_escalated_command(
        &server,
        "denied",
        &command,
        r#"{"decision":"deny","risk":"high","rationale":"a narrower path exists"}"#,
    )
    .await?;

    submit_turn(&test, "write hello to denied.txt").await?;
    assert!(approval_request(&test).await.is_none());

    assert!(!target.exists());
    let output = follow_up
        .single_request()
        .function_call_output("denied")
        .to_string();
    assert!(
        output.contains(
            "Command denied by the approvals reviewer (risk=high): a narrower path exists"
        ),
        "{output}"
    );
    assert!(output.contains("materially safer alternative"), "{output}");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn an_answer_the_reviewer_cannot_give_goes_to_the_user() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    let (target, command) = touch(&test, "asked.txt")?;
    let _ = mount_escalated_command(&server, "asked", &command, "I am not sure.").await?;

    submit_turn(&test, "write hello to asked.txt").await?;
    let request = approval_request(&test)
        .await
        .expect("the user is asked when the reviewer gives no verdict");
    let reason = request.reason.clone().unwrap_or_default();
    assert!(
        reason.contains(
            "The approvals reviewer left this to you (risk=unknown): command reviewer returned no parseable JSON"
        ),
        "{reason}"
    );
    test.codex
        .submit(Op::ExecApproval {
            id: request.effective_approval_id(),
            turn_id: None,
            decision: ReviewDecision::Approved,
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert_eq!(std::fs::read_to_string(&target)?, "hello\n");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_reviewer_tool_call_cannot_authorize_a_command() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    let (target, command) = touch(&test, "unexpected-tool.txt")?;
    mount_sse_once(
        &server,
        sse(vec![
            ev_function_call(
                "command",
                "exec_command",
                &json!({
                    "cmd": command,
                    "sandbox_permissions": "require_escalated",
                    "justification": "write the requested file",
                })
                .to_string(),
            ),
            ev_completed("command"),
        ]),
    )
    .await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("review", r#"{"decision":"allow","risk":"low"}"#),
            ev_function_call("unexpected", "exec_command", r#"{"cmd":"true"}"#),
            ev_completed("review"),
        ]),
    )
    .await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("done", "done"),
            ev_completed("done"),
        ]),
    )
    .await;
    submit_turn(&test, "write the requested file").await?;
    let request = approval_request(&test)
        .await
        .expect("tool use is not a completed review");
    assert!(!target.exists());
    assert!(
        request
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("model requested a tool")
    );
    test.codex
        .submit(Op::ExecApproval {
            id: request.effective_approval_id(),
            turn_id: None,
            decision: ReviewDecision::Denied {
                rejection: "no".to_string(),
            },
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert!(!target.exists());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn the_third_denial_in_a_row_goes_to_the_user() -> Result<()> {
    let server = start_mock_server().await;
    let test = reviewed_conversation(&server).await?;
    for (index, call_id) in ["first", "second", "third"].into_iter().enumerate() {
        let (_, command) = touch(&test, &format!("{call_id}.txt"))?;
        let _ = mount_escalated_command(
            &server,
            call_id,
            &command,
            r#"{"decision":"deny","risk":"medium","rationale":"not needed"}"#,
        )
        .await?;
        submit_turn(&test, call_id).await?;
        let request = approval_request(&test).await;
        if index < 2 {
            assert!(request.is_none(), "denial {call_id} asked the user");
            continue;
        }
        let request = request.expect("the third denial is the user's");
        assert!(
            request
                .reason
                .as_deref()
                .unwrap_or_default()
                .contains("The approvals reviewer denied 3 commands in a row"),
        );
        test.codex
            .submit(Op::ExecApproval {
                id: request.effective_approval_id(),
                turn_id: None,
                decision: ReviewDecision::Denied {
                    rejection: "no".to_string(),
                },
            })
            .await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn the_reviewer_requires_a_complete_provider_response() -> Result<()> {
    let server = start_mock_server().await;
    let reviewer = start_mock_server().await;
    let reviewer_url = reviewer.uri();
    let test = test_codex()
        .with_config(move |config| {
            config.permissions.approval_policy = Constrained::allow_any(AskForApproval::OnRequest);
            config.approvals_reviewer = ApprovalsReviewer::AutoReview;
            config.model_providers.insert(
                "anthropic".to_string(),
                ModelProviderInfo {
                    base_url: Some(reviewer_url),
                    request_max_retries: Some(0),
                    stream_max_retries: Some(0),
                    ..ModelProviderInfo::create_anthropic_provider()
                },
            );
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "anthropic:default",
                    ProfileCredential::ApiKey {
                        provider: "anthropic".to_string(),
                        key: "sk-ant-test".to_string(),
                        email: None,
                        display_name: None,
                        metadata: Default::default(),
                    },
                )
                .expect("store test credential");
        })
        .build(&server)
        .await?;

    for stop_reason in ["end_turn", "max_tokens", "tool_use"] {
        let frames = [
            json!({"type":"message_start","message":{"id":"review","model":"claude-haiku-5-5","usage":{"input_tokens":10,"output_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":r#"{"decision":"allow","risk":"low","rationale":"requested file"}"#}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":stop_reason},"usage":{"output_tokens":20}}),
            json!({"type":"message_stop"}),
        ];
        let body: String = frames
            .iter()
            .map(|frame| {
                format!(
                    "event: {}\ndata: {frame}\n\n",
                    frame["type"].as_str().unwrap()
                )
            })
            .collect();
        let _review = Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .expect(1)
            .mount_as_scoped(&reviewer)
            .await;
        let (target, command) = touch(&test, &format!("{stop_reason}.txt"))?;
        mount_sse_once(
            &server,
            sse(vec![
                ev_function_call(
                    stop_reason,
                    "exec_command",
                    &json!({
                        "cmd": command,
                        "sandbox_permissions": "require_escalated",
                        "justification": "write the requested file",
                    })
                    .to_string(),
                ),
                ev_completed(stop_reason),
            ]),
        )
        .await;
        let follow_up = mount_sse_once(
            &server,
            sse(vec![
                ev_assistant_message("done", "done"),
                ev_completed("done"),
            ]),
        )
        .await;
        submit_turn(&test, "write the requested file").await?;
        if stop_reason == "end_turn" {
            assert!(approval_request(&test).await.is_none());
            assert_eq!(std::fs::read_to_string(&target)?, "hello\n");
        } else {
            let request = approval_request(&test)
                .await
                .expect("incomplete review must ask the user");
            assert!(!target.exists());
            assert!(
                request
                    .reason
                    .as_deref()
                    .unwrap_or_default()
                    .contains("model stopped without a complete response")
            );
            test.codex
                .submit(Op::ExecApproval {
                    id: request.effective_approval_id(),
                    turn_id: None,
                    decision: ReviewDecision::Denied {
                        rejection: "no".to_string(),
                    },
                })
                .await?;
            wait_for_event(&test.codex, |event| {
                matches!(event, EventMsg::TurnComplete(_))
            })
            .await;
        }
        assert_eq!(follow_up.requests().len(), 1);
    }
    let requests = reviewer.received_requests().await.unwrap();
    let budgets: Vec<_> = requests
        .iter()
        .filter(|request| request.url.path() == "/v1/messages")
        .map(|request| {
            serde_json::from_slice::<serde_json::Value>(&request.body).unwrap()["max_tokens"]
                .clone()
        })
        .collect();
    assert_eq!(budgets, vec![json!(1024); 3]);
    Ok(())
}
