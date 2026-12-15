use codex_protocol::conversation::Message;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;
use serde_json::Map;

use super::*;
use crate::native::NativeToolCall;

#[test]
fn the_request_carries_the_contract_conversation_and_the_output_limit() {
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![Message::User(UserMessage {
            content: UserContent::Text("hi".to_string()),
            timestamp: 1,
            runtime_context_carrier: None,
            runtime_context_carrier_retained: None,
        })],
        tools: Some(vec![Tool {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({ "type": "object" }),
        }]),
    };
    assert_eq!(
        build_request(&context, 1024, None).expect("builds"),
        json!({
            "systemPrompt": "Be brief.",
            "messages": [{ "role": "user", "content": "hi", "timestamp": 1 }],
            "tools": [{ "name": "read", "description": "Read a file", "parameters": { "type": "object" } }],
            "maxTokens": 1024,
        })
    );
}

#[test]
fn structured_replies_enforce_the_schema_without_exposing_response_text() {
    let schema = json!({
        "type": "object",
        "properties": { "answer": { "type": "string", "maxLength": 2, "pattern": "^ok$" } },
        "required": ["answer"],
        "additionalProperties": false,
    });
    let mut result = NativeResult {
        text: r#"{"answer":"ok"}"#.to_string(),
        tool_calls: Vec::new(),
        input_tokens: 1,
        output_tokens: 1,
    };
    assert_eq!(validate_response(&result, &schema), Ok(()));
    for text in [
        r#"{"answer":"secret"}"#,
        "secret",
        "{}",
        r#"{"answer":"ok","extra":true}"#,
    ] {
        result.text = text.to_string();
        let error = validate_response(&result, &schema).expect_err("invalid response");
        assert!(!error.contains("secret"), "{error}");
    }
    for text in [
        "9007199254740993",
        "9.007199254740993e15",
        "{\"n\":9007199254740993}",
    ] {
        result.text = text.to_string();
        assert!(
            validate_response(&result, &json!({}))
                .expect_err("unsafe number")
                .contains("unsafe numeric")
        );
    }
    result.tool_calls.push(NativeToolCall {
        id: "c1".to_string(),
        name: "read".to_string(),
        arguments: Map::new(),
    });
    assert_eq!(validate_response(&result, &schema), Ok(()));
}

#[test]
fn text_then_tool_calls_end_the_reply_for_tool_use() {
    let events = reply_events(
        empty_message("apple-fm", "system", 1),
        NativeResult {
            text: "Reading.".to_string(),
            tool_calls: vec![NativeToolCall {
                id: "c1".to_string(),
                name: "read".to_string(),
                arguments: Map::from_iter([("path".to_string(), json!("a"))]),
            }],
            input_tokens: 10,
            output_tokens: 4,
        },
    );
    let Some(AssistantMessageEvent::Done { reason, message }) = events.last() else {
        panic!("{events:?}");
    };
    assert_eq!(
        (
            events.len(),
            *reason,
            message.content.len(),
            message.usage.total_tokens
        ),
        (8, DoneReason::ToolUse, 2, 14)
    );
}

#[test]
fn a_reply_without_calls_stops() {
    let events = reply_events(
        empty_message("apple-fm", "system", 1),
        NativeResult {
            text: "Hello".to_string(),
            tool_calls: Vec::new(),
            input_tokens: 1,
            output_tokens: 1,
        },
    );
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done {
            reason: DoneReason::Stop,
            ..
        })
    ));
}
