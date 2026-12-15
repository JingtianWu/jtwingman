use std::sync::Arc;

use crate::agents_md::LoadedAgentsMd;
use crate::config::TokenBudgetConfig;
use crate::environment_selection::TurnEnvironmentSnapshot;
use crate::session::step_settings::ResolvedStepSettings;
use crate::session::turn_context::TurnContext;
use crate::tools::router::ToolRouter;
use codex_exec_server::ExecutorCapabilityDiscoverySnapshot;
use codex_exec_server::ResolvedSelectedCapabilityRoot;
use codex_mcp::McpBinding;
use codex_otel::SessionTelemetry;

/// Request-scoped state that may change between model sampling requests.
pub(crate) struct StepContext {
    pub(crate) turn: Arc<TurnContext>,
    /// Whether a voice conversation was running when this sampling request was prepared.
    pub(crate) realtime_active: bool,
    /// One immutable settings version captured before request preparation.
    pub(crate) settings: Arc<ResolvedStepSettings>,
    /// Frozen turn preferences resolved against this step's captured model.
    pub(crate) token_budget: Option<TokenBudgetConfig>,
    /// Telemetry context tagged with this sampling request's model.
    pub(crate) session_telemetry: SessionTelemetry,
    pub(crate) environments: TurnEnvironmentSnapshot,
    /// Capability roots bound to ready environments in this exact step.
    pub(crate) selected_capability_roots: Vec<ResolvedSelectedCapabilityRoot>,
    /// Executor-materialized capability files shared by MCP and skills in this exact step.
    pub(crate) executor_capability_discovery: Option<Arc<ExecutorCapabilityDiscoverySnapshot>>,
    /// The exact MCP connections, configuration, and catalog captured for this step.
    pub(crate) mcp: Arc<McpBinding>,
    /// The finalized tool plan advertised and executed for this exact sampling request.
    pub(crate) tool_router: Arc<ToolRouter>,
    /// The canonical AGENTS.md value observed with this environment snapshot.
    pub(crate) loaded_agents_md: Option<Arc<LoadedAgentsMd>>,
}

impl StepContext {
    /// This captured step for another turn: a voice tool call runs in a turn of its own with
    /// the settings and tools its voice session captured.
    pub(crate) fn for_turn(&self, turn: Arc<TurnContext>) -> Self {
        Self {
            turn,
            realtime_active: self.realtime_active,
            settings: Arc::clone(&self.settings),
            token_budget: self.token_budget.clone(),
            session_telemetry: self.session_telemetry.clone(),
            environments: self.environments.clone(),
            selected_capability_roots: self.selected_capability_roots.clone(),
            executor_capability_discovery: self.executor_capability_discovery.clone(),
            mcp: Arc::clone(&self.mcp),
            tool_router: Arc::clone(&self.tool_router),
            loaded_agents_md: self.loaded_agents_md.clone(),
        }
    }
}
