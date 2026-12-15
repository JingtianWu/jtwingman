use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn model() -> GoogleModel {
    GoogleModel {
        provider: "google".to_string(),
        id: "gemini-3-flash".to_string(),
        api: "google-generative-ai".to_string(),
        base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
        reasoning: true,
        input: vec!["text".to_string()],
    }
}

fn done(reducer: &mut StreamReducer) -> AssistantMessage {
    reducer.finish().expect("finishes");
    match reducer.drain_events().pop() {
        Some(AssistantMessageEvent::Done { message, .. }) => message,
        other => panic!("{other:?}"),
    }
}

#[test]
fn thoughts_text_and_a_signed_call_build_a_tool_use_reply() {
    let mut reducer = StreamReducer::new(&model());
    reducer.start();
    for chunk in [
        json!({ "responseId": "r1", "modelVersion": "gemini-3-flash", "candidates": [{ "content": { "parts": [
            { "thought": true, "text": "plan" },
            { "text": "Reading." },
        ] } }] }),
        json!({ "candidates": [{ "content": { "parts": [
            { "functionCall": { "name": "read", "args": { "path": "a" } } },
            { "thoughtSignature": "c2ln" },
        ] }, "finishReason": "STOP" }],
          "usageMetadata": { "promptTokenCount": 10, "cachedContentTokenCount": 4, "candidatesTokenCount": 3, "thoughtsTokenCount": 2 } }),
    ] {
        reducer.push(&chunk).expect("chunk");
    }
    let message = done(&mut reducer);
    assert_eq!(
        (
            message.stop_reason,
            message.response_id.as_deref(),
            message.response_model.as_deref(),
            message.usage.input,
            message.usage.output,
            message.usage.cache_read,
            message.usage.total_tokens,
        ),
        (StopReason::ToolUse, Some("r1"), None, 6, 5, 4, 15)
    );
    assert!(
        matches!(&message.content[0], AssistantBlock::Thinking(block) if block.thinking == "plan")
    );
    assert!(matches!(&message.content[1], AssistantBlock::Text(block) if block.text == "Reading."));
    let AssistantBlock::ToolCall(call) = &message.content[2] else {
        panic!("{message:?}");
    };
    assert_eq!(
        (call.name.as_str(), call.thought_signature.as_deref()),
        ("read", Some("c2ln"))
    );
    assert!(call.id.starts_with("read_"));
}

#[test]
fn a_blocked_prompt_a_stopped_generation_and_a_cut_stream_are_errors() {
    let mut reducer = StreamReducer::new(&model());
    let error = reducer
        .push(&json!({ "promptFeedback": { "blockReason": "SAFETY" } }))
        .expect_err("blocked");
    assert_eq!(error.message, "Google prompt blocked (SAFETY)");

    let mut reducer = StreamReducer::new(&model());
    reducer
        .push(
            &json!({ "candidates": [{ "finishReason": "RECITATION", "finishMessage": "quoted" }] }),
        )
        .expect("chunk");
    assert_eq!(
        reducer.finish().expect_err("stopped").message,
        "Google generation stopped (RECITATION): quoted"
    );

    let mut reducer = StreamReducer::new(&model());
    reducer
        .push(&json!({ "candidates": [{ "content": { "parts": [{ "text": "Hel" }] } }] }))
        .expect("chunk");
    let error = reducer.finish().expect_err("incomplete");
    assert_eq!(error.code.as_deref(), Some("STREAM_INCOMPLETE"));
    reducer.fail(error, false);
    let Some(AssistantMessageEvent::Error { error, .. }) = reducer.drain_events().pop() else {
        panic!("no error event");
    };
    assert_eq!(error.content.len(), 1);
}

#[test]
fn a_repeated_call_id_gets_a_new_one_and_another_model_version_is_noted() {
    let mut reducer = StreamReducer::new(&model());
    reducer
        .push(
            &json!({ "modelVersion": "gemini-3-flash-002", "candidates": [{ "content": { "parts": [
            { "functionCall": { "id": "c1", "name": "read", "args": {} } },
            { "functionCall": { "id": "c1", "name": "read", "args": {} } },
        ] }, "finishReason": "MAX_TOKENS" }] }),
        )
        .expect("chunk");
    let message = done(&mut reducer);
    let ids: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantBlock::ToolCall(call) => Some(call.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids[0], "c1");
    assert_ne!(ids[1], "c1");
    assert_eq!(
        (message.stop_reason, message.response_model.as_deref()),
        (StopReason::Length, Some("gemini-3-flash-002"))
    );
}

#[test]
fn tool_completion_waits_for_success_and_keeps_a_late_signature() {
    for finish in ["STOP", "MAX_TOKENS", "SAFETY", "incomplete"] {
        let mut reducer = StreamReducer::new(&model());
        reducer.start();
        reducer
            .push(&json!({ "candidates": [{ "content": { "parts": [
            { "functionCall": { "id": "c1", "name": "read", "args": {} } }
        ] } }] }))
            .expect("call");
        assert!(
            !reducer
                .drain_events()
                .iter()
                .any(|event| matches!(event, AssistantMessageEvent::ToolCallEnd { .. }))
        );
        reducer
            .push(&json!({ "candidates": [{ "content": { "parts": [
            { "thoughtSignature": "c2ln" }, { "text": "after" }
        ] } }] }))
            .expect("signature");
        assert!(
            reducer.drain_events().is_empty(),
            "keep blocks after the call in order"
        );
        if finish != "incomplete" {
            reducer
                .push(&json!({ "candidates": [{ "finishReason": finish }] }))
                .expect("finish reason");
        }
        if let Err(error) = reducer.finish() {
            reducer.fail(error, false);
        }
        let events = reducer.drain_events();
        let calls: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                AssistantMessageEvent::ToolCallEnd {
                    content_index,
                    partial,
                    tool_call,
                } => {
                    assert_eq!(
                        &partial.content[*content_index],
                        &AssistantBlock::ToolCall(tool_call.clone())
                    );
                    Some(tool_call.thought_signature.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            if finish == "STOP" {
                vec![Some("c2ln")]
            } else {
                vec![]
            }
        );
        let endings: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                AssistantMessageEvent::ToolCallEnd { .. } => Some("call"),
                AssistantMessageEvent::TextEnd { .. } => Some("text"),
                _ => None,
            })
            .collect();
        assert_eq!(
            endings,
            if finish == "STOP" {
                vec!["call", "text"]
            } else {
                vec!["text"]
            }
        );
    }
}
