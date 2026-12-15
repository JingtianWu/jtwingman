//! JT's authority gate: before any tool runs, the tool rules decide whether it may. A tool no
//! rule names runs, except an MCP tool, which its server's approval mode and the tool's own
//! annotations decide.

use crate::exec_policy::prompt_is_rejected_by_policy;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::approvals::ApprovalAction;
use crate::tools::approvals::ApprovalContext;
use crate::tools::approvals::ApprovalReviewContext;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::sandboxing::ToolError;
use codex_config::types::AppToolApproval;
use codex_execpolicy::Decision;
use codex_execpolicy::ToolCallTarget;
use codex_mcp::McpPermissionPromptAutoApproveContext;
use codex_mcp::PreparedMcpCall;
use codex_mcp::mcp_permission_prompt_is_auto_approved;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::request_user_input::RequestUserInputArgs;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_tools::ToolName;
use codex_tools::code_mode_name_for_tool_name;
use rmcp::model::ToolAnnotations;
use serde::Serialize;

pub(crate) const TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX: &str = "tool_call_approval";
const TOOL_CALL_APPROVAL_ACCEPT: &str = "Allow";
pub(crate) const TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION: &str = "Allow for this session";
pub(crate) const TOOL_CALL_APPROVAL_ACCEPT_ALWAYS: &str = "Always allow";
pub(crate) const TOOL_CALL_APPROVAL_DENY: &str = "Deny";
const MCP_PROMPT_UNDER_NEVER: &str =
    "MCP tool call requires approval, but approval policy is never";
/// How many characters of a tool's or its MCP server's name the question carries: voice speaks
/// its sentence, so the names a server supplies stay short.
const QUESTION_NAME_CHARS: usize = 64;

/// A tool the user allowed for the rest of the session, named as the rules name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ToolCallApprovalKey {
    tool_call_approval: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    mcp_server: Option<String>,
}

impl ToolCallApprovalKey {
    fn tool(name: &str) -> Self {
        Self {
            tool_call_approval: name.to_string(),
            mcp_server: None,
        }
    }

    pub(crate) fn mcp(server: &str, tool: &str) -> Self {
        Self {
            tool_call_approval: tool.to_string(),
            mcp_server: Some(server.to_string()),
        }
    }

    /// The MCP server and tool the key names, when it names an MCP tool.
    pub(crate) fn mcp_tool(&self) -> Option<(&str, &str)> {
        Some((self.mcp_server.as_deref()?, &self.tool_call_approval))
    }
}

/// Why the gate asks about a call, which decides what it offers and when it may not ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolCallAsk {
    /// A rule says to ask.
    Rule,
    /// No rule names the MCP tool, and its server's approval mode asks: per call in `prompt`
    /// and `writes`, with a session grant and, where the server may keep one, a lasting grant
    /// in `auto`.
    McpApprovalMode {
        approval_policy: AskForApproval,
        session: bool,
        always: bool,
    },
}

impl ToolCallAsk {
    fn offers_session(self) -> bool {
        match self {
            Self::Rule => true,
            Self::McpApprovalMode { session, .. } => session,
        }
    }

    fn offers_always(self) -> bool {
        matches!(self, Self::McpApprovalMode { always: true, .. })
    }
}

/// What the user granted for an MCP call. It is kept only once the call runs on the catalog it
/// was approved for.
pub(crate) struct McpToolGrant {
    pub(crate) decision: ReviewDecision,
    pub(crate) key: ToolCallApprovalKey,
}

/// Decides whether a call to a tool other than an MCP tool may reach it: a rule that names it
/// allows, asks or refuses; a tool no rule names is allowed. Commands keep their own rules,
/// sandbox and approvals.
pub(crate) async fn authorize_tool_call(
    invocation: &ToolInvocation,
    tool: &dyn CoreToolRuntime,
) -> Result<(), FunctionCallError> {
    let tool_name = tool.tool_name();
    let name = code_mode_name_for_tool_name(&tool_name);
    let decision = invocation
        .session
        .services
        .exec_policy
        .current()
        .tool_decision(ToolCallTarget::Tool { name: &name })
        .unwrap_or(Decision::Allow);
    match decision {
        Decision::Allow => Ok(()),
        Decision::Forbidden => Err(refused(&name)),
        Decision::Prompt => {
            let key = ToolCallApprovalKey::tool(&name);
            let decision = ask(
                invocation,
                &tool_name,
                &name,
                /*mcp_server*/ None,
                ToolCallAsk::Rule,
                &key,
            )
            .await?;
            if decision == ReviewDecision::ApprovedForSession {
                remember(&invocation.session, key).await;
            }
            Ok(())
        }
    }
}

/// Decides whether an MCP call may reach its server: a rule that names it decides, otherwise the
/// server's approval mode and the tool's annotations. Returns what the user granted, to keep once
/// the call runs.
pub(crate) async fn authorize_mcp_tool_call(
    invocation: &ToolInvocation,
    tool_name: &ToolName,
    prepared: &PreparedMcpCall,
) -> Result<Option<McpToolGrant>, FunctionCallError> {
    let name = code_mode_name_for_tool_name(tool_name);
    let server = prepared.server_name();
    let tool = prepared.tool_info().tool.name.as_ref();
    let rule = invocation
        .session
        .services
        .exec_policy
        .current()
        .tool_decision(ToolCallTarget::Mcp { server, tool });
    let reason = match rule {
        Some(Decision::Allow) => return Ok(None),
        Some(Decision::Forbidden) => return Err(refused(&name)),
        Some(Decision::Prompt) => ToolCallAsk::Rule,
        None => match mcp_approval_mode_ask(
            prepared.tool_approval_mode(),
            prepared.tool_info().tool.annotations.as_ref(),
            prepared.config().approval_policy.value(),
            prepared.permission_profile(),
            prepared.is_selected_plugin_server(),
        ) {
            Some(reason) => reason,
            None => return Ok(None),
        },
    };
    let key = ToolCallApprovalKey::mcp(server, tool);
    let decision = ask(invocation, tool_name, tool, Some(server), reason, &key).await?;
    Ok(Some(McpToolGrant { decision, key }))
}

/// How the gate treats an MCP call no rule names, as MCP's own approval did: `None` runs it,
/// otherwise it asks for this reason.
fn mcp_approval_mode_ask(
    mode: AppToolApproval,
    annotations: Option<&ToolAnnotations>,
    approval_policy: AskForApproval,
    permission_profile: &PermissionProfile,
    selected_plugin_server: bool,
) -> Option<ToolCallAsk> {
    if mcp_permission_prompt_is_auto_approved(
        approval_policy,
        permission_profile,
        McpPermissionPromptAutoApproveContext {
            tool_approval_mode: Some(mode),
        },
    ) || !requires_mcp_tool_approval_for_mode(annotations, mode)
    {
        return None;
    }
    let session = mode == AppToolApproval::Auto;
    Some(ToolCallAsk::McpApprovalMode {
        approval_policy,
        session,
        always: session && !selected_plugin_server,
    })
}

/// Asks the user about a call, unless they allowed the tool for the session.
async fn ask(
    invocation: &ToolInvocation,
    tool_name: &ToolName,
    name: &str,
    mcp_server: Option<&str>,
    reason: ToolCallAsk,
    key: &ToolCallApprovalKey,
) -> Result<ReviewDecision, FunctionCallError> {
    if reason.offers_session()
        && matches!(
            invocation
                .session
                .services
                .tool_approvals
                .lock()
                .await
                .get(key),
            Some(ReviewDecision::ApprovedForSession)
        )
    {
        return Ok(ReviewDecision::Approved);
    }
    let arguments = match &invocation.payload {
        ToolPayload::Function { arguments } => serde_json::from_str(arguments).ok(),
        _ => None,
    };
    let action = ApprovalAction::ToolCall {
        id: invocation.call_id.clone(),
        tool_name: name.to_string(),
        mcp_server: mcp_server.map(str::to_string),
        arguments,
        ask: reason,
    };
    let ctx = ApprovalContext {
        review_context: ApprovalReviewContext::from(&invocation.step_context),
        call_id: invocation.call_id.clone(),
        tool_name: tool_name.clone(),
        approval_reason: None,
        retry_reason: None,
        network_approval_context: None,
    };
    let name = code_mode_name_for_tool_name(tool_name);
    match invocation.session.request_approval(action, ctx).await {
        Ok(decision) => Ok(decision),
        Err(ToolError::Rejected(reason)) => Err(FunctionCallError::RespondToModel(format!(
            "The tool `{name}` was not run: {reason}"
        ))),
        Err(ToolError::Codex(err)) => Err(FunctionCallError::RespondToModel(format!(
            "The tool `{name}` was not run: {err}"
        ))),
    }
}

/// Keeps the user's "for this session" answer about a tool.
pub(crate) async fn remember(session: &Session, key: ToolCallApprovalKey) {
    session
        .services
        .tool_approvals
        .lock()
        .await
        .put(key, ReviewDecision::ApprovedForSession);
}

fn refused(name: &str) -> FunctionCallError {
    FunctionCallError::RespondToModel(format!(
        "JT's authority rules do not allow the tool `{name}`."
    ))
}

/// Whether an MCP tool no rule names asks under its server's approval mode: in `auto`, a
/// destructive tool asks, a read-only one runs, and one that declares neither asks unless it
/// declares itself neither destructive nor open-world.
fn requires_mcp_tool_approval_for_mode(
    annotations: Option<&ToolAnnotations>,
    approval_mode: AppToolApproval,
) -> bool {
    match approval_mode {
        AppToolApproval::Auto => requires_mcp_tool_approval(annotations),
        AppToolApproval::Prompt => true,
        AppToolApproval::Writes => !annotations
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false),
        AppToolApproval::Approve => false,
    }
}

fn requires_mcp_tool_approval(annotations: Option<&ToolAnnotations>) -> bool {
    let destructive_hint = annotations.and_then(|annotations| annotations.destructive_hint);
    if destructive_hint == Some(true) {
        return true;
    }

    let read_only_hint = annotations
        .and_then(|annotations| annotations.read_only_hint)
        .unwrap_or(false);
    if read_only_hint {
        return false;
    }

    destructive_hint.unwrap_or(true)
        || annotations
            .and_then(|annotations| annotations.open_world_hint)
            .unwrap_or(true)
}

/// Asks the user whether a tool the gate marks for asking may run.
pub(crate) async fn request_tool_call_user_approval(
    sess: &Session,
    turn_context: &TurnContext,
    call_id: &str,
    approval_policy: AskForApproval,
    action: &ApprovalAction,
) -> ReviewDecision {
    let ApprovalAction::ToolCall { id, ask, .. } = action else {
        unreachable!("only tool-call actions ask about a tool call");
    };
    let refusal = match ask {
        ToolCallAsk::Rule => {
            prompt_is_rejected_by_policy(approval_policy, /*prompt_is_rule*/ true)
        }
        ToolCallAsk::McpApprovalMode {
            approval_policy, ..
        } => (*approval_policy == AskForApproval::Never).then_some(MCP_PROMPT_UNDER_NEVER),
    };
    if let Some(reason) = refusal {
        return ReviewDecision::denied(reason);
    }

    let question_id = format!("{TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX}_{id}");
    let args = RequestUserInputArgs {
        questions: vec![tool_call_approval_question(question_id.clone(), action)],
        is_blocking: true,
        auto_resolution_ms: None,
    };
    let response = sess
        .request_user_input(turn_context, call_id.to_string(), args)
        .await
        .map(|accepted| accepted.response);
    match tool_call_approval_answer(response.as_ref(), &question_id, *ask) {
        Some(TOOL_CALL_APPROVAL_ACCEPT) => ReviewDecision::Approved,
        Some(TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION) => ReviewDecision::ApprovedForSession,
        Some(TOOL_CALL_APPROVAL_ACCEPT_ALWAYS) => ReviewDecision::ApprovedMcpPolicyAmendment,
        Some(_) => ReviewDecision::denied("the user declined it"),
        None => ReviewDecision::Abort,
    }
}

fn tool_call_approval_question(
    question_id: String,
    action: &ApprovalAction,
) -> RequestUserInputQuestion {
    let ApprovalAction::ToolCall {
        tool_name,
        mcp_server,
        arguments,
        ask,
        ..
    } = action
    else {
        unreachable!("only tool-call actions ask about a tool call");
    };
    let option = |label: &str, description: &str| RequestUserInputQuestionOption {
        label: label.to_string(),
        description: description.to_string(),
    };
    let mut options = vec![option(
        TOOL_CALL_APPROVAL_ACCEPT,
        "Run the tool and continue.",
    )];
    if ask.offers_session() {
        options.push(option(
            TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION,
            "Run the tool and remember this choice for this session.",
        ));
    }
    if ask.offers_always() {
        options.push(option(
            TOOL_CALL_APPROVAL_ACCEPT_ALWAYS,
            "Run the tool and remember this choice for future tool calls.",
        ));
    }
    options.push(option(TOOL_CALL_APPROVAL_DENY, "Do not run the tool."));
    let capped = |name: &str| match name.char_indices().nth(QUESTION_NAME_CHARS) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_string(),
    };
    let tool_name = capped(tool_name);
    let mut question = match mcp_server {
        Some(server) => format!(
            "Allow the {} MCP server to run tool \"{tool_name}\"?",
            capped(server)
        ),
        None => format!("Allow JT to run the tool \"{tool_name}\"?"),
    };
    if let Some(arguments) = arguments.as_ref().filter(|arguments| {
        !arguments.is_null()
            && arguments
                .as_object()
                .is_none_or(|object| !object.is_empty())
    }) {
        question.push_str("\n\n");
        question.push_str(&arguments.to_string());
    }
    RequestUserInputQuestion {
        id: question_id,
        header: "Approve tool call?".to_string(),
        question,
        is_other: false,
        is_secret: false,
        options: Some(options),
    }
}

/// The option the user chose, or `None` when the question went unanswered. A choice that was not
/// offered counts as the strongest offered allow below it.
fn tool_call_approval_answer(
    response: Option<&RequestUserInputResponse>,
    question_id: &str,
    ask: ToolCallAsk,
) -> Option<&'static str> {
    let answers = &response?.answers.get(question_id)?.answers;
    let chosen = |label: &str| answers.iter().any(|answer| answer == label);
    Some(
        if chosen(TOOL_CALL_APPROVAL_ACCEPT_ALWAYS) && ask.offers_always() {
            TOOL_CALL_APPROVAL_ACCEPT_ALWAYS
        } else if (chosen(TOOL_CALL_APPROVAL_ACCEPT_ALWAYS)
            || chosen(TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION))
            && ask.offers_session()
        {
            TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION
        } else if chosen(TOOL_CALL_APPROVAL_ACCEPT_ALWAYS)
            || chosen(TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION)
            || chosen(TOOL_CALL_APPROVAL_ACCEPT)
        {
            TOOL_CALL_APPROVAL_ACCEPT
        } else {
            TOOL_CALL_APPROVAL_DENY
        },
    )
}

#[cfg(test)]
#[path = "authority_tests.rs"]
mod tests;
