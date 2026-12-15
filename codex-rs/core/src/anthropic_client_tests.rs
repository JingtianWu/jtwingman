use super::*;
use pretty_assertions::assert_eq;

#[test]
fn maps_reasoning_effort_to_thinking_levels() {
    assert_eq!(thinking_level(None), None);
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::None)),
        Some(ThinkingLevel::Off)
    );
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::XHigh)),
        Some(ThinkingLevel::Xhigh)
    );
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::Ultra)),
        Some(ThinkingLevel::Max)
    );
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::Custom("adaptive".to_string()))),
        Some(ThinkingLevel::High)
    );
    assert_eq!(
        thinking_level(Some(&ReasoningEffort::Custom("new".to_string()))),
        None
    );
}
