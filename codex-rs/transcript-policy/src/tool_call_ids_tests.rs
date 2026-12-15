use super::*;
use crate::test_support::assistant;
use crate::test_support::call;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::values;
use pretty_assertions::assert_eq;
use serde_json::json;

fn options(mode: ToolCallIdMode, native: bool, openai: bool) -> IdOptions<'static> {
    IdOptions {
        mode,
        preserve_native_anthropic: native,
        openai_duplicates: openai,
        preserve_replay_safe_thinking: false,
        allowed: None,
    }
}

fn ids(messages: &[Message]) -> Vec<String> {
    values(messages)
        .iter()
        .flat_map(|message| match message["role"].as_str() {
            Some("assistant") => message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["id"].as_str().map(str::to_string))
                .collect::<Vec<_>>(),
            Some("toolResult") => vec![format!(
                "result:{}",
                message["toolCallId"].as_str().unwrap_or_default()
            )],
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn strict_ids_keep_letters_and_digits_and_repeated_ids_stay_distinct() {
    let mut messages = vec![
        user("go"),
        assistant(json!([call("call_a-1")])),
        tool_result("call_a-1"),
        assistant(json!([call("call_a-1")])),
        tool_result("call_a-1"),
    ];
    sanitize_tool_call_ids(
        &mut messages,
        &options(ToolCallIdMode::Strict, false, false),
    );
    let rewritten = ids(&messages);
    assert_eq!(rewritten[0], "calla1");
    assert_eq!(rewritten[1], "result:calla1");
    assert_ne!(rewritten[2], "calla1");
    assert_eq!(rewritten[3], format!("result:{}", rewritten[2]));
}

#[test]
fn strict9_ids_have_nine_characters_and_results_follow() {
    let mut messages = vec![
        user("go"),
        assistant(json!([call("toolu_01ABCDEFGHIJ"), call("x")])),
        tool_result("toolu_01ABCDEFGHIJ"),
        tool_result("x"),
    ];
    sanitize_tool_call_ids(
        &mut messages,
        &options(ToolCallIdMode::Strict9, false, false),
    );
    let rewritten = ids(&messages);
    assert_eq!(rewritten[0], "toolu01AB");
    assert_eq!(rewritten[1].len(), 9);
    assert_eq!(rewritten[2], format!("result:{}", rewritten[0]));
    assert_eq!(rewritten[3], format!("result:{}", rewritten[1]));
}

#[test]
fn native_ids_are_kept_when_the_policy_says_so() {
    let mut messages = vec![
        user("go"),
        assistant(json!([call("toolu_01ABC")])),
        tool_result("toolu_01ABC"),
        assistant(json!([call("call_xyz")])),
        tool_result("call_xyz"),
        assistant(json!([call("call_xyz")])),
        tool_result("call_xyz"),
    ];
    sanitize_tool_call_ids(&mut messages, &options(ToolCallIdMode::Strict, true, true));
    let rewritten = ids(&messages);
    assert_eq!(
        &rewritten[..4],
        [
            "toolu_01ABC",
            "result:toolu_01ABC",
            "call_xyz",
            "result:call_xyz"
        ]
    );
    assert!(rewritten[4].starts_with("call_") && rewritten[4].len() == 29);
    assert_eq!(rewritten[5], format!("result:{}", rewritten[4]));
}
