use crate::config::RolloutBudgetConfig;
use crate::rollout_budget::RolloutBudget;
use crate::thread_manager::NewThread;
use crate::thread_manager::StartThreadOptions;
use crate::thread_manager::ThreadIdGenerator;
use crate::thread_manager::ThreadManagerState;
use crate::thread_manager::default_thread_id_generator;
use arc_swap::ArcSwapOption;
use codex_protocol::SessionId;
use codex_protocol::ThreadId;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use std::sync::Arc;
use std::sync::Weak;

mod service_tier;

/// Session identity, budget, and routing tier shared with internal memory workers, and the way
/// back to the thread manager that starts the background agents' tasks.
#[derive(Clone)]
pub(crate) struct AgentControl {
    /// Weak handle back to the thread manager's state; weak to avoid a reference cycle.
    manager: Weak<ThreadManagerState>,
    /// session_id is equal to the root thread's ID.
    session_id: SessionId,
    /// Captured at construction so internal workers retain the manager's allocation policy.
    thread_id_generator: ThreadIdGenerator,
    /// Session-scoped state shared by the root thread and every cloned internal-session handle.
    rollout_budget: Arc<RolloutBudget>,
    /// The user-selected root routing tier, shared by internal workers.
    root_service_tier: Arc<ArcSwapOption<String>>,
}

impl Default for AgentControl {
    fn default() -> Self {
        Self::new(default_thread_id_generator(), /*rollout_budget*/ None)
    }
}

impl AgentControl {
    /// Construct the shared state for a root session and its internal workers.
    pub(crate) fn new(
        thread_id_generator: ThreadIdGenerator,
        rollout_budget: Option<RolloutBudgetConfig>,
    ) -> Self {
        let control = Self {
            manager: Weak::new(),
            session_id: SessionId::default(),
            thread_id_generator,
            rollout_budget: Arc::default(),
            root_service_tier: Arc::new(ArcSwapOption::from(None)),
        };
        if let Some(rollout_budget) = rollout_budget {
            control.rollout_budget.configure(rollout_budget);
        }
        control
    }

    pub(crate) fn with_manager(mut self, manager: Weak<ThreadManagerState>) -> Self {
        self.manager = manager;
        self
    }

    /// Starts a thread for work JT runs itself, such as a background agent's task, under
    /// `parent`.
    pub(crate) async fn start_internal_thread(
        &self,
        options: StartThreadOptions,
        parent: ThreadId,
    ) -> CodexResult<NewThread> {
        let manager = self
            .manager
            .upgrade()
            .ok_or_else(|| CodexErr::UnsupportedOperation("thread manager dropped".to_string()))?;
        manager.start_internal_thread(options, parent).await
    }

    /// Shuts down a thread started by `start_internal_thread`, with its MCP servers, and lets
    /// the thread manager forget it.
    pub(crate) async fn end_internal_thread(
        &self,
        thread_id: codex_protocol::ThreadId,
        thread: &Arc<crate::codex_thread::CodexThread>,
    ) {
        if thread.shutdown_and_wait().await.is_err() {
            // The thread had ended already.
        }
        if let Some(manager) = self.manager.upgrade() {
            manager.forget_thread(thread_id, thread).await;
        }
    }

    pub(crate) fn with_session_id(mut self, session_id: SessionId) -> Self {
        self.session_id = session_id;
        self
    }

    pub(crate) fn session_id(&self) -> SessionId {
        self.session_id
    }

    pub(crate) fn generate_thread_id(&self) -> ThreadId {
        (self.thread_id_generator)()
    }

    pub(crate) fn rollout_budget(&self) -> &RolloutBudget {
        self.rollout_budget.as_ref()
    }
}
