use std::sync::Arc;

use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn a_steps_origin_uses_its_captured_models_api() {
    let (_session, turn) = crate::session::tests::make_session_and_context().await;
    let turn = Arc::new(turn);
    let mut step = StepContext::for_test(Arc::clone(&turn));
    let settings = Arc::make_mut(&mut Arc::get_mut(&mut step).unwrap().settings);
    let model = Arc::make_mut(&mut settings.model_info);
    model.slug = "claude-sonnet-5".to_string();
    model.wire_api = Some("anthropic-messages".to_string());

    let expected = EntryOrigin {
        model: "claude-sonnet-5".to_string(),
        api: ANTHROPIC_MESSAGES_API.to_string(),
        ..turn_origin(&turn)
    };
    assert_eq!(step_origin(&step), expected);
    assert_eq!(turn_origin(&turn).api, RESPONSES_API);
}
