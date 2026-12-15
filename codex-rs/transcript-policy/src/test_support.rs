//! Contract messages for the crate's tests.

use codex_protocol::conversation::Message;
use codex_protocol::conversation::Usage;
use serde_json::Value;
use serde_json::json;

fn message(value: Value) -> Message {
    serde_json::from_value(value).expect("a contract message")
}

pub(crate) fn user(text: &str) -> Message {
    message(json!({ "role": "user", "content": text, "timestamp": 0 }))
}

/// An assistant turn with these content blocks.
pub(crate) fn assistant(content: Value) -> Message {
    message(json!({
        "role": "assistant",
        "content": content,
        "api": "openai-completions",
        "provider": "test",
        "model": "m",
        "usage": serde_json::to_value(Usage::default()).unwrap_or_default(),
        "stopReason": "toolUse",
        "timestamp": 0,
    }))
}

pub(crate) fn tool_result(id: &str) -> Message {
    message(json!({
        "role": "toolResult",
        "toolCallId": id,
        "toolName": "read",
        "content": [{ "type": "text", "text": "ok" }],
        "isError": false,
        "timestamp": 0,
    }))
}

pub(crate) fn call(id: &str) -> Value {
    json!({ "type": "toolCall", "id": id, "name": "read", "arguments": {} })
}

pub(crate) fn thinking(text: &str) -> Value {
    json!({ "type": "thinking", "thinking": text })
}

pub(crate) fn text(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// Each message as JSON, for comparisons.
pub(crate) fn values(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| serde_json::to_value(message).unwrap_or_default())
        .collect()
}
