use super::*;
use crate::request::RequestOptions;
use crate::request::build_request;
use crate::test_support::model;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::ContextUsage;
use pretty_assertions::assert_eq;
use serde_json::json;

fn build(
    model: &CompletionsModel,
    context: &codex_protocol::conversation::Context,
    options: &RequestOptions,
) -> CompletionsRequest {
    build_request(model, context, options).expect("the request builds")
}

fn reasoning_model() -> CompletionsModel {
    CompletionsModel {
        reasoning: true,
        ..model(
            "deepseek",
            "deepseek-v4",
            "https://api.deepseek.com",
            "deepseek-native",
        )
    }
}

fn request(model: &CompletionsModel, level: Option<&str>) -> CompletionsRequest {
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    build(
        model,
        &context,
        &RequestOptions {
            reasoning: level.map(str::to_string),
            ..RequestOptions::default()
        },
    )
}

fn delta(delta: Value) -> Value {
    json!({ "id": "chatcmpl-1", "model": "deepseek-v4", "choices": [{ "index": 0, "delta": delta }] })
}

fn finish(reason: &str) -> Value {
    json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })
}

/// Each event's kind and content index, with deltas and ends' content.
fn outline(events: &[AssistantMessageEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start { .. } => "start".to_string(),
            AssistantMessageEvent::TextStart { content_index, .. } => {
                format!("text_start {content_index}")
            }
            AssistantMessageEvent::TextDelta {
                content_index,
                delta,
                ..
            } => {
                format!("text_delta {content_index} {delta}")
            }
            AssistantMessageEvent::TextEnd {
                content_index,
                content,
                ..
            } => {
                format!("text_end {content_index} {content}")
            }
            AssistantMessageEvent::ThinkingStart { content_index, .. } => {
                format!("thinking_start {content_index}")
            }
            AssistantMessageEvent::ThinkingDelta {
                content_index,
                delta,
                ..
            } => {
                format!("thinking_delta {content_index} {delta}")
            }
            AssistantMessageEvent::ThinkingEnd {
                content_index,
                content,
                ..
            } => {
                format!("thinking_end {content_index} {content}")
            }
            AssistantMessageEvent::ToolCallStart { content_index, .. } => {
                format!("toolcall_start {content_index}")
            }
            AssistantMessageEvent::ToolCallDelta {
                content_index,
                delta,
                ..
            } => {
                format!("toolcall_delta {content_index} {delta}")
            }
            AssistantMessageEvent::ToolCallEnd {
                content_index,
                tool_call,
                ..
            } => format!(
                "toolcall_end {content_index} {} {}",
                tool_call.name,
                Value::Object(tool_call.arguments.clone())
            ),
            AssistantMessageEvent::Done { reason, .. } => format!("done {reason:?}"),
            AssistantMessageEvent::Error { reason, error } => format!(
                "error {reason:?} {}",
                error.error_message.clone().unwrap_or_default()
            ),
        })
        .collect()
}

fn final_message(events: &[AssistantMessageEvent]) -> AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. }) => message.clone(),
        Some(AssistantMessageEvent::Error { error, .. }) => error.clone(),
        _ => panic!("the stream did not end"),
    }
}

#[test]
fn reasoning_then_text_streams_as_two_blocks() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, Some("high")),
        [
            delta(json!({ "role": "assistant", "reasoning_content": "Think" })),
            delta(json!({ "reasoning_content": "ing." })),
            delta(json!({ "content": "Hi" })),
            delta(json!({ "content": " there." })),
            finish("stop"),
        ],
    );
    assert_eq!(
        outline(&events),
        vec![
            "start",
            "thinking_start 0",
            "thinking_delta 0 Think",
            "thinking_delta 0 ing.",
            "thinking_end 0 Thinking.",
            // After structured reasoning, content text waits for the stream's end.
            "text_start 1",
            "text_delta 1 Hi there.",
            "text_end 1 Hi there.",
            "done Stop",
        ]
    );
    let message = final_message(&events);
    assert_eq!(
        message.content,
        vec![
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "Thinking.".to_string(),
                thinking_signature: Some("reasoning_content".to_string()),
                redacted: None,
            }),
            AssistantBlock::Text(TextContent {
                text: "Hi there.".to_string(),
                text_signature: None,
            }),
        ]
    );
    assert_eq!(message.response_id.as_deref(), Some("chatcmpl-1"));
    assert_eq!(message.response_model, None);
}

#[test]
fn reasoning_is_dropped_when_it_was_not_asked_for() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, Some("off")),
        [
            delta(json!({ "reasoning_content": "hidden" })),
            delta(json!({ "content": "Answer." })),
            finish("stop"),
        ],
    );
    assert_eq!(
        outline(&events),
        vec![
            "start",
            "text_start 0",
            "text_delta 0 Answer.",
            "text_end 0 Answer.",
            "done Stop"
        ]
    );
}

#[test]
fn tool_calls_assemble_by_index_and_end_with_their_arguments() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "content": "Reading." })),
            delta(
                json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function",
                "function": { "name": "read", "arguments": "{\"pa" } }] }),
            ),
            delta(
                json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "th\":\"a\"}" } }] }),
            ),
            finish("tool_calls"),
        ],
    );
    assert_eq!(
        outline(&events),
        vec![
            "start",
            "text_start 0",
            "text_delta 0 Reading.",
            "text_end 0 Reading.",
            "toolcall_start 1",
            "toolcall_delta 1 {\"pa",
            "toolcall_delta 1 th\":\"a\"}",
            "toolcall_end 1 read {\"path\":\"a\"}",
            "done ToolUse",
        ]
    );
}

#[test]
fn a_stop_with_only_tool_calls_is_a_tool_turn() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "tool_calls": [{ "index": 0, "id": "call_1",
                "function": { "name": "run", "arguments": "{}" } }] })),
            finish("stop"),
        ],
    );
    assert_eq!(
        outline(&events).last().map(String::as_str),
        Some("done ToolUse")
    );
}

#[test]
fn malformed_tool_arguments_fail_the_turn_without_running_the_call() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "tool_calls": [{ "index": 0, "id": "call_1",
                "function": { "name": "write", "arguments": "{\"path\":" } }] })),
            finish("tool_calls"),
        ],
    );
    assert_eq!(
        outline(&events).last().map(String::as_str),
        Some("error Error Provider returned an incomplete or malformed tool call")
    );
    assert_eq!(final_message(&events).content, Vec::new());
}

#[test]
fn a_stream_without_a_finish_reason_fails() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [delta(json!({ "content": "Partial" }))],
    );
    assert_eq!(
        outline(&events),
        vec![
            "start",
            "text_start 0",
            "text_delta 0 Partial",
            "text_end 0 Partial",
            "error Error Stream ended without finish_reason",
        ]
    );
}

#[test]
fn a_length_finish_drops_unfinished_tool_calls() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "content": "Long" })),
            delta(json!({ "tool_calls": [{ "index": 0, "id": "call_1",
                "function": { "name": "run", "arguments": "{\"a\"" } }] })),
            finish("length"),
        ],
    );
    assert_eq!(
        outline(&events).last().map(String::as_str),
        Some("done Length")
    );
    assert_eq!(final_message(&events).content.len(), 1);
}

#[test]
fn a_legacy_function_call_becomes_a_tool_call_when_its_finish_confirms_it() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "function_call": { "name": "run", "arguments": "{\"x\":" } })),
            delta(json!({ "function_call": { "arguments": "1}" } })),
            finish("function_call"),
        ],
    );
    let message = final_message(&events);
    let AssistantBlock::ToolCall(call) = &message.content[0] else {
        panic!("expected a tool call, got {:?}", message.content);
    };
    assert_eq!(
        (call.name.as_str(), Value::Object(call.arguments.clone())),
        ("run", json!({ "x": 1 }))
    );
    assert!(call.id.starts_with("call_") && call.id.len() == 29);
}

#[test]
fn tagged_reasoning_in_content_is_hidden() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "content": "<think>plan" })),
            delta(json!({ "content": "</think>Answer." })),
            finish("stop"),
        ],
    );
    assert_eq!(
        final_message(&events).content,
        vec![AssistantBlock::Text(TextContent {
            text: "Answer.".to_string(),
            text_signature: None,
        })]
    );
}

#[test]
fn usage_splits_cache_reads_out_of_the_prompt_and_takes_a_billed_cost() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "content": "Hi" })),
            json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120,
                    "prompt_tokens_details": { "cached_tokens": 60 }, "cost": 0.002 } }),
        ],
    );
    let usage = final_message(&events).usage;
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.total_tokens,
            usage.cost.total
        ),
        (40, 20, 60, 120, 0.002)
    );
    assert_eq!(
        usage.context_usage,
        Some(ContextUsage::Available {
            prompt_tokens: 100,
            total_tokens: 120
        })
    );
}

#[test]
fn an_unknown_finish_reason_fails_the_turn() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [delta(json!({ "content": "Hi" })), finish("content_filter")],
    );
    assert_eq!(
        outline(&events).last().map(String::as_str),
        Some("error Error Provider finish_reason: content_filter")
    );
}

#[test]
fn encrypted_reasoning_attaches_to_the_first_matching_tool_call() {
    let model = reasoning_model();
    let detail = json!({ "type": "reasoning.encrypted", "id": "call_1", "data": "opaque" });
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "reasoning_details": [&detail] })),
            delta(json!({ "tool_calls": [{ "index": 0, "id": "call_1",
                "function": { "name": "run", "arguments": "{}" } }] })),
            finish("tool_calls"),
        ],
    );
    let message = final_message(&events);
    let AssistantBlock::ToolCall(call) = &message.content[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(call.thought_signature, Some(detail.to_string()));
}

#[test]
fn a_refusal_is_visible_text() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(json!({ "refusal": "I can't help with that." })),
            finish("stop"),
        ],
    );
    assert_eq!(
        final_message(&events).content,
        vec![AssistantBlock::Text(TextContent {
            text: "I can't help with that.".to_string(),
            text_signature: None,
        })]
    );
}

#[test]
fn complete_message_fallback_accepts_null_delta_and_preserves_delta_precedence() {
    let model = reasoning_model();
    for delta in [None, Some(Value::Null), Some(json!({ "content": "Delta" }))] {
        let expected = if delta.as_ref().is_some_and(Value::is_object) {
            "Delta"
        } else {
            "Message"
        };
        let mut choice = json!({
            "index": 0,
            "message": { "role": "assistant", "content": "Message" },
            "finish_reason": "stop"
        });
        if let Some(delta) = delta {
            choice["delta"] = delta;
        }
        let events = reduce_stream(
            &model,
            &request(&model, None),
            [json!({ "choices": [choice] })],
        );
        assert_eq!(
            outline(&events),
            vec![
                "start".to_string(),
                "text_start 0".to_string(),
                format!("text_delta 0 {expected}"),
                format!("text_end 0 {expected}"),
                "done Stop".to_string(),
            ]
        );
        assert_eq!(
            final_message(&events).content,
            vec![AssistantBlock::Text(TextContent {
                text: expected.to_string(),
                text_signature: None,
            })]
        );
    }
}

fn deepseek_request(model: &CompletionsModel) -> CompletionsRequest {
    // DeepSeek's endpoint reads DSML markup in visible text.
    let mut request = request(model, None);
    request.compat.thinking_format = "deepseek".to_string();
    request
}

#[test]
fn text_during_a_tool_call_follows_the_call() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(
                json!({ "tool_calls": [{ "index": 0, "id": "call_1", "function": { "name": "run", "arguments": "{}" } }] }),
            ),
            delta(json!({ "content": "After." })),
            finish("tool_calls"),
        ],
    );
    assert_eq!(
        outline(&events),
        vec![
            "start",
            "toolcall_start 0",
            "toolcall_delta 0 {}",
            "toolcall_end 0 run {}",
            "text_start 1",
            "text_delta 1 After.",
            "text_end 1 After.",
            "done ToolUse",
        ]
    );
}

#[test]
fn interleaved_tool_and_content_blocks_finish_in_message_order() {
    let model = reasoning_model();
    for arguments in ["{}", "{"] {
        let events = reduce_stream(
            &model,
            &request(&model, None),
            [
                delta(json!({ "content": "Before." })),
                delta(json!({ "tool_calls": [{ "index": 0, "id": "a",
                    "function": { "name": "run", "arguments": arguments } }] })),
                delta(json!({ "content": "Between." })),
                delta(json!({ "tool_calls": [{ "index": 1, "id": "b",
                    "function": { "name": "run", "arguments": "{}" } }] })),
                delta(json!({ "reasoning_content": "After." })),
                finish("tool_calls"),
            ],
        );
        let mut active = None;
        let mut completed = Vec::new();
        for event in &events {
            match event {
                AssistantMessageEvent::TextStart { content_index, .. }
                | AssistantMessageEvent::ThinkingStart { content_index, .. } => {
                    assert_eq!(active.replace(*content_index), None);
                }
                AssistantMessageEvent::TextEnd {
                    content_index,
                    partial,
                    ..
                }
                | AssistantMessageEvent::ThinkingEnd {
                    content_index,
                    partial,
                    ..
                } => {
                    assert_eq!(active.take(), Some(*content_index));
                    completed.push(partial.content[*content_index].clone());
                }
                AssistantMessageEvent::ToolCallEnd { tool_call, .. } => {
                    assert_eq!(
                        active, None,
                        "a tool must not consume another block's item ID"
                    );
                    completed.push(AssistantBlock::ToolCall(tool_call.clone()));
                }
                _ => {}
            }
        }
        assert_eq!(active, None);
        assert_eq!(completed, final_message(&events).content);
        assert_eq!(
            final_message(&events).stop_reason,
            if arguments == "{}" {
                StopReason::ToolUse
            } else {
                StopReason::Error
            }
        );
    }
}

#[test]
fn dsml_markup_in_deepseek_text_becomes_a_tool_call() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &deepseek_request(&model),
        [
            delta(
                json!({ "content": "<｜DSML｜tool_calls><｜DSML｜invoke name=\"run\"><｜DSML｜parameter name=\"x\">1</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜tool_calls>" }),
            ),
            finish("stop"),
        ],
    );
    let message = final_message(&events);
    let [AssistantBlock::ToolCall(call)] = message.content.as_slice() else {
        panic!("expected one tool call, got {:?}", message.content);
    };
    assert_eq!(
        (
            call.name.as_str(),
            Value::Object(call.arguments.clone()),
            message.stop_reason
        ),
        ("run", json!({ "x": "1" }), StopReason::ToolUse)
    );
}

#[test]
fn a_clean_done_needs_no_finish_reason() {
    let model = reasoning_model();
    let mut reducer = StreamReducer::new(&model, &request(&model, None));
    reducer
        .push(&delta(json!({ "content": "Hi" })))
        .expect("pushes");
    reducer.mark_done();
    reducer.finish().expect("finishes");
    assert_eq!(
        outline(&reducer.drain_events()).last().map(String::as_str),
        Some("done Stop")
    );
}

#[test]
fn hidden_reasoning_shows_as_an_empty_reasoning_delta() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, Some("high")),
        [
            json!({ "id": "c1", "choices": [], "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8, "completion_tokens_details": { "reasoning_tokens": 3 } } }),
            delta(json!({ "content": "Hi" })),
            finish("stop"),
        ],
    );
    assert_eq!(
        outline(&events)[1..3],
        ["thinking_start 0", "thinking_delta 0 "]
    );
}

#[test]
fn a_gemini_thought_signature_rides_on_its_tool_call() {
    let model = reasoning_model();
    let events = reduce_stream(
        &model,
        &request(&model, None),
        [
            delta(
                json!({ "tool_calls": [{ "index": 0, "id": "call_1", "extra_content": { "google": { "thought_signature": "sig" } },
                "function": { "name": "run", "arguments": "{}" } }] }),
            ),
            finish("tool_calls"),
        ],
    );
    let message = final_message(&events);
    let AssistantBlock::ToolCall(call) = &message.content[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(call.thought_signature.as_deref(), Some("sig"));
}
