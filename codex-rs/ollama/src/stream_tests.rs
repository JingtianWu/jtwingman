use super::*;
use crate::request::RequestOptions;
use crate::request::build_request;
use codex_protocol::conversation::Context;
use codex_protocol::openai_models::InputModality;
use pretty_assertions::assert_eq;
use serde_json::json;

fn model(id: &str) -> OllamaModel {
    OllamaModel {
        provider: "ollama".to_string(),
        id: id.to_string(),
        base_url: "http://127.0.0.1:11434".to_string(),
        reasoning: Some(true),
        input: vec![InputModality::Text],
        context_tokens: None,
    }
}

fn reduce(model: &OllamaModel, records: &[Value]) -> Vec<AssistantMessageEvent> {
    let request = build_request(
        model,
        &Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        &RequestOptions::default(),
    );
    let mut reducer = StreamReducer::new(model, &request);
    let result = records
        .iter()
        .try_for_each(|record| reducer.push(parse_record(&record.to_string())?))
        .and_then(|()| reducer.finish());
    if let Err(error) = result {
        reducer.fail(error, false);
    }
    reducer.drain_events()
}

fn kinds(events: &[AssistantMessageEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start { .. } => "start".to_string(),
            AssistantMessageEvent::ThinkingStart { .. } => "thinking_start".to_string(),
            AssistantMessageEvent::ThinkingDelta { delta, .. } => format!("thinking {delta}"),
            AssistantMessageEvent::ThinkingEnd { .. } => "thinking_end".to_string(),
            AssistantMessageEvent::TextStart { content_index, .. } => {
                format!("text_start {content_index}")
            }
            AssistantMessageEvent::TextDelta { delta, .. } => format!("text {delta}"),
            AssistantMessageEvent::TextEnd { .. } => "text_end".to_string(),
            AssistantMessageEvent::ToolCallStart { content_index, .. } => {
                format!("call_start {content_index}")
            }
            AssistantMessageEvent::ToolCallDelta { delta, .. } => format!("call {delta}"),
            AssistantMessageEvent::ToolCallEnd { tool_call, .. } => {
                format!("call_end {}", tool_call.name)
            }
            AssistantMessageEvent::Done { reason, .. } => format!("done {reason:?}"),
            AssistantMessageEvent::Error { error, .. } => {
                format!("error {}", error.error_message.clone().unwrap_or_default())
            }
        })
        .collect()
}

#[test]
fn thinking_text_and_calls_stream_in_order_with_reported_usage() {
    let events = reduce(
        &model("qwen3"),
        &[
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "", "thinking": "plan" }, "done": false }),
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "Hi" }, "done": false }),
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "", "tool_calls": [{ "function": { "name": "read", "arguments": { "path": "a" } } }] }, "done": false }),
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "" }, "done": true, "done_reason": "stop", "prompt_eval_count": 20, "prompt_eval_cached_count": 5, "eval_count": 7 }),
        ],
    );
    assert_eq!(
        kinds(&events),
        vec![
            "start",
            "thinking_start",
            "thinking plan",
            "thinking_end",
            "text_start 1",
            "text Hi",
            "text_end",
            "call_start 2",
            "call {\"path\":\"a\"}",
            "call_end read",
            "done ToolUse",
        ]
    );
    let Some(AssistantMessageEvent::Done { message, .. }) = events.last() else {
        panic!("a done event");
    };
    assert_eq!(
        (
            message.usage.input,
            message.usage.cache_read,
            message.usage.output,
            message.usage.total_tokens
        ),
        (15, 5, 7, 27)
    );
}

#[test]
fn a_length_stop_drops_calls_and_a_missing_terminal_fails() {
    let events = reduce(
        &model("qwen3"),
        &[
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "", "tool_calls": [{ "function": { "name": "read", "arguments": {} } }] }, "done": false }),
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "" }, "done": true, "done_reason": "length" }),
        ],
    );
    assert_eq!(
        kinds(&events).last().map(String::as_str),
        Some("done Length")
    );
    let incomplete = reduce(
        &model("qwen3"),
        &[
            json!({ "model": "qwen3", "message": { "role": "assistant", "content": "Hi" }, "done": false }),
        ],
    );
    assert_eq!(
        kinds(&incomplete).last().cloned(),
        Some(format!("error {INCOMPLETE_STREAM_ERROR_MESSAGE}"))
    );
    assert!(
        parse_record("{\"error\":\"model not found\",\"status\":404}")
            .is_err_and(|error| error.message == "404: model not found")
    );
}

#[test]
fn kimi_cloud_inline_reasoning_is_held_and_cut_at_its_boundary() {
    let reasoning = "r".repeat(90);
    let events = reduce(
        &model("kimi-k3:cloud"),
        &[
            json!({ "model": "k", "message": { "role": "assistant", "content": reasoning }, "done": false }),
            json!({ "model": "k", "message": { "role": "assistant", "content": " \u{FE0F} Answer." }, "done": true }),
        ],
    );
    assert_eq!(
        kinds(&events),
        vec![
            "start",
            "text_start 0",
            "text Answer.",
            "text_end",
            "done Stop"
        ]
    );
}
