use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

/// Each value is in the brain helper's own JSON shape and must read and write back unchanged.
fn assert_round_trips<T>(value: serde_json::Value)
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let parsed: T = serde_json::from_value(value.clone()).expect("helper JSON should parse");
    assert_eq!(serde_json::to_value(parsed).expect("serialize"), value);
}

#[test]
fn messages_use_the_helper_wire_shape() {
    assert_round_trips::<Message>(json!({
        "role": "user",
        "content": "hello",
        "timestamp": 1,
    }));
    assert_round_trips::<Message>(json!({
        "role": "user",
        "content": [
            { "type": "text", "text": "look" },
            { "type": "image", "data": "aGk=", "mimeType": "image/png" },
        ],
        "timestamp": 1,
        "runtimeContextCarrier": true,
        "runtimeContextCarrierRetained": false,
    }));
    assert_round_trips::<Message>(json!({
        "role": "assistant",
        "content": [
            { "type": "thinking", "thinking": "plan", "thinkingSignature": "{\"type\":\"reasoning\"}" },
            { "type": "thinking", "thinking": "", "thinkingSignature": "opaque", "redacted": true },
            { "type": "text", "text": "answer", "textSignature": "{\"v\":1,\"id\":\"msg_1\"}" },
            {
                "type": "toolCall",
                "async": true,
                "id": "call_1|fc_1",
                "name": "lookup",
                "arguments": { "query": "weather" },
                "thoughtSignature": "sig",
                "executionMode": "parallel",
            },
        ],
        "api": "openai-responses",
        "provider": "openai",
        "model": "gpt-6-astra",
        "responseModel": "gpt-6-astra-2026",
        "responseId": "resp_1",
        "providerReplay": {
            "v": 1,
            "type": "compaction",
            "id": "cmp_1",
            "data": "blob",
            "replayIndex": 2,
            "provider": "openai",
            "api": "openai-responses",
            "model": "gpt-6-astra",
            "baseUrlHash": "b",
            "sessionHash": "s",
            "authProfileHash": "a",
        },
        "turnId": "turn_1",
        "diagnostics": [{ "kind": "retry" }],
        "usage": {
            "input": 10,
            "output": 5,
            "cacheRead": 2,
            "cacheWrite": 1,
            "cacheTelemetry": { "state": "available" },
            "cacheWrite1h": 1,
            "contextUsage": { "state": "available", "promptTokens": 12, "totalTokens": 17 },
            "totalTokens": 18,
            "cost": {
                "input": 0.1,
                "output": 0.2,
                "cacheRead": 0.01,
                "cacheWrite": 0.02,
                "total": 0.33,
                "totalOrigin": "provider-billed",
            },
        },
        "stopReason": "toolUse",
        "endTurn": false,
        "errorMessage": "partial",
        "errorCode": "PROVIDER_FAILURE_WITH_OUTPUT",
        "errorType": "server",
        "errorBody": "{}",
        "timestamp": 2,
    }));
    assert_round_trips::<Message>(json!({
        "role": "toolResult",
        "toolCallId": "call_1",
        "toolName": "lookup",
        "content": [{ "type": "text", "text": "sunny" }],
        "details": { "source": "cache" },
        "isError": false,
        "timestamp": 3,
    }));
}

#[test]
fn brain_contract_uses_the_helper_wire_shape() {
    let message_value = json!({
        "role": "assistant",
        "content": [],
        "api": "openai-responses",
        "provider": "openai",
        "model": "gpt-6-astra",
        "usage": {
            "input": 0,
            "output": 0,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 0,
            "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0 },
        },
        "stopReason": "stop",
        "timestamp": 1,
    });
    assert_round_trips::<Context>(json!({
        "systemPrompt": "You are JT.",
        "messages": [{ "role": "user", "content": "hi", "timestamp": 1 }],
        "tools": [{
            "name": "lookup",
            "description": "Looks things up.",
            "parameters": { "type": "object", "properties": {} },
        }],
    }));
    assert_round_trips::<StreamOptions>(json!({
        "maxTokens": 256,
        "responseFormat": { "type": "object" },
    }));
    for event in [
        json!({ "type": "start", "partial": message_value }),
        json!({ "type": "text_start", "contentIndex": 0, "partial": message_value }),
        json!({ "type": "text_delta", "contentIndex": 0, "delta": "he" }),
        json!({ "type": "text_end", "contentIndex": 0, "content": "hello", "partial": message_value }),
        json!({ "type": "thinking_start", "contentIndex": 1, "partial": message_value }),
        json!({ "type": "thinking_delta", "contentIndex": 1, "delta": "hm", "partial": message_value }),
        json!({ "type": "thinking_end", "contentIndex": 1, "content": "hm", "partial": message_value }),
        json!({ "type": "toolcall_start", "contentIndex": 2, "partial": message_value }),
        json!({ "type": "toolcall_delta", "contentIndex": 2, "delta": "{", "partial": message_value }),
        json!({
            "type": "toolcall_end",
            "contentIndex": 2,
            "toolCall": { "type": "toolCall", "id": "call_1", "name": "lookup", "arguments": {} },
            "partial": message_value,
        }),
        json!({ "type": "done", "reason": "toolUse", "message": message_value }),
        json!({ "type": "error", "reason": "aborted", "error": message_value }),
    ] {
        assert_round_trips::<AssistantMessageEvent>(event);
    }
}

/// Known values of the hash.
#[test]
fn replay_context_hashes_match_openclaw() {
    assert_eq!(
        [
            "https://api.openai.com/v1",
            "  session-a  ",
            "\u{e9}\u{1f600}",
            "",
            "   ",
        ]
        .map(replay_context_hash),
        [
            Some("ozhevd1smnk8s".to_string()),
            Some("14w7mqw1cqbb3a".to_string()),
            Some("102l7zrk951la".to_string()),
            None,
            None,
        ]
    );
}
