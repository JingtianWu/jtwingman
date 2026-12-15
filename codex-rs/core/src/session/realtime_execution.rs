//! Realtime uses the retained execution context without a normal model task.
use super::session::Session;
use super::turn_context::NewTurnContextOptions;
use super::turn_context::TurnContext;
use crate::realtime_tools::RealtimeRuntime;
use crate::realtime_tools::context::VoiceTarget;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::openai_models::ToolMode;
use std::sync::Arc;

impl Session {
    #[expect(
        clippy::expect_used,
        reason = "a new turn is a fresh uniquely owned context"
    )]
    /// A turn `sub_id` for `target`'s voice model, taking what its adapter declares the model
    /// takes; what the turn records belongs to the voice session.
    pub(crate) async fn new_realtime_turn(
        &self,
        target: &VoiceTarget,
        sub_id: String,
    ) -> CodexResult<Arc<TurnContext>> {
        let mut turn = self
            .new_turn_with_default_settings(sub_id, NewTurnContextOptions::default())
            .await?;
        let context = Arc::get_mut(&mut turn).expect("new turn has one owner");
        context.extension_data.insert(RealtimeRuntime {
            origin: target.origin.clone(),
        });
        let mut settings = context.initial_settings.as_ref().clone();
        let mut model_info = settings.model_info.as_ref().clone();
        model_info.slug = target.origin.model.clone();
        model_info.input_modalities = target.input_modalities.clone();
        model_info.supports_image_detail_original = false;
        // Realtime calls capabilities directly; normal workers retain their model's tool mode.
        model_info.tool_mode = Some(ToolMode::Direct);
        model_info.supports_search_tool = true;
        model_info.experimental_supported_tools.extend([
            "request_user_input_async".to_string(),
            "send_message_to_user_async".to_string(),
            "clock".to_string(),
        ]);
        settings.model_info = Arc::new(model_info);
        context.initial_settings = Arc::new(settings);
        context
            .current_settings
            .store(Arc::clone(&context.initial_settings));
        context.realtime_active = true;
        Ok(turn)
    }
}
