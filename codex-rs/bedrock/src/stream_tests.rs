use aws_smithy_eventstream::frame::write_message_to;
use aws_smithy_types::event_stream::Header;
use aws_smithy_types::event_stream::HeaderValue;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::model::tests::model;

fn frame(headers: &[(&'static str, &str)], payload: Value) -> Vec<u8> {
    let mut message = FrameMessage::new(payload.to_string().into_bytes());
    for (name, value) in headers {
        message = message.add_header(Header::new(
            *name,
            HeaderValue::String(value.to_string().into()),
        ));
    }
    let mut bytes = Vec::new();
    write_message_to(&message, &mut bytes).unwrap_or_else(|error| panic!("{error}"));
    bytes
}

fn event(name: &str, payload: Value) -> Vec<u8> {
    frame(
        &[(":message-type", "event"), (":event-type", name)],
        payload,
    )
}

/// The events a reducer gives for `bytes`, split at `split` to cross a frame boundary.
fn reduce(model: &BedrockModel, bytes: &[u8], split: usize) -> Vec<AssistantMessageEvent> {
    let mut frames = Frames::default();
    let mut reducer = StreamReducer::new(model);
    let result = [&bytes[..split], &bytes[split..]]
        .iter()
        .try_for_each(|chunk| frames.push(chunk, |frame| reducer.push(frame)))
        .and_then(|()| frames.finish())
        .and_then(|()| reducer.finish());
    if let Err(error) = result {
        reducer.fail(error, false);
    }
    reducer.drain_events()
}

fn last_message(events: &[AssistantMessageEvent]) -> &AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. }) => message,
        Some(AssistantMessageEvent::Error { error, .. }) => error,
        other => panic!("{other:?}"),
    }
}

fn reply(stop: &str) -> Vec<u8> {
    [
        event("messageStart", json!({ "role": "assistant" })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "reasoningContent": { "text": "plan" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "reasoningContent": { "signature": "si" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "reasoningContent": { "signature": "g" } } })),
        event("contentBlockStop", json!({ "contentBlockIndex": 0 })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 1, "delta": { "text": "Hel" } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 1, "delta": { "text": "lo" } })),
        event("contentBlockStop", json!({ "contentBlockIndex": 1 })),
        event("contentBlockStart", json!({ "contentBlockIndex": 2, "start": { "toolUse": { "toolUseId": "t1", "name": "read" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 2, "delta": { "toolUse": { "input": "{\"path\":" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 2, "delta": { "toolUse": { "input": "\"a\"}" } } })),
        event("contentBlockStop", json!({ "contentBlockIndex": 2 })),
        event("messageStop", json!({ "stopReason": stop })),
        event("metadata", json!({ "usage": {
            "inputTokens": 10, "outputTokens": 5, "totalTokens": 15,
            "cacheReadInputTokens": 100, "cacheWriteInputTokens": 20,
            "cacheDetails": [{ "ttl": "1h", "inputTokens": 20 }],
        } })),
    ]
    .concat()
}

#[test]
fn a_reply_streams_reasoning_text_and_a_tool_call() {
    let claude = model("us.anthropic.claude-sonnet-4-6", "");
    let bytes = reply("tool_use");
    let events = reduce(&claude, &bytes, 37);
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start { .. } => "start",
            AssistantMessageEvent::ThinkingStart { .. } => "thinking_start",
            AssistantMessageEvent::ThinkingDelta { .. } => "thinking_delta",
            AssistantMessageEvent::ThinkingEnd { .. } => "thinking_end",
            AssistantMessageEvent::TextStart { .. } => "text_start",
            AssistantMessageEvent::TextDelta { .. } => "text_delta",
            AssistantMessageEvent::TextEnd { .. } => "text_end",
            AssistantMessageEvent::ToolCallStart { .. } => "toolcall_start",
            AssistantMessageEvent::ToolCallDelta { .. } => "toolcall_delta",
            AssistantMessageEvent::ToolCallEnd { .. } => "toolcall_end",
            AssistantMessageEvent::Done { .. } => "done",
            AssistantMessageEvent::Error { .. } => "error",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "start",
            "thinking_start",
            "thinking_delta",
            "thinking_end",
            "text_start",
            "text_delta",
            "text_delta",
            "text_end",
            "toolcall_start",
            "toolcall_delta",
            "toolcall_delta",
            "toolcall_end",
            "done",
        ]
    );
    let message = last_message(&events);
    assert_eq!(message.stop_reason, StopReason::ToolUse);
    assert_eq!(
        json!(message.content),
        json!([
            { "type": "thinking", "thinking": "plan", "thinkingSignature": "sig" },
            { "type": "text", "text": "Hello" },
            { "type": "toolCall", "id": "t1", "name": "read", "arguments": { "path": "a" } },
        ])
    );
    let usage = &message.usage;
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write,
            usage.total_tokens,
            usage.cache_write_1h
        ),
        (10, 5, 100, 20, 135, Some(20))
    );
}

#[test]
fn redacted_reasoning_is_kept_as_its_opaque_bytes() {
    let claude = model("us.anthropic.claude-sonnet-4-6", "");
    let bytes = [
        event("messageStart", json!({ "role": "assistant" })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "reasoningContent": { "redactedContent": "b3Bh" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "reasoningContent": { "redactedContent": "cXVl" } } })),
        event("messageStop", json!({ "stopReason": "end_turn" })),
    ]
    .concat();
    let events = reduce(&claude, &bytes, bytes.len());
    // The block was never stopped; it is closed at the end.
    assert_eq!(
        json!(last_message(&events).content),
        json!([{ "type": "thinking", "thinking": "[Reasoning redacted]", "thinkingSignature": "b3BhcXVl", "redacted": true }])
    );
}

#[test]
fn a_claude_5_refusal_withholds_everything_streamed() {
    let sonnet5 = model("anthropic.claude-sonnet-5", "");
    let bytes = [
        event("messageStart", json!({ "role": "assistant" })),
        event(
            "contentBlockDelta",
            json!({ "contentBlockIndex": 0, "delta": { "text": "Sure" } }),
        ),
        event(
            "messageStop",
            json!({ "stopReason": "refusal", "additionalModelResponseFields": {
            "stop_details": { "category": "cyber", "explanation": "Not allowed" },
        } }),
        ),
    ]
    .concat();
    let events = reduce(&sonnet5, &bytes, 10);
    assert_eq!(events.len(), 1, "{events:?}");
    let message = last_message(&events);
    assert!(message.content.is_empty());
    assert_eq!(
        message.error_message.as_deref(),
        Some("Anthropic refusal (category: cyber): Not allowed")
    );
}

#[test]
fn exceptions_and_cut_off_streams_fail_with_the_references_words() {
    let llama = model("meta.llama4-maverick-17b-instruct-v1:0", "Llama 4 Maverick");
    let throttled = [
        event("messageStart", json!({ "role": "assistant" })),
        frame(
            &[
                (":message-type", "exception"),
                (":exception-type", "throttlingException"),
            ],
            json!({ "message": "Too many requests" }),
        ),
    ]
    .concat();
    let events = reduce(&llama, &throttled, 5);
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some("Throttling error: Too many requests")
    );
    let cut = event("messageStart", json!({ "role": "assistant" }));
    let events = reduce(&llama, &cut, cut.len());
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some("Bedrock stream ended before messageStop")
    );
    let filtered = [
        event("messageStart", json!({ "role": "assistant" })),
        event(
            "messageStop",
            json!({ "stopReason": "guardrail_intervened" }),
        ),
    ]
    .concat();
    let events = reduce(&llama, &filtered, 3);
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some("guardrail_intervened")
    );
    // A cut-off tool call never runs.
    let partial = [
        event("messageStart", json!({ "role": "assistant" })),
        event("contentBlockStart", json!({ "contentBlockIndex": 0, "start": { "toolUse": { "toolUseId": "t", "name": "write" } } })),
        event("contentBlockDelta", json!({ "contentBlockIndex": 0, "delta": { "toolUse": { "input": "{\"path\"" } } })),
        event("contentBlockStop", json!({ "contentBlockIndex": 0 })),
        event("messageStop", json!({ "stopReason": "max_tokens" })),
    ]
    .concat();
    let events = reduce(&llama, &partial, 3);
    let message = last_message(&events);
    assert_eq!(message.stop_reason, StopReason::Error);
    assert!(message.content.is_empty());
}
