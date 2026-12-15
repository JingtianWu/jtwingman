use super::*;
use pretty_assertions::assert_eq;

#[test]
fn maps_reasoning_effort_to_thinking_levels() {
    assert_eq!(thinking_level(None), None);
    assert_eq!(thinking_level(Some(&ReasoningEffort::None)), Some("off"));
    assert_eq!(thinking_level(Some(&ReasoningEffort::XHigh)), Some("xhigh"));
    assert_eq!(thinking_level(Some(&ReasoningEffort::Ultra)), Some("max"));
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::Custom("adaptive".to_string()))),
        Some("adaptive")
    );
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::Custom("future".to_string()))),
        None
    );
}
