use super::*;
use crate::test_support::assistant;
use crate::test_support::call;
use crate::test_support::text;
use crate::test_support::thinking;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::values;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn anthropic_turns_merge_and_lose_calls_nothing_answers() {
    let mut messages = vec![
        user("go"),
        user("more"),
        assistant(json!([text("a"), call("x")])),
        assistant(json!([call("y")])),
        tool_result("y"),
        assistant(json!([thinking("t"), call("z")])),
    ];
    validate_anthropic_turns(&mut messages, true);
    let values = values(&messages);
    assert_eq!(values.len(), 4);
    assert_eq!(values[0]["content"], json!([text("go"), text("more")]));
    assert_eq!(values[1]["content"], json!([text("a"), call("y")]));
    assert_eq!(values[3]["content"], json!([text("[tool calls omitted]")]));
}

#[test]
fn a_conversation_starting_with_the_assistant_gets_a_bootstrap_turn() {
    let mut messages = vec![assistant(json!([text("hi")])), user("go")];
    assistant_first_ordering(&mut messages);
    assert_eq!(
        values(&messages)[0]["content"],
        json!("(session bootstrap)")
    );
    validate_gemini_turns(&mut messages);
    assert_eq!(messages.len(), 3);
}
