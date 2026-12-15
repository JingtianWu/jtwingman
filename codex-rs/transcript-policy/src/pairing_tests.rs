use super::*;
use crate::test_support::assistant;
use crate::test_support::call;
use crate::test_support::text;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::values;
use pretty_assertions::assert_eq;
use serde_json::json;

fn roles(messages: &[Message]) -> Vec<String> {
    values(messages)
        .iter()
        .map(|message| match message["role"].as_str() {
            Some("toolResult") => {
                format!("result:{}", message["toolCallId"].as_str().unwrap_or(""))
            }
            Some(role) => role.to_string(),
            None => String::new(),
        })
        .collect()
}

#[test]
fn results_move_after_their_calls_and_missing_ones_are_filled() {
    let mut messages = vec![
        user("go"),
        assistant(json!([call("a"), call("b")])),
        user("steer"),
        tool_result("a"),
        tool_result("zz"),
    ];
    repair_pairing(&mut messages);
    assert_eq!(
        roles(&messages),
        vec!["user", "assistant", "result:a", "result:b", "user"]
    );
    let Message::ToolResult(missing) = &messages[3] else {
        panic!("a result");
    };
    assert!(missing.is_error && is_synthetic_missing(missing));
}

#[test]
fn a_failed_turn_goes_with_its_results_and_duplicates_are_dropped() {
    let mut failed = assistant(json!([call("a")]));
    if let Message::Assistant(message) = &mut failed {
        message.stop_reason = StopReason::Error;
    }
    let mut messages = vec![
        user("go"),
        failed,
        tool_result("a"),
        assistant(json!([call("b")])),
        tool_result("b"),
        tool_result("b"),
        assistant(json!([text("done")])),
    ];
    repair_pairing(&mut messages);
    assert_eq!(
        roles(&messages),
        vec!["user", "assistant", "result:b", "assistant"]
    );
}
