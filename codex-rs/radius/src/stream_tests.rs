use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn converter() -> EventConverter {
    EventConverter::new(
        &RadiusModel {
            provider: "radius".to_string(),
            id: "balanced".to_string(),
            base_url: "https://api.radius.test/v1".to_string(),
        },
        1,
    )
}

fn usage_json() -> Value {
    json!({
        "input": 10, "output": 5, "cacheRead": 2, "cacheWrite": 0, "totalTokens": 17,
        "cost": { "input": 0.1, "output": 0.2, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.3 },
    })
}

#[test]
fn text_thinking_and_a_tool_call_build_the_reply() {
    let mut converter = converter();
    let events = [
        json!({ "type": "start" }),
        json!({ "type": "thinking_start", "contentIndex": 0 }),
        json!({ "type": "thinking_delta", "contentIndex": 0, "delta": "hm" }),
        json!({ "type": "thinking_end", "contentIndex": 0, "content": "hmm", "contentSignature": "sig", "redacted": false }),
        json!({ "type": "text_start", "contentIndex": 1 }),
        json!({ "type": "text_delta", "contentIndex": 1, "delta": "Hel" }),
        json!({ "type": "text_end", "contentIndex": 1, "content": "Hello" }),
        json!({ "type": "toolcall_start", "contentIndex": 2, "id": "c1", "toolName": "read" }),
        json!({ "type": "toolcall_delta", "contentIndex": 2, "delta": "{\"path\":" }),
        json!({ "type": "toolcall_end", "contentIndex": 2, "toolCall": { "type": "toolCall", "id": "c1", "name": "read", "arguments": "{\"path\":\"a\"}" } }),
        json!({ "type": "done", "reason": "toolUse", "usage": usage_json(), "responseId": "r1" }),
    ];
    let mut last = None;
    for event in &events {
        last = Some(converter.convert(event).expect("converts"));
    }
    let Some(AssistantMessageEvent::Done { reason, message }) = last else {
        panic!("{last:?}");
    };
    assert_eq!(reason, DoneReason::ToolUse);
    assert_eq!(
        (
            message.stop_reason,
            message.response_id.as_deref(),
            message.usage.total_tokens,
            message.usage.cost.total
        ),
        (StopReason::ToolUse, Some("r1"), 17, 0.3)
    );
    assert_eq!(
        message.content,
        vec![
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "hmm".to_string(),
                thinking_signature: Some("sig".to_string()),
                redacted: Some(false),
            }),
            AssistantBlock::Text(TextContent {
                text: "Hello".to_string(),
                text_signature: None,
            }),
            AssistantBlock::ToolCall(ToolCall {
                is_async: false,
                id: "c1".to_string(),
                name: "read".to_string(),
                arguments: json!({ "path": "a" }).as_object().cloned().expect("object"),
                thought_signature: None,
                execution_mode: None,
            }),
        ]
    );
}

#[test]
fn a_radius_error_ends_the_reply_with_its_message() {
    let mut converter = converter();
    let event = converter
        .convert(&json!({ "type": "error", "reason": "error", "usage": usage_json(), "errorMessage": "quota" }))
        .expect("converts");
    let AssistantMessageEvent::Error { reason, error } = event else {
        panic!("{event:?}");
    };
    assert_eq!(
        (reason, error.stop_reason, error.error_message.as_deref()),
        (ErrorReason::Error, StopReason::Error, Some("quota"))
    );
}

#[test]
fn out_of_order_mismatched_or_unfinished_events_are_errors() {
    let cases: Vec<(Vec<Value>, &str)> = vec![
        (
            vec![json!({ "type": "text_start", "contentIndex": 1 })],
            "Out-of-order",
        ),
        (
            vec![json!({ "type": "text_delta", "contentIndex": 0, "delta": "x" })],
            "content block sequence",
        ),
        (
            vec![
                json!({ "type": "toolcall_start", "contentIndex": 0, "id": "c1", "toolName": "read" }),
                json!({ "type": "toolcall_end", "contentIndex": 0, "toolCall": { "type": "toolCall", "id": "c2", "name": "read", "arguments": {} } }),
            ],
            "does not match its start",
        ),
        (
            vec![
                json!({ "type": "toolcall_start", "contentIndex": 0, "id": "c1", "toolName": "read" }),
                json!({ "type": "done", "reason": "stop", "usage": usage_json() }),
            ],
            "unfinished tool call",
        ),
        (
            vec![json!({ "type": "done", "reason": "error", "usage": usage_json() })],
            "terminal reason",
        ),
        (
            vec![json!({ "type": "done", "reason": "stop", "usage": { "input": -1 } })],
            "Invalid Radius",
        ),
    ];
    for (events, expected) in cases {
        let mut converter = converter();
        let error = events
            .iter()
            .map(|event| converter.convert(event))
            .find_map(Result::err)
            .unwrap_or_default();
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn a_failure_keeps_the_content_so_far() {
    let mut converter = converter();
    converter
        .convert(&json!({ "type": "text_start", "contentIndex": 0 }))
        .expect("converts");
    converter
        .convert(&json!({ "type": "text_delta", "contentIndex": 0, "delta": "par" }))
        .expect("converts");
    let AssistantMessageEvent::Error { error, .. } = converter.fail("cut".to_string(), false)
    else {
        panic!("not an error");
    };
    assert_eq!(
        (error.content.len(), error.error_message.as_deref()),
        (1, Some("cut"))
    );
}
