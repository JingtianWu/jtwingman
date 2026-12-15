use std::sync::Arc;

use super::session::Session;
use super::step_context::StepContext;
use crate::context::ApprovalPromptContext;
use crate::context::TokenBudgetContext;
use crate::context::world_state::AgentsMdState;
use crate::context::world_state::CompactPermissionsState;
use crate::context::world_state::ContextWindowGuidanceState;
use crate::context::world_state::EnvironmentsState;
use crate::context::world_state::ManagedDeveloperInstructionsState;
use crate::context::world_state::ModelInstructionsState;
use crate::context::world_state::PermissionsState;
use crate::context::world_state::PersistentModeState;
use crate::context::world_state::PersonalityState;
use crate::context::world_state::PluginsInstructionsState;
use crate::context::world_state::RealtimeState;
use crate::context::world_state::ToolsState;
use crate::context::world_state::WorldState;
use codex_extension_api::WorldStateContributionInput;
use codex_features::Feature;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::models::BaseInstructionsProvenance;

impl Session {
    #[tracing::instrument(name = "world_state.build", level = "info", skip_all)]
    pub(crate) async fn build_world_state_for_step(
        &self,
        step_context: &StepContext,
    ) -> CodexResult<WorldState> {
        let turn_context = step_context.turn.as_ref();
        let settings = &step_context.settings;
        let model_info = settings.model_info.as_ref();
        let personality = settings.personality();
        tracing::trace!(
            selected_capability_root_count = step_context.selected_capability_roots.len(),
            "building step world state"
        );
        let model_instructions = model_info.get_model_instructions(personality);
        let model_instructions = if turn_context.config.model_catalog.is_none()
            && (turn_context.config.base_instructions.is_none()
                || matches!(
                    turn_context.config.base_instructions_provenance,
                    Some(BaseInstructionsProvenance::Model { .. })
                )) {
            crate::context::without_update_plan_instructions(&model_instructions)
        } else {
            model_instructions
        };
        let base_instructions = self.get_prompt_base_instructions().await.text;
        let (previous_model, previous_context, base_instructions) = {
            let state = self.state.lock().await;
            (
                state
                    .previous_turn_settings()
                    .map(|previous| previous.model)
                    .or_else(|| {
                        state
                            .base_instructions_provenance
                            .as_ref()
                            .and_then(|provenance| match provenance {
                                BaseInstructionsProvenance::Model { model } => Some(model),
                                BaseInstructionsProvenance::Custom => None,
                            })
                            .filter(|_| base_instructions != model_instructions)
                            .cloned()
                    }),
                state.reference_context_item(),
                base_instructions,
            )
        };
        let personality_is_baked =
            model_info.supports_personality() && base_instructions == model_instructions;
        let mut world_state = WorldState::default();
        world_state.add_section(ModelInstructionsState::new(
            &model_info.slug,
            previous_model.as_deref(),
            model_instructions,
        ));
        if self.features.enabled(Feature::Personality) {
            let personality_instructions = personality.and_then(|personality| {
                model_info
                    .model_messages
                    .as_ref()
                    .and_then(|messages| messages.get_personality_message(Some(personality)))
                    .filter(|message| !message.is_empty())
            });
            world_state.add_section(PersonalityState::new(
                &model_info.slug,
                personality,
                previous_context
                    .as_ref()
                    .map(|previous| previous.model.as_str())
                    .or(previous_model.as_deref()),
                previous_context
                    .as_ref()
                    .and_then(|previous| previous.personality),
                personality_instructions,
                personality_is_baked,
            ));
        }
        let token_budget_enabled = turn_context.config.features.enabled(Feature::TokenBudget)
            && step_context
                .settings
                .model_info
                .resolved_context_window()
                .is_some();
        if token_budget_enabled {
            let window_ids = self.state.lock().await.auto_compact_window_ids();
            world_state.add_section(TokenBudgetContext::new(
                turn_context
                    .session_source
                    .get_agent_path()
                    .unwrap_or_else(codex_protocol::AgentPath::root),
                window_ids.first_window_id,
                window_ids.previous_window_id,
                window_ids.window_id,
                /*thread_hint*/ None,
            ));
        }
        let guidance = step_context
            .token_budget
            .as_ref()
            .and_then(|config| config.guidance_message.as_deref())
            .filter(|_| token_budget_enabled);
        world_state.add_section(ContextWindowGuidanceState::new(guidance));
        world_state.add_section(RealtimeState::new(step_context.realtime_active));
        world_state.add_section(AgentsMdState::new(step_context.loaded_agents_md.as_deref()));
        let exec_policy = self
            .services
            .exec_policy
            .current_for_prefix_rules(turn_context.allow_prefix_rules());
        if turn_context.config.include_permissions_instructions {
            let environment = step_context.environments.primary();
            let permission_profile = step_context
                .environments
                .permission_profile_or_else(|| turn_context.permission_profile());
            #[allow(deprecated)]
            let cwd = environment
                .and_then(|environment| environment.cwd().to_abs_path().ok())
                .unwrap_or_else(|| turn_context.cwd.clone());
            let model_messages = model_info.model_messages.as_ref();
            world_state.add_section(PermissionsState::new(
                &permission_profile,
                settings.approval_policy(),
                ApprovalPromptContext::new(
                    model_messages.and_then(|messages| messages.approvals.as_ref()),
                    model_messages.and_then(|messages| messages.permissions.as_ref()),
                ),
                exec_policy.as_ref(),
                &cwd,
                turn_context
                    .config
                    .features
                    .enabled(Feature::ExecPermissionApprovals),
                turn_context
                    .config
                    .features
                    .enabled(Feature::RequestPermissionsTool),
            ));
        } else {
            world_state.add_section(CompactPermissionsState::new(exec_policy.as_ref()));
        }
        world_state.add_section(PersistentModeState::default());
        if turn_context.config.include_environment_context {
            let current_date = self
                .services
                .time_provider
                .current_time(self.thread_id())
                .await
                .map_err(|err| CodexErr::Fatal(format!("failed to read current time: {err:#}")))?
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string();
            world_state.add_section(
                EnvironmentsState::from_turn_context_with_environments(
                    turn_context,
                    &step_context.environments,
                    Some(current_date),
                )
                .await,
            );
        }
        let plugins_usage_instructions_available =
            step_context.mcp.plugins_available() && model_info.include_plugin_usage_instructions;
        world_state.add_section(PluginsInstructionsState::new(
            plugins_usage_instructions_available,
        ));
        if turn_context
            .config
            .features
            .enabled(Feature::DeferredToolWorldState)
        {
            world_state.add_section(ToolsState::new(
                step_context.tool_router.deferred_tool_namespaces(),
            ));
        }
        let environments = step_context.environments.to_selections();
        let ready_selected_capability_roots = step_context
            .selected_capability_roots
            .iter()
            .map(|root| root.selected_root().clone())
            .collect::<Vec<_>>();
        let extension_metrics = super::extension_metrics::from_session_telemetry(
            step_context.session_telemetry.clone(),
        );
        for contributor in self.services.extensions.context_contributors() {
            for section in contributor
                .contribute_world_state(WorldStateContributionInput {
                    thread_id: self.thread_id(),
                    turn_id: turn_context.sub_id.as_str(),
                    environments: &environments,
                    ready_selected_capability_roots: &ready_selected_capability_roots,
                    executor_capability_discovery: step_context
                        .executor_capability_discovery
                        .as_deref(),
                    model_info: &step_context.settings.model_info,
                    extension_metrics: Some(Arc::clone(&extension_metrics)),
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    turn_store: turn_context.extension_data.as_ref(),
                })
                .await
            {
                world_state.add_extension_section(section);
            }
        }
        {
            world_state.add_section(ManagedDeveloperInstructionsState::new(
                turn_context
                    .config
                    .config_layer_stack
                    .requirements()
                    .additional_developer_instructions
                    .as_ref(),
            ));
        }
        Ok(world_state)
    }
}
