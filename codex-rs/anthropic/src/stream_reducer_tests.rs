// How the stream's events become the contract's. Prices are left to usage records.

use super::*;
use codex_protocol::conversation::ContextUsage;
use codex_protocol::openai_models::InputModality;
use pretty_assertions::assert_eq;

fn model(id: &str) -> AnthropicModel {
    AnthropicModel {
        provider: "anthropic".to_string(),
        id: id.to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: vec![InputModality::Text],
        max_tokens: 4096,
        base_url: "https://api.anthropic.com".to_string(),
    }
}

fn kinds(events: &[AssistantMessageEvent]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start { .. } => "start",
            AssistantMessageEvent::TextStart { .. } => "text_start",
            AssistantMessageEvent::TextDelta { .. } => "text_delta",
            AssistantMessageEvent::TextEnd { .. } => "text_end",
            AssistantMessageEvent::ThinkingStart { .. } => "thinking_start",
            AssistantMessageEvent::ThinkingDelta { .. } => "thinking_delta",
            AssistantMessageEvent::ThinkingEnd { .. } => "thinking_end",
            AssistantMessageEvent::ToolCallStart { .. } => "toolcall_start",
            AssistantMessageEvent::ToolCallDelta { .. } => "toolcall_delta",
            AssistantMessageEvent::ToolCallEnd { .. } => "toolcall_end",
            AssistantMessageEvent::Done { .. } => "done",
            AssistantMessageEvent::Error { .. } => "error",
        })
        .collect()
}

fn result(events: &[AssistantMessageEvent]) -> &AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. }) => message,
        Some(AssistantMessageEvent::Error { error, .. }) => error,
        other => panic!("stream did not end: {other:?}"),
    }
}

fn message_start(id: &str, usage: Value) -> Value {
    json!({ "type": "message_start", "message": { "id": id, "usage": usage } })
}

fn end(stop_reason: &str, usage: Value) -> [Value; 2] {
    [
        json!({ "type": "message_delta", "delta": { "stop_reason": stop_reason }, "usage": usage }),
        json!({ "type": "message_stop" }),
    ]
}

fn block_start(index: i64, block: Value) -> Value {
    json!({ "type": "content_block_start", "index": index, "content_block": block })
}

fn block_delta(index: i64, delta: Value) -> Value {
    json!({ "type": "content_block_delta", "index": index, "delta": delta })
}

fn block_stop(index: i64) -> Value {
    json!({ "type": "content_block_stop", "index": index })
}

fn text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

fn usage_case(model_id: &str, initial: Value, last: Value) -> Usage {
    let events = reduce_stream(
        &model(model_id),
        [
            json!({
                "type": "message_start",
                "message": { "id": "msg", "model": model_id, "usage": initial },
            }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": last }),
            json!({ "type": "message_stop" }),
        ],
    );
    result(&events).usage.clone()
}

#[test]
fn does_not_fall_back_to_aggregate_usage_when_the_final_iteration_is_malformed() {
    let usage = usage_case(
        "claude-fable-5",
        json!({
            "input_tokens": 12,
            "output_tokens": 0,
            "cache_read_input_tokens": 120_000,
            "cache_creation_input_tokens": 0,
        }),
        json!({
            "input_tokens": 12,
            "output_tokens": 15_104,
            "cache_read_input_tokens": 819_661,
            "cache_creation_input_tokens": 93_130,
            "iterations": [{
                "type": "message",
                "input_tokens": "malformed",
                "output_tokens": 15_104,
                "cache_read_input_tokens": 148_862,
                "cache_creation_input_tokens": 0,
            }],
        }),
    );
    assert_eq!(usage.total_tokens, 927_907);
    assert_eq!(usage.context_usage, Some(ContextUsage::Unavailable));
}

#[test]
fn uses_complete_final_usage_when_start_buckets_are_zero_placeholders() {
    let zero = json!({
        "input_tokens": 0,
        "output_tokens": 0,
        "cache_read_input_tokens": 0,
        "cache_creation_input_tokens": 0,
    });
    let complete = usage_case(
        "claude-fable-5",
        zero.clone(),
        json!({
            "input_tokens": 12,
            "output_tokens": 15_104,
            "cache_read_input_tokens": 148_862,
            "cache_creation_input_tokens": 0,
        }),
    );
    assert_eq!(
        complete.context_usage,
        Some(ContextUsage::Available {
            prompt_tokens: 148_874,
            total_tokens: 163_978,
        })
    );
    let partial = usage_case("claude-fable-5", zero, json!({ "output_tokens": 15_104 }));
    assert_eq!(partial.context_usage, Some(ContextUsage::Unavailable));
}

#[test]
fn uses_accumulated_prompt_buckets_when_the_final_update_is_partial() {
    let usage = usage_case(
        "claude-sonnet-4-6",
        json!({
            "input_tokens": 12,
            "output_tokens": 0,
            "cache_read_input_tokens": 120_000,
            "cache_creation_input_tokens": 500,
        }),
        json!({
            "input_tokens": 12,
            "output_tokens": 15_104,
            "cache_read_input_tokens": 148_862,
            "cache_creation_input_tokens": null,
        }),
    );
    assert_eq!(
        usage.context_usage,
        Some(ContextUsage::Available {
            prompt_tokens: 149_374,
            total_tokens: 164_478,
        })
    );
}

#[test]
fn keeps_valid_start_buckets_when_a_sibling_is_malformed() {
    let usage = usage_case(
        "claude-sonnet-4-6",
        json!({
            "input_tokens": 12,
            "output_tokens": 0,
            "cache_read_input_tokens": "malformed",
            "cache_creation_input_tokens": 500,
        }),
        json!({ "input_tokens": 12, "output_tokens": 15_104, "cache_creation_input_tokens": null }),
    );
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write,
            usage.total_tokens
        ),
        (12, 15_104, 0, 500, 15_616)
    );
    assert_eq!(usage.context_usage, Some(ContextUsage::Unavailable));
}

#[test]
fn ignores_a_message_delta_without_usage() {
    let events = reduce_stream(
        &model("claude-sonnet-4-6"),
        [
            message_start(
                "msg",
                json!({
                    "input_tokens": 12,
                    "output_tokens": 0,
                    "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 4,
                }),
            ),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
            json!({ "type": "message_stop" }),
        ],
    );
    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.usage.total_tokens, 19);
    assert_eq!(
        message.usage.context_usage,
        Some(ContextUsage::Available {
            prompt_tokens: 19,
            total_tokens: 19,
        })
    );
}

#[test]
fn keeps_signed_thinking_text_and_the_response_identity() {
    let mut events = vec![
        json!({
            "type": "message_start",
            "message": { "id": "msg_1", "model": "claude-sonnet-4-6", "usage": { "input_tokens": 1, "output_tokens": 0 } },
        }),
        block_start(0, json!({ "type": "thinking", "thinking": "" })),
        block_delta(0, json!({ "type": "thinking_delta", "thinking": "think" })),
        block_delta(0, json!({ "type": "signature_delta", "signature": "sig_" })),
        block_delta(0, json!({ "type": "signature_delta", "signature": "1" })),
        block_stop(0),
        block_start(1, json!({ "type": "redacted_thinking", "data": "opaque" })),
        block_stop(1),
        block_start(2, json!({ "type": "text", "text": "" })),
        block_delta(2, json!({ "type": "text_delta", "text": "answer" })),
        block_stop(2),
    ];
    events.extend(end("end_turn", json!({ "output_tokens": 3 })));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);

    assert_eq!(
        kinds(&events),
        vec![
            "start",
            "thinking_start",
            "thinking_delta",
            "thinking_end",
            "thinking_start",
            "thinking_end",
            "text_start",
            "text_delta",
            "text_end",
            "done",
        ]
    );
    let message = result(&events);
    assert_eq!(message.response_id.as_deref(), Some("msg_1"));
    assert_eq!(message.response_model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(
        message.content,
        vec![
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "think".to_string(),
                thinking_signature: Some("sig_1".to_string()),
                redacted: None,
            }),
            AssistantBlock::Thinking(ThinkingContent {
                thinking: REDACTED_THINKING_TEXT.to_string(),
                thinking_signature: Some("opaque".to_string()),
                redacted: Some(true),
            }),
            text("answer"),
        ]
    );
}

#[test]
fn surfaces_structured_streaming_refusals() {
    for id in [
        "claude-fable-5",
        "claude-mythos-5",
        "claude-opus-5",
        "claude-sonnet-5",
    ] {
        let events = reduce_stream(
            &model(id),
            [
                message_start(
                    "msg_refusal",
                    json!({ "input_tokens": 3, "output_tokens": 0 }),
                ),
                block_start(0, json!({ "type": "text", "text": "" })),
                block_delta(
                    0,
                    json!({ "type": "text_delta", "text": "discard this partial output" }),
                ),
                block_stop(0),
                json!({
                    "type": "message_delta",
                    "delta": {
                        "stop_reason": "refusal",
                        "stop_details": {
                            "type": "refusal",
                            "category": "cyber",
                            "explanation": "This request is not allowed.",
                        },
                    },
                    "usage": { "input_tokens": 3, "output_tokens": 2 },
                }),
                json!({ "type": "message_stop" }),
            ],
        );
        assert_eq!(kinds(&events), vec!["error"], "{id}");
        let message = result(&events);
        assert_eq!(message.stop_reason, StopReason::Error);
        assert_eq!(message.content, Vec::new());
        assert_eq!(
            message.error_message.as_deref(),
            Some("Anthropic refusal (category: cyber): This request is not allowed.")
        );
        assert_eq!((message.usage.input, message.usage.output), (3, 2));
        let diagnostics = message.diagnostics.clone().unwrap_or_default();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["type"], json!("provider_refusal"));
        assert_eq!(
            diagnostics[0]["details"],
            json!({
                "provider": "anthropic",
                "category": "cyber",
                "explanation": "This request is not allowed.",
            })
        );
    }
}

#[test]
fn rebuilds_output_at_a_mid_stream_server_side_fallback() {
    let mut events = vec![
        json!({
            "type": "message_start",
            "message": { "id": "msg_fallback", "model": "claude-fable-5", "usage": { "input_tokens": 5, "output_tokens": 0 } },
        }),
        block_start(0, json!({ "type": "thinking", "thinking": "" })),
        block_delta(
            0,
            json!({ "type": "thinking_delta", "thinking": "pre-boundary reasoning" }),
        ),
        block_stop(0),
        block_start(1, json!({ "type": "text", "text": "" })),
        block_delta(1, json!({ "type": "text_delta", "text": "partial " })),
        block_stop(1),
        block_start(
            2,
            json!({ "type": "tool_use", "id": "call_1", "name": "lookup", "input": {} }),
        ),
        block_stop(2),
        block_start(
            3,
            json!({
                "type": "fallback",
                "from": { "model": "claude-fable-5" },
                "to": { "model": "claude-opus-4-8" },
            }),
        ),
        block_stop(3),
        block_start(4, json!({ "type": "text", "text": "" })),
        block_delta(4, json!({ "type": "text_delta", "text": "continued" })),
        block_stop(4),
    ];
    events.extend(end(
        "end_turn",
        json!({ "input_tokens": 5, "output_tokens": 9 }),
    ));
    let events = reduce_stream(&model("claude-fable-5"), events);

    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.content, vec![text("partial "), text("continued")]);
    assert_eq!(message.response_model.as_deref(), Some("claude-opus-4-8"));
    let diagnostics = message.diagnostics.clone().unwrap_or_default();
    assert_eq!(diagnostics[0]["type"], json!("provider_fallback"));
    assert_eq!(
        diagnostics[0]["details"],
        json!({
            "provider": "anthropic",
            "fromModel": "claude-fable-5",
            "toModel": "claude-opus-4-8",
        })
    );
    let kinds = kinds(&events);
    assert!(!kinds.contains(&"thinking_start"));
    assert!(!kinds.contains(&"toolcall_start"));
    assert_eq!(kinds.iter().filter(|kind| **kind == "start").count(), 1);
}

#[test]
fn records_a_pre_output_server_side_fallback() {
    let mut events = vec![
        json!({
            "type": "message_start",
            "message": { "id": "msg_fallback", "model": "claude-fable-5", "usage": { "input_tokens": 5, "output_tokens": 0 } },
        }),
        block_start(
            0,
            json!({
                "type": "fallback",
                "from": { "model": "claude-fable-5" },
                "to": { "model": "claude-opus-4-8" },
            }),
        ),
        block_stop(0),
        block_start(1, json!({ "type": "text", "text": "" })),
        block_delta(1, json!({ "type": "text_delta", "text": "Hi!" })),
        block_stop(1),
    ];
    events.extend(end(
        "end_turn",
        json!({ "input_tokens": 5, "output_tokens": 2 }),
    ));
    let events = reduce_stream(&model("claude-fable-5"), events);
    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.content, vec![text("Hi!")]);
    assert_eq!(message.response_model.as_deref(), Some("claude-opus-4-8"));
}

#[test]
fn routes_interleaved_blocks_by_their_event_indexes() {
    let mut events = vec![
        message_start(
            "msg_interleaved",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        ),
        block_start(0, json!({ "type": "text" })),
        block_start(1, json!({ "type": "text" })),
        block_delta(1, json!({ "type": "text_delta", "text": "second" })),
        block_delta(0, json!({ "type": "text_delta", "text": "first" })),
        block_stop(1),
        block_stop(0),
    ];
    events.extend(end(
        "end_turn",
        json!({ "input_tokens": 1, "output_tokens": 2 }),
    ));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    assert_eq!(result(&events).content, vec![text("first"), text("second")]);
}

#[test]
fn rejects_a_malformed_later_tool_before_any_sibling_runs() {
    let mut events = vec![
        message_start(
            "msg_tools",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        ),
        block_start(
            0,
            json!({ "type": "tool_use", "id": "call_valid", "name": "read", "input": {} }),
        ),
        block_delta(
            0,
            json!({ "type": "input_json_delta", "partial_json": "{\"path\":\"README.md\"}" }),
        ),
        block_stop(0),
        block_start(
            1,
            json!({ "type": "tool_use", "id": "call_invalid", "name": "read", "input": {} }),
        ),
        block_delta(
            1,
            json!({ "type": "input_json_delta", "partial_json": "{\"path\":\"SECRET.md\"" }),
        ),
        block_stop(1),
    ];
    events.extend(end(
        "tool_use",
        json!({ "input_tokens": 1, "output_tokens": 2 }),
    ));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    let kinds = kinds(&events);
    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::Error);
    assert_eq!(
        message.error_message.as_deref(),
        Some(MALFORMED_TOOL_CALL_ERROR_MESSAGE)
    );
    assert_eq!(
        message.error_code.as_deref(),
        Some(MALFORMED_TOOL_CALL_ERROR_CODE)
    );
    assert!(
        !message
            .error_body
            .clone()
            .unwrap_or_default()
            .contains("SECRET.md")
    );
    assert!(!kinds.contains(&"toolcall_end"));
    assert!(!kinds.contains(&"done"));
    assert!(
        !message
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
    );
}

#[test]
fn rejects_a_tool_call_that_never_receives_content_block_stop() {
    let mut events = vec![
        message_start(
            "msg_unsealed",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        ),
        block_start(
            0,
            json!({ "type": "tool_use", "id": "call_unsealed", "name": "read", "input": {} }),
        ),
        block_delta(
            0,
            json!({ "type": "input_json_delta", "partial_json": "{\"path\":\"README.md\"" }),
        ),
    ];
    events.extend(end(
        "tool_use",
        json!({ "input_tokens": 1, "output_tokens": 1 }),
    ));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    let kinds = kinds(&events);
    assert_eq!(kinds.last(), Some(&"error"));
    assert!(!kinds.contains(&"toolcall_end"));
    assert_eq!(
        result(&events).error_message.as_deref(),
        Some("Provider completed stream with an incomplete tool call")
    );
    assert!(result(&events).content.is_empty());
}

#[test]
fn uses_tool_input_seeded_at_block_start_when_no_deltas_arrive() {
    let mut events = vec![
        message_start(
            "msg_seeded",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        ),
        block_start(
            0,
            json!({
                "type": "tool_use",
                "id": "call_seeded",
                "name": "read",
                "input": { "path": "README.md" },
            }),
        ),
        block_stop(0),
    ];
    events.extend(end(
        "tool_use",
        json!({ "input_tokens": 1, "output_tokens": 1 }),
    ));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::ToolUse);
    let AssistantBlock::ToolCall(call) = &message.content[0] else {
        panic!("expected a tool call: {:?}", message.content);
    };
    assert_eq!(
        Value::Object(call.arguments.clone()),
        json!({ "path": "README.md" })
    );
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done {
            reason: DoneReason::ToolUse,
            ..
        })
    ));
    assert!(kinds(&events).contains(&"toolcall_end"));
}

#[test]
fn repairs_raw_control_characters_in_finished_tool_input() {
    let mut events = vec![
        message_start(
            "msg_repair",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        ),
        block_start(
            0,
            json!({ "type": "tool_use", "id": "call_1", "name": "write", "input": {} }),
        ),
        block_delta(
            0,
            json!({ "type": "input_json_delta", "partial_json": "{\"text\":\"a\tb\\q\\n\"}" }),
        ),
        block_stop(0),
    ];
    events.extend(end(
        "tool_use",
        json!({ "input_tokens": 1, "output_tokens": 1 }),
    ));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    let AssistantBlock::ToolCall(call) = &result(&events).content[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(call.arguments["text"], json!("a\tb\\q\n"));
}

#[test]
fn discards_buffered_output_when_the_stream_fails_before_a_terminal_status() {
    let events = reduce_stream(
        &model("claude-fable-5"),
        [
            block_start(0, json!({ "type": "text", "text": "" })),
            block_delta(
                0,
                json!({ "type": "text_delta", "text": "unsafe partial output" }),
            ),
        ],
    );
    assert_eq!(kinds(&events), vec!["error"]);
    let message = result(&events);
    assert_eq!(message.stop_reason, StopReason::Error);
    assert_eq!(message.content, Vec::new());
    assert_eq!(
        message.error_message.as_deref(),
        Some("Anthropic stream ended before message_stop")
    );
}

#[test]
fn reports_a_stream_error_event() {
    let events = reduce_stream(
        &model("claude-sonnet-4-6"),
        [
            json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } }),
        ],
    );
    assert_eq!(kinds(&events), vec!["error"]);
    assert_eq!(result(&events).error_message.as_deref(), Some("Overloaded"));
}

#[test]
fn rejects_unknown_stop_reasons() {
    let mut events = vec![message_start(
        "msg",
        json!({ "input_tokens": 1, "output_tokens": 0 }),
    )];
    events.extend(end("mystery", json!({ "output_tokens": 1 })));
    let events = reduce_stream(&model("claude-sonnet-4-6"), events);
    assert_eq!(kinds(&events), vec!["start", "error"]);
    assert_eq!(
        result(&events).error_message.as_deref(),
        Some("Unhandled stop reason: mystery")
    );
}

#[test]
fn proxies_may_omit_message_stop_after_a_stop_reason() {
    let proxied = AnthropicModel {
        base_url: "https://proxy.example.com".to_string(),
        ..model("claude-sonnet-4-6")
    };
    let events = reduce_stream(
        &proxied,
        [
            message_start("msg", json!({ "input_tokens": 1, "output_tokens": 0 })),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 1 } }),
        ],
    );
    assert_eq!(kinds(&events), vec!["start", "done"]);

    let cut_off = reduce_stream(
        &proxied,
        [message_start(
            "msg",
            json!({ "input_tokens": 1, "output_tokens": 0 }),
        )],
    );
    assert_eq!(
        result(&cut_off).error_message.as_deref(),
        Some("Anthropic stream ended before a terminal event")
    );
}

#[test]
fn seeded_deltas_reconstruct_from_the_latest_partial_without_duplication() {
    for (kind, fallback) in [("text", false), ("thinking", false), ("text", true)] {
        let mut input = vec![
            message_start("msg", json!({ "input_tokens": 1, "output_tokens": 0 })),
            block_start(0, json!({ "type": kind, kind: "seed" })),
            block_stop(0),
        ];
        if fallback {
            input.push(block_start(1, json!({ "type": "fallback" })));
            input.push(block_stop(1));
        }
        input.extend(end("end_turn", json!({ "output_tokens": 1 })));
        let events = reduce_stream(&model("claude-fable-5"), input);
        let mut content = Vec::new();
        let mut saw_delta = false;
        for event in &events {
            match event {
                AssistantMessageEvent::Start { partial }
                | AssistantMessageEvent::TextStart { partial, .. }
                | AssistantMessageEvent::ThinkingStart { partial, .. } => {
                    content = partial.content.clone();
                }
                AssistantMessageEvent::TextDelta {
                    content_index,
                    delta,
                    partial,
                }
                | AssistantMessageEvent::ThinkingDelta {
                    content_index,
                    delta,
                    partial,
                } => {
                    saw_delta = true;
                    if let Some(partial) = partial {
                        content = partial.content.clone();
                    } else {
                        match &mut content[*content_index] {
                            AssistantBlock::Text(block) => block.text.push_str(delta),
                            AssistantBlock::Thinking(block) => block.thinking.push_str(delta),
                            AssistantBlock::ToolCall(_) => panic!("expected text or thinking"),
                        }
                    }
                    assert_eq!(
                        content,
                        result(&events).content,
                        "{kind}, fallback={fallback}"
                    );
                }
                _ => {}
            }
        }
        assert!(saw_delta);
    }
}

#[test]
fn terminal_tool_arguments_preserve_large_integer_literals() {
    for note in [r"a\nb", "a\nb"] {
        let arguments = format!(
            r#"{{"id":18446744073709551617,"negative":-9223372036854775809,"boundary":9007199254740992,"safe":9007199254740991,"fraction":9007199254740992.0,"exponent":1e20,"text":"日本語😀 18446744073709551617 \"quoted\"","note":"{note}"}}"#
        );
        let mut input = vec![
            message_start("msg", json!({ "input_tokens": 1, "output_tokens": 0 })),
            block_start(
                0,
                json!({ "type": "tool_use", "id": "call", "name": "lookup", "input": {} }),
            ),
            block_delta(
                0,
                json!({ "type": "input_json_delta", "partial_json": arguments }),
            ),
            block_stop(0),
        ];
        input.extend(end("tool_use", json!({ "output_tokens": 1 })));
        let events = reduce_stream(&model("claude-sonnet-4-6"), input);
        let AssistantBlock::ToolCall(call) = &result(&events).content[0] else {
            panic!("expected tool call");
        };
        assert_eq!(
            Value::Object(call.arguments.clone()),
            json!({
                "id": "18446744073709551617",
                "negative": "-9223372036854775809",
                "boundary": "9007199254740992",
                "safe": 9007199254740991_u64,
                "fraction": 9007199254740992.0,
                "exponent": 1e20,
                "text": "日本語😀 18446744073709551617 \"quoted\"",
                "note": "a\nb",
            })
        );
    }
}

/// A reply that used Anthropic's own web search streams to its answer: the search's server
/// blocks and the text's citations pass by, and a paused turn ends like a finished one.
#[test]
fn a_reply_that_searched_the_web_streams_to_its_answer() {
    for stop_reason in ["end_turn", "pause_turn"] {
        let mut stream = vec![
            message_start("msg", json!({ "input_tokens": 5, "output_tokens": 0 })),
            block_start(
                0,
                json!({ "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {} }),
            ),
            block_delta(
                0,
                json!({ "type": "input_json_delta", "partial_json": "{\"query\":\"weather\"}" }),
            ),
            block_stop(0),
            block_start(
                1,
                json!({
                    "type": "web_search_tool_result",
                    "tool_use_id": "srvtoolu_1",
                    "content": [{ "type": "web_search_result", "url": "https://example.com", "title": "Example", "encrypted_content": "abc" }],
                }),
            ),
            block_stop(1),
            block_start(2, json!({ "type": "text", "text": "" })),
            block_delta(2, json!({ "type": "text_delta", "text": "It is sunny." })),
            block_delta(
                2,
                json!({ "type": "citations_delta", "citation": { "type": "web_search_result_location", "url": "https://example.com", "cited_text": "sunny" } }),
            ),
            block_stop(2),
        ];
        stream.extend(end(stop_reason, json!({ "output_tokens": 7 })));
        let events = reduce_stream(&model("claude-sonnet-4-6"), stream);
        let message = result(&events);
        assert_eq!(message.stop_reason, StopReason::Stop, "{stop_reason}");
        assert_eq!(message.content, vec![text("It is sunny.")], "{stop_reason}");
    }
}
