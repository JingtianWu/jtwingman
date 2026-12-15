use super::super::ModelInfo;
use super::super::tests::test_model;
use super::*;
use pretty_assertions::assert_eq;

#[test]
fn guardian_policy_is_optional_and_tolerates_future_config() -> anyhow::Result<()> {
    let model = test_model(/*spec*/ None);
    let mut wire = serde_json::to_value(&model)?;
    assert!(
        !wire
            .as_object()
            .expect("model object")
            .contains_key("guardian")
    );
    assert_eq!(serde_json::from_value::<ModelInfo>(wire.clone())?, model);

    wire["guardian"] = serde_json::json!({
        "computer_use": "adaptive", "shell": "future_mode", "future_scope": {"version": 2},
        "mcp": null, "code_mode": "adaptive",
    });
    let model: ModelInfo = serde_json::from_value(wire)?;
    assert_eq!(
        model.guardian,
        Some(GuardianModelPolicy {
            computer_use: Some(GuardianReviewMode::Adaptive),
            shell: Some(GuardianReviewMode::Unknown),
            code_mode: Some(GuardianReviewMode::Adaptive),
            ..Default::default()
        })
    );
    Ok(())
}
