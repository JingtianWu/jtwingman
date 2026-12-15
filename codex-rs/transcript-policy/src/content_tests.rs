use super::*;
use crate::test_support::assistant;
use crate::test_support::text;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::values;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn blank_text_goes_and_empty_turns_are_dropped_or_kept_with_a_placeholder() {
    let mut messages = vec![
        user("  "),
        user("go"),
        assistant(json!([text(" "), text("answer")])),
        assistant(json!([text("")])),
        tool_result("c1"),
    ];
    if let Message::ToolResult(result) = &mut messages[4] {
        result.content = vec![InputBlock::Text(TextContent {
            text: " ".to_string(),
            text_signature: None,
        })];
        result.details = Some(json!({ "exitCode": 0 }));
    }
    normalize_replay_content(&mut messages);
    sanitize_content(&mut messages, false, None);
    strip_tool_result_details(&mut messages);
    let values = values(&messages);
    assert_eq!(values.len(), 3);
    assert_eq!(values[1]["content"], json!([text("answer")]));
    assert_eq!(
        values[2]["content"],
        json!([text("[empty content omitted]")])
    );
    assert_eq!(values[2].get("details"), None);
}

#[test]
fn gemini_routes_keep_only_base64_thought_signatures() {
    let call = |signature: &str| json!({ "type": "toolCall", "id": "c", "name": "read", "arguments": {}, "thoughtSignature": signature });
    let mut messages = vec![
        user("go"),
        assistant(json!([
            call("AAEC"),
            call("{\"type\":\"reasoning.encrypted\"}")
        ])),
    ];
    let sanitizing = ThoughtSignatureSanitizing {
        allow_base64_only: true,
        include_camel_case: true,
    };
    sanitize_content(&mut messages, false, Some(sanitizing));
    let content = values(&messages)[1]["content"].clone();
    assert_eq!(
        (
            content[0].get("thoughtSignature"),
            content[1].get("thoughtSignature")
        ),
        (Some(&json!("AAEC")), None)
    );
    assert!(is_base64_signature("dGVzdA=="));
    assert!(!is_base64_signature("msg_123"));
}
