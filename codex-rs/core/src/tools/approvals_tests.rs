use super::*;
use crate::session::tests::make_session_and_context_with_rx;
use codex_protocol::approvals::NetworkPolicyAmendment;
use codex_protocol::openai_models::ModelInfo;
use pretty_assertions::assert_eq;

/// JT's catalog model, renamed for the test.
fn catalog_model_info(slug: &str) -> ModelInfo {
    let mut model_info =
        codex_models_manager::test_support::construct_model_info_offline_for_tests(
            "gpt-5.6-terra",
            &codex_models_manager::ModelsManagerConfig::default(),
        )
        .unwrap_or_else(|err| panic!("bundled catalog should include gpt-5.6-terra: {err}"));
    model_info.slug = slug.to_string();
    model_info
}

#[test]
fn approval_resolution_rejects_denied_network_policy_amendment() {
    let resolution = ApprovalResolution {
        decision: ReviewDecision::NetworkPolicyAmendment {
            network_policy_amendment: NetworkPolicyAmendment {
                host: "denied.example.com".to_string(),
                action: NetworkPolicyRuleAction::Deny,
            },
        },
        reviewed: false,
    };

    assert!(matches!(
        resolution.into_tool_result(&catalog_model_info("acting-model")),
        Err(ToolError::Rejected(rejection)) if rejection == "rejected by user"
    ));
}

#[test]
fn approval_resolution_rejects_mcp_policy_amendment() {
    let resolution = ApprovalResolution {
        decision: ReviewDecision::ApprovedMcpPolicyAmendment,
        reviewed: false,
    };

    assert!(matches!(
        resolution.into_tool_result(&catalog_model_info("acting-model")),
        Err(ToolError::Rejected(rejection)) if rejection == "Error while requesting approval"
    ));
}

#[test]
fn approval_resolution_aborts_turn_when_approval_is_aborted() {
    let resolution = ApprovalResolution {
        decision: ReviewDecision::Abort,
        reviewed: false,
    };

    assert!(matches!(
        resolution.into_tool_result(&catalog_model_info("acting-model")),
        Err(ToolError::Codex(error))
            if matches!(
                error.details(),
                codex_protocol::error::CodexErrorDetails::TurnAborted
            )
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn non_utf8_cwd_preserves_approval_routing() -> anyhow::Result<()> {
    use anyhow::Context;
    use std::os::unix::ffi::OsStringExt;

    let cwd = PathUri::from_abs_path(&AbsolutePathBuf::try_from(PathBuf::from(
        std::ffi::OsString::from_vec(b"/tmp/non-utf8-\xe9".to_vec()),
    ))?);
    let (session, turn, events) = make_session_and_context_with_rx().await;
    *session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
    let context = ApprovalContext {
        review_context: ApprovalReviewContext::from(&turn),
        call_id: "non-utf8-cwd".to_string(),
        tool_name: ToolName::plain("exec_command"),
        approval_reason: None,
        retry_reason: None,
        network_approval_context: None,
    };
    let action = ApprovalAction::ExecCommand {
        id: context.call_id.clone(),
        environment_id: codex_exec_server::LOCAL_ENVIRONMENT_ID.to_string(),
        command: vec!["npm".to_string(), "install".to_string()],
        cwd: cwd.clone(),
        sandbox_permissions: SandboxPermissions::RequireEscalated,
        additional_permissions: None,
        justification: None,
        tty: false,
        proposed_execpolicy_amendment: None,
    };
    let reviewed = std::sync::atomic::AtomicBool::new(false);
    let approval = session.request_user_approval(&action, &context, &reviewed);
    tokio::pin!(approval);
    tokio::select! {
        decision = &mut approval => panic!("expected a user prompt, got {decision:?}"),
        event = events.recv() => {
            let codex_protocol::protocol::EventMsg::ExecApprovalRequest(request) =
                event.context("receive user prompt")?.msg
            else { panic!("expected a command approval prompt"); };
            assert_eq!(request.cwd, codex_utils_path_uri::LegacyAppPathString::from(cwd));
            assert_eq!(request.command, vec!["npm", "install"]);
            session.notify_approval(&request.call_id, ReviewDecision::Approved).await;
        }
    }
    assert_eq!(approval.await, ReviewDecision::Approved);
    assert!(events.try_recv().is_err());
    Ok(())
}
