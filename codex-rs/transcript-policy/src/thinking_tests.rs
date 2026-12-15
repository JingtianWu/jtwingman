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
fn history_loses_reasoning_but_the_current_tool_turn_keeps_its_own() {
    let mut messages = vec![
        user("first"),
        assistant(json!([thinking("old"), text("answer")])),
        assistant(json!([thinking("only")])),
        user("second"),
        assistant(json!([thinking("now"), call("c1")])),
        tool_result("c1"),
    ];
    drop_reasoning_from_history(&mut messages);
    let contents: Vec<serde_json::Value> = values(&messages)
        .into_iter()
        .filter(|message| message["role"] == "assistant")
        .map(|message| message["content"].clone())
        .collect();
    assert_eq!(
        contents,
        vec![
            json!([text("answer")]),
            json!([text("[assistant reasoning omitted]")]),
            json!([thinking("now"), call("c1")]),
        ]
    );
}

#[test]
fn dropping_thinking_keeps_the_latest_assistant_turn() {
    let mut messages = vec![
        user("go"),
        assistant(json!([thinking("a"), text("one")])),
        user("again"),
        assistant(json!([thinking("b"), text("two")])),
    ];
    drop_thinking_blocks(&mut messages);
    let values = values(&messages);
    assert_eq!(values[1]["content"], json!([text("one")]));
    assert_eq!(values[3]["content"], json!([thinking("b"), text("two")]));
}
