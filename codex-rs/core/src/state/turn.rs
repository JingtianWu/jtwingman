//! Turn-scoped state, input waiters, and active turn metadata.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use codex_diagnostics::GaugeGuard;
use codex_protocol::dynamic_tools::DynamicToolResponse;
use codex_protocol::request_permissions::RequestPermissionProfile;
use codex_protocol::request_permissions::RequestPermissionsResponse;
use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputResponse;
use tokio::sync::oneshot;

use crate::session::TurnInputQueue;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::session::turn_context::TurnEnvironment;
use crate::tasks::AnySessionTask;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::TokenUsage;

/// Metadata about the currently running turn.
pub(crate) struct ActiveTurn {
    pub(crate) task: Option<RunningTask>,
    /// The voice tool calls running now. Each belongs to the turn running when it started, or
    /// to the turn it started.
    pub(crate) realtime: Vec<crate::realtime_tools::ExecutionOwner>,
    /// The turn voice started for its tool calls while no task ran. Calls arriving meanwhile
    /// join it, and reasoning that starts meanwhile runs in it.
    pub(crate) voice_turn: Option<VoiceTurn>,
    pub(crate) turn_state: Arc<Mutex<TurnState>>,
}

impl Default for ActiveTurn {
    fn default() -> Self {
        Self {
            task: None,
            realtime: Vec::new(),
            voice_turn: None,
            turn_state: Arc::new(Mutex::new(TurnState::default())),
        }
    }
}

impl ActiveTurn {
    pub(crate) fn context_for(&self, sub_id: &str) -> Option<Arc<TurnContext>> {
        self.task
            .as_ref()
            .map(|task| &task.turn_context)
            .filter(|turn| turn.sub_id == sub_id)
            .or_else(|| {
                self.realtime
                    .iter()
                    .map(|owner| &owner.turn)
                    .find(|turn| turn.sub_id == sub_id)
            })
            .cloned()
    }

    pub(crate) fn execution_context(&self) -> Option<Arc<TurnContext>> {
        self.task
            .as_ref()
            .map(|task| Arc::clone(&task.turn_context))
            .or_else(|| self.realtime.last().map(|owner| Arc::clone(&owner.turn)))
    }
}

/// A turn voice started for its tool calls.
pub(crate) struct VoiceTurn {
    pub(crate) turn: Arc<TurnContext>,
    /// A reasoning task runs in it now and ends it.
    pub(crate) adopted: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TaskKind {
    Regular,
    Compact,
}

pub(crate) struct RunningTask {
    pub(crate) done: Arc<Notify>,
    pub(crate) kind: TaskKind,
    pub(crate) task: Arc<dyn AnySessionTask>,
    pub(crate) cancellation_token: CancellationToken,
    pub(crate) handle: AbortOnDropHandle<()>,
    pub(crate) turn_context: Arc<TurnContext>,
    pub(crate) _diagnostics_guard: GaugeGuard,
    // Timer recorded when the task drops to capture the full turn duration.
    pub(crate) _timer: Option<codex_otel::Timer>,
}

/// Mutable state for a single turn.
#[derive(Default)]
pub(crate) struct TurnState {
    pending_approvals: HashMap<String, oneshot::Sender<ReviewDecision>>,
    pending_request_permissions: HashMap<String, PendingRequestPermissions>,
    pending_user_input: HashMap<String, PendingUserInput>,
    pending_dynamic_tools: HashMap<String, oneshot::Sender<DynamicToolResponse>>,
    pub(crate) pending_input: TurnInputQueue,
    pub(crate) tool_calls: u64,
    pub(crate) has_memory_citation: bool,
    pub(crate) token_usage_at_turn_start: TokenUsage,
    /// The last step captured for execution or selected from a speculative fallback.
    /// Remains absent until a step is captured; standalone local compaction has no step.
    pub(crate) last_known_step_context: Option<Arc<StepContext>>,
}

/// The accepted response follows the asynchronous tool waiter.
pub(crate) struct AcceptedUserInputResponse {
    pub(crate) response: RequestUserInputResponse,
}

/// A question the turn put to the user, kept with the channel its answer goes back on.
struct PendingUserInput {
    tx_response: oneshot::Sender<AcceptedUserInputResponse>,
    /// The model's call that asked it.
    call_id: String,
    questions: Vec<RequestUserInputQuestion>,
}

/// A question the turn waits on the user for: what the gate or the model asked.
pub(crate) struct UserInputQuestion<'a> {
    /// The turn the answer goes to.
    pub(crate) turn_id: &'a str,
    pub(crate) call_id: &'a str,
    pub(crate) questions: &'a [RequestUserInputQuestion],
}

pub(crate) struct PendingRequestPermissions {
    pub(crate) tx_response: oneshot::Sender<RequestPermissionsResponse>,
    pub(crate) requested_permissions: RequestPermissionProfile,
    pub(crate) environment: TurnEnvironment,
    pub(crate) turn_context: Arc<TurnContext>,
}

impl TurnState {
    pub(crate) fn insert_pending_approval(
        &mut self,
        key: String,
        tx: oneshot::Sender<ReviewDecision>,
    ) -> Option<oneshot::Sender<ReviewDecision>> {
        self.pending_approvals.insert(key, tx)
    }

    pub(crate) fn remove_pending_approval(
        &mut self,
        key: &str,
    ) -> Option<oneshot::Sender<ReviewDecision>> {
        self.pending_approvals.remove(key)
    }

    pub(crate) fn clear_pending_waiters(&mut self) {
        self.pending_approvals.clear();
        self.pending_request_permissions.clear();
        self.pending_user_input.clear();
        self.pending_dynamic_tools.clear();
    }

    pub(crate) fn insert_pending_request_permissions(
        &mut self,
        key: String,
        pending_request_permissions: PendingRequestPermissions,
    ) -> Option<PendingRequestPermissions> {
        self.pending_request_permissions
            .insert(key, pending_request_permissions)
    }

    pub(crate) fn remove_pending_request_permissions(
        &mut self,
        key: &str,
    ) -> Option<PendingRequestPermissions> {
        self.pending_request_permissions.remove(key)
    }

    /// Keeps `questions`, which call `call_id` put to the user, until the answer comes on `tx`.
    pub(crate) fn insert_pending_user_input(
        &mut self,
        key: String,
        tx: oneshot::Sender<AcceptedUserInputResponse>,
        call_id: String,
        questions: Vec<RequestUserInputQuestion>,
    ) -> Option<oneshot::Sender<AcceptedUserInputResponse>> {
        self.pending_user_input
            .insert(
                key,
                PendingUserInput {
                    tx_response: tx,
                    call_id,
                    questions,
                },
            )
            .map(|pending| pending.tx_response)
    }

    pub(crate) fn remove_pending_user_input(
        &mut self,
        key: &str,
    ) -> Option<oneshot::Sender<AcceptedUserInputResponse>> {
        self.pending_user_input
            .remove(key)
            .map(|pending| pending.tx_response)
    }

    /// The questions the turn still waits on the user for.
    pub(crate) fn user_input_questions(&self) -> impl Iterator<Item = UserInputQuestion<'_>> {
        self.pending_user_input
            .iter()
            .map(|(turn_id, pending)| UserInputQuestion {
                turn_id,
                call_id: &pending.call_id,
                questions: &pending.questions,
            })
    }

    pub(crate) fn insert_pending_dynamic_tool(
        &mut self,
        key: String,
        tx: oneshot::Sender<DynamicToolResponse>,
    ) -> Option<oneshot::Sender<DynamicToolResponse>> {
        self.pending_dynamic_tools.insert(key, tx)
    }

    pub(crate) fn remove_pending_dynamic_tool(
        &mut self,
        key: &str,
    ) -> Option<oneshot::Sender<DynamicToolResponse>> {
        self.pending_dynamic_tools.remove(key)
    }
}
