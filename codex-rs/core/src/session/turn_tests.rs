use super::*;
use tracing_subscriber::prelude::*;

#[tokio::test]
async fn a_correction_prompt_keeps_the_namespaced_tool() {
    let (_session, mut turn_context) = crate::session::tests::make_session_and_context().await;
    Arc::make_mut(&mut turn_context.config)
        .features
        .disable(codex_features::Feature::FullToolSet)
        .expect("test config should allow FullToolSet override");
    let step_context = StepContext::for_test(Arc::new(turn_context));
    let (registry, hosted_specs) =
        crate::session::tests::tool_registry_for_test_step(&step_context);
    let router = Arc::new(ToolRouter::from_registry(
        &step_context.turn,
        step_context.turn.model_info(),
        registry,
        hosted_specs,
        &Default::default(),
    ));
    let step_context = step_context.with_tool_router_for_test(router);
    let clock = step_context
        .tool_router
        .model_visible_specs()
        .iter()
        .find(|spec| spec.name() == "clock")
        .expect("the clock namespace is offered")
        .clone();
    let mut steps = crate::session::thinking_steps::ThinkingSteps::new();
    steps.advance(crate::session::thinking_steps::StepOutcome::Ran {
        tool: codex_tools::ToolName::namespaced("clock", "curr_time"),
        end: crate::session::thinking_steps::ToolEnd::InvalidArguments,
    });
    let prompt = build_step_prompt(
        Vec::new(),
        &step_context,
        BaseInstructions::default(),
        Some(&steps),
        /*tool_context*/ None,
    );
    pretty_assertions::assert_eq!(prompt.tools.as_ref(), &[clock]);
}

#[test]
fn post_sampling_token_estimate_is_disabled_by_always_on_sinks() {
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(codex_state::log_db::default_filter()));

    tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        assert!(!tracing::event_enabled!(
            target: POST_SAMPLING_TOKEN_ESTIMATE_TARGET,
            tracing::Level::TRACE,
            turn_id,
            estimated_token_count,
            message
        ));
    });
}
