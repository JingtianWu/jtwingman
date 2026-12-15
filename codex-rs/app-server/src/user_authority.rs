//! What a connection may do in the user's name. Approving something, widening what JT may do, going
//! on after a pause and speaking as the user are the user's own acts in JT's window, so they are
//! taken only from JT.app's own process: the kernel and the process's signature say that it is
//! (`ConnectionOrigin::JtApp`). JT's relay does not count, since an agent's command can run it and
//! write to it, nor do other sockets or standard input. Such a client still reads, declines, cancels,
//! pauses, stops and tidies conversations.
//!
//! Development is weaker: a backend that no team signed cannot tell JT.app from any other process of
//! its user, so every connection of it acts for the user, an agent's included.

use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::CommandExecutionRequestApprovalResponse;
use codex_app_server_protocol::DelegationControlAction;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::FileChangeRequestApprovalResponse;
use codex_app_server_protocol::LocalClientRequest as ClientRequest;
use codex_app_server_protocol::LocalServerRequest as ServerRequest;
use codex_app_server_protocol::LocalThreadResumeParams;
use codex_app_server_protocol::LocalThreadSettingsUpdateParams;
use codex_app_server_protocol::LocalThreadStartParams;
use codex_app_server_protocol::McpServerElicitationAction;
use codex_app_server_protocol::McpServerElicitationRequestResponse;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use serde::de::DeserializeOwned;

use crate::transport::ConnectionOrigin;
use crate::transport::backend_is_team_signed;

/// Whom a connection acts for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Authority {
    /// The user, in JT's own window.
    User,
    /// Itself: any other client.
    Client,
}

impl Authority {
    pub(crate) fn of(origin: ConnectionOrigin) -> Self {
        Self::of_backend(origin, backend_is_team_signed())
    }

    fn of_backend(origin: ConnectionOrigin, team_signed: bool) -> Self {
        match origin {
            ConnectionOrigin::JtApp => Self::User,
            ConnectionOrigin::Stdio | ConnectionOrigin::InProcess | ConnectionOrigin::WebSocket => {
                if team_signed {
                    Self::Client
                } else {
                    Self::User
                }
            }
        }
    }
}

/// What a client that is not JT.app hears when it tries `act`.
pub(crate) fn refusal(act: &str) -> String {
    format!("only the user can {act}, in JT's own window")
}

/// The user's act `request` performs, or `None` when any client may send it. Every method is listed,
/// so a new one does not compile until it is decided here, and one the backend does not know is
/// refused before this.
///
/// `delegation/respond` is decided with the request it answers (`crate::delegations::respond`):
/// any client may decline one.
pub(crate) fn users_act(request: &ClientRequest) -> Option<&'static str> {
    const SETTINGS: &str = "change what JT may do";
    const WORDS: &str = "talk to JT";
    match request {
        // Every field is named, so a new one is decided here too.
        ClientRequest::ThreadStart {
            params:
                LocalThreadStartParams {
                    approval_policy,
                    approvals_reviewer,
                    sandbox,
                    permissions,
                    config,
                    cwd,
                    runtime_workspace_roots,
                    environments,
                    selected_capability_roots,
                    dynamic_tools,
                    base_instructions,
                    developer_instructions,
                    model: _,
                    model_provider: _,
                    service_tier: _,
                    service_name: _,
                    personality: _,
                    ephemeral: _,
                    history_mode: _,
                    session_start_source: _,
                    thread_source: _,
                    project_id: _,
                    mock_experimental_field: _,
                },
            ..
        } => (approval_policy.is_some()
            || approvals_reviewer.is_some()
            || sandbox.is_some()
            || permissions.is_some()
            || config.is_some()
            || cwd.is_some()
            || runtime_workspace_roots.is_some()
            || environments.is_some()
            || selected_capability_roots.is_some()
            || dynamic_tools.is_some()
            || base_instructions.is_some()
            || developer_instructions.is_some())
        .then_some(SETTINGS),
        ClientRequest::ThreadResume {
            params:
                LocalThreadResumeParams {
                    // A history of its own could hold words the user never said.
                    history,
                    path,
                    approval_policy,
                    approvals_reviewer,
                    sandbox,
                    permissions,
                    config,
                    cwd,
                    runtime_workspace_roots,
                    base_instructions,
                    developer_instructions,
                    thread_id: _,
                    model: _,
                    model_provider: _,
                    service_tier: _,
                    personality: _,
                    exclude_turns: _,
                    initial_turns_page: _,
                },
            ..
        } => (history.is_some()
            || path.is_some()
            || approval_policy.is_some()
            || approvals_reviewer.is_some()
            || sandbox.is_some()
            || permissions.is_some()
            || config.is_some()
            || cwd.is_some()
            || runtime_workspace_roots.is_some()
            || base_instructions.is_some()
            || developer_instructions.is_some())
        .then_some(SETTINGS),
        ClientRequest::ThreadSettingsUpdate {
            params:
                LocalThreadSettingsUpdateParams {
                    approval_policy,
                    approvals_reviewer,
                    sandbox_policy,
                    permissions,
                    cwd,
                    thread_id: _,
                    model: _,
                    service_tier: _,
                    effort: _,
                    summary: _,
                    personality: _,
                },
            ..
        } => (approval_policy.is_some()
            || approvals_reviewer.is_some()
            || sandbox_policy.is_some()
            || permissions.is_some()
            || cwd.is_some())
        .then_some(SETTINGS),
        ClientRequest::ConfigValueWrite { .. }
        | ClientRequest::ConfigBatchWrite { .. }
        | ClientRequest::McpServerRefresh { .. }
        | ClientRequest::McpServerOauthLogin { .. }
        | ClientRequest::SkillsConfigWrite { .. }
        | ClientRequest::SkillsExtraRootsSet { .. }
        | ClientRequest::ExperimentalFeatureEnablementSet { .. } => Some(SETTINGS),
        ClientRequest::LoginAccount { .. } | ClientRequest::LogoutAccount { .. } => {
            Some("change JT's accounts")
        }
        ClientRequest::GetAuthStatus { params, .. } => {
            (params.include_token == Some(true)).then_some("take JT's key")
        }
        // Which process is JT, which its agents never act on, and what drives the desktop.
        ClientRequest::DesktopDriverAttach { .. } => Some("attach JT.app"),
        // JT's own gate stands before a model's tool calls, not before these, which a server serves
        // with the user's sign-in.
        ClientRequest::McpServerToolCall { .. } | ClientRequest::McpResourceRead { .. } => {
            Some("use a tool server directly")
        }
        // JT takes these as what the user said, and an answer in them can approve.
        ClientRequest::TurnStart { .. }
        | ClientRequest::TurnSteer { .. }
        | ClientRequest::ThreadVoiceStart { .. }
        | ClientRequest::ThreadVoiceAppendAudio { .. }
        | ClientRequest::ThreadVoiceAppendText { .. }
        | ClientRequest::ThreadVoiceAppendSpeech { .. }
        | ClientRequest::ThreadVoiceVoiceTurn { .. }
        | ClientRequest::ThreadVoiceInputMode { .. }
        // What the user heard decides which words of theirs answer it.
        | ClientRequest::ThreadVoicePlayback { .. } => Some(WORDS),
        ClientRequest::PauseSet { params, .. } => {
            (!params.paused).then_some("resume what is paused")
        }
        ClientRequest::DelegationControl { params, .. } => match params.action {
            DelegationControlAction::Resume
            | DelegationControlAction::Retry
            | DelegationControlAction::Release => Some("let paused or ended work go on"),
            DelegationControlAction::Pause
            | DelegationControlAction::Stop
            | DelegationControlAction::Take => None,
        },
        ClientRequest::DelegationRespond { .. }
        | ClientRequest::Initialize { .. }
        | ClientRequest::ServerDiagnostics { .. }
        | ClientRequest::ThreadArchive { .. }
        | ClientRequest::ThreadDelete { .. }
        | ClientRequest::ThreadUnsubscribe { .. }
        | ClientRequest::ThreadIncrementElicitation { .. }
        | ClientRequest::ThreadDecrementElicitation { .. }
        | ClientRequest::ThreadSetName { .. }
        | ClientRequest::ThreadMetadataUpdate { .. }
        | ClientRequest::ThreadMemoryModeSet { .. }
        | ClientRequest::MemoryReset { .. }
        | ClientRequest::ThreadUnarchive { .. }
        | ClientRequest::ThreadCompactStart { .. }
        | ClientRequest::ThreadList { .. }
        | ClientRequest::ThreadSearch { .. }
        | ClientRequest::ThreadSearchOccurrences { .. }
        | ClientRequest::ThreadLoadedList { .. }
        | ClientRequest::ThreadRead { .. }
        | ClientRequest::ThreadTurnsList { .. }
        | ClientRequest::ThreadItemsList { .. }
        | ClientRequest::ThreadTimelineList { .. }
        | ClientRequest::SkillsList { .. }
        | ClientRequest::TurnInterrupt { .. }
        // A model and its effort only.
        | ClientRequest::TurnSettingsUpdate { .. }
        | ClientRequest::ThreadVoiceStop { .. }
        | ClientRequest::ThreadVoiceAttachmentLimits { .. }
        | ClientRequest::ThreadVoiceListVoices { .. }
        | ClientRequest::ModelList { .. }
        | ClientRequest::ModelProviderList { .. }
        | ClientRequest::ModelProviderCapabilitiesRead { .. }
        | ClientRequest::ExperimentalFeatureList { .. }
        | ClientRequest::PermissionProfileList { .. }
        | ClientRequest::MockExperimentalMethod { .. }
        | ClientRequest::EnvironmentInfo { .. }
        | ClientRequest::EnvironmentStatus { .. }
        | ClientRequest::McpServerStatusList { .. }
        | ClientRequest::GetAccount { .. }
        | ClientRequest::GetConversationSummary { .. }
        | ClientRequest::ConfigRead { .. }
        | ClientRequest::ConfigRequirementsRead { .. }
        | ClientRequest::CancelLoginAccount { .. }
        | ClientRequest::DelegationList { .. }
        | ClientRequest::DelegationRead { .. }
        | ClientRequest::NoticeList { .. }
        | ClientRequest::NoticeRead { .. }
        | ClientRequest::NoticeDismiss { .. }
        | ClientRequest::NoticeSnooze { .. }
        | ClientRequest::PauseRead { .. }
        | ClientRequest::ScheduleList { .. }
        | ClientRequest::UsageReport { .. } => None,
    }
}

/// Whether `result` grants what `request` asked: an approval, an answer or a tool's result, anything
/// but a plain refusal. Such an answer is the user's act, whichever connection was asked.
pub(crate) fn grants(request: &ServerRequest, result: &serde_json::Value) -> bool {
    fn refuses<T: DeserializeOwned>(result: &serde_json::Value, no: impl Fn(T) -> bool) -> bool {
        serde_json::from_value(result.clone()).is_ok_and(no)
    }
    match request {
        ServerRequest::CommandExecutionRequestApproval { .. } => {
            !refuses(result, |answer: CommandExecutionRequestApprovalResponse| {
                matches!(
                    answer.decision,
                    CommandExecutionApprovalDecision::Decline
                        | CommandExecutionApprovalDecision::Cancel
                )
            })
        }
        ServerRequest::FileChangeRequestApproval { .. } => {
            !refuses(result, |answer: FileChangeRequestApprovalResponse| {
                matches!(
                    answer.decision,
                    FileChangeApprovalDecision::Decline | FileChangeApprovalDecision::Cancel
                )
            })
        }
        ServerRequest::PermissionsRequestApproval { .. } => {
            result.get("permissions") != Some(&serde_json::json!({}))
        }
        // JT's gates ask through questions too, so any answer could be a yes.
        ServerRequest::ToolRequestUserInput { .. } => {
            !refuses(result, |answer: ToolRequestUserInputResponse| {
                answer.answers.is_empty()
            })
        }
        ServerRequest::McpServerElicitationRequest { .. } => {
            !refuses(result, |answer: McpServerElicitationRequestResponse| {
                matches!(
                    answer.action,
                    McpServerElicitationAction::Decline | McpServerElicitationAction::Cancel
                )
            })
        }
        ServerRequest::DynamicToolCall { .. } => true,
        ServerRequest::CurrentTimeRead { .. } => false,
    }
}

#[cfg(test)]
#[path = "user_authority_tests.rs"]
mod tests;
