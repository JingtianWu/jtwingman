use super::*;
use codex_history::entry::ProviderState;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::error::CodexErrorDetails;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::json;

fn message(content: Vec<AssistantBlock>) -> AssistantMessage {
    AssistantMessage {
        content,
        api: "anthropic-messages".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-5-5".to_string(),
        response_model: None,
        response_id: Some("msg_1".to_string()),
        provider_replay: None,
        turn_id: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        end_turn: None,
        error_message: None,
        error_code: None,
        error_type: None,
        error_body: None,
        timestamp: 0,
    }
}

fn events(event: AssistantMessageEvent) -> Vec<ResponseEvent> {
    response_events(event, &HashSet::from(["apply_patch".to_string()]))
        .into_iter()
        .map(|event| event.expect("an event"))
        .collect()
}

fn done_body(event: AssistantMessageEvent) -> EntryBody {
    match events(event).pop() {
        Some(ResponseEvent::OutputItemDone(entry)) => entry.body,
        other => panic!("expected a finished item: {other:?}"),
    }
}

#[test]
fn counts_cached_prompt_tokens_as_input() {
    let usage = Usage {
        input: 10,
        output: 5,
        cache_read: 100,
        cache_write: 20,
        ..Usage::default()
    };
    assert_eq!(
        token_usage(&usage),
        TokenUsage {
            input_tokens: 130,
            cached_input_tokens: 100,
            cache_write_input_tokens: 20,
            output_tokens: 5,
            reasoning_output_tokens: 0,
            total_tokens: 135,
            ..TokenUsage::default()
        }
    );
}

#[tokio::test]
async fn a_required_stop_rejects_truncation_without_changing_normal_streams() {
    for required in [None, Some(StopReason::Stop)] {
        let (tx, rx) = mpsc::channel(1);
        tx.send(AssistantMessageEvent::Done {
            reason: DoneReason::Length,
            message: AssistantMessage {
                stop_reason: StopReason::Length,
                ..message(Vec::new())
            },
        })
        .await
        .expect("send response");
        drop(tx);
        let mut stream = response_stream(rx, HashSet::new(), required);
        let event = stream.next().await.expect("terminal event");
        if required.is_some() {
            assert!(event.is_err());
        } else {
            assert!(matches!(event, Ok(ResponseEvent::Completed { .. })));
        }
        assert!(stream.next().await.is_none());
    }
}

#[test]
fn text_streams_as_one_assistant_item() {
    let added = events(AssistantMessageEvent::TextStart {
        content_index: 0,
        partial: message(Vec::new()),
    });
    assert!(matches!(
        added.as_slice(),
        [ResponseEvent::OutputItemAdded(entry)] if matches!(entry.body, EntryBody::Message(_))
    ));
    assert!(matches!(
        events(AssistantMessageEvent::TextDelta {
            content_index: 0,
            delta: "Hi".to_string(),
            partial: None,
        })
        .as_slice(),
        [ResponseEvent::OutputTextDelta(delta)] if delta == "Hi"
    ));
    let text = AssistantBlock::Text(TextContent {
        text: "Hi".to_string(),
        text_signature: None,
    });
    assert_eq!(
        done_body(AssistantMessageEvent::TextEnd {
            content_index: 0,
            content: "Hi".to_string(),
            partial: message(vec![text]),
        }),
        EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content: vec![EntryContent::Text {
                text: "Hi".to_string()
            }],
            phase: None,
            signature: None,
        })
    );
}

#[test]
fn thinking_finishes_with_its_signature() {
    let thinking = AssistantBlock::Thinking(ThinkingContent {
        thinking: "plan".to_string(),
        thinking_signature: Some("sig_1".to_string()),
        redacted: None,
    });
    assert_eq!(
        done_body(AssistantMessageEvent::ThinkingEnd {
            content_index: 0,
            content: "plan".to_string(),
            partial: message(vec![thinking]),
        }),
        EntryBody::Thinking(ThinkingEntry {
            text: "plan".to_string(),
            signature: Some(ProviderState {
                kind: crate::contract_bridge::THINKING_SIGNATURE.to_string(),
                data: "sig_1".to_string(),
            }),
            redacted: false,
        })
    );
}

#[test]
fn a_finished_freeform_call_carries_its_raw_input() {
    let call = ToolCall {
        is_async: false,
        id: "call_1".to_string(),
        name: "apply_patch".to_string(),
        arguments: serde_json::Map::from_iter([("input".to_string(), json!("*** Begin Patch"))]),
        thought_signature: None,
        execution_mode: None,
    };
    assert_eq!(
        done_body(AssistantMessageEvent::ToolCallEnd {
            content_index: 0,
            tool_call: call.clone(),
            partial: message(vec![AssistantBlock::ToolCall(call)]),
        }),
        EntryBody::ToolCall(ToolCallEntry {
            kind: ToolKind::Freeform,
            call_id: Some("call_1".to_string()),
            name: "apply_patch".to_string(),
            namespace: None,
            arguments: "*** Begin Patch".to_string(),
            encrypted_arguments: None,
            thought_signature: None,
        })
    );
}

#[test]
fn completion_reports_the_response_and_its_usage() {
    let mut done = message(Vec::new());
    done.usage.input = 3;
    done.usage.output = 2;
    let events = events(AssistantMessageEvent::Done {
        reason: DoneReason::Stop,
        message: done,
    });
    let [
        ResponseEvent::Completed {
            response_id,
            token_usage: Some(usage),
            ..
        },
    ] = events.as_slice()
    else {
        panic!("expected completion: {events:?}");
    };
    assert_eq!(response_id, "msg_1");
    assert_eq!((usage.input_tokens, usage.output_tokens), (3, 2));
}

#[test]
fn refusals_fail_the_turn_and_other_errors_may_retry() {
    let mut refused = message(Vec::new());
    refused.stop_reason = StopReason::Error;
    refused.error_message = Some("Anthropic refusal.".to_string());
    refused.diagnostics = Some(vec![json!({ "type": "provider_refusal" })]);
    assert!(matches!(
        stream_error(&refused).details(),
        CodexErrorDetails::InvalidRequest(message) if message == "Anthropic refusal."
    ));

    let mut failed = message(Vec::new());
    failed.error_message = Some("Overloaded".to_string());
    let mapped = response_events(
        AssistantMessageEvent::Error {
            reason: ErrorReason::Error,
            error: failed,
        },
        &HashSet::new(),
    );
    assert!(matches!(
        mapped.as_slice(),
        [Err(error)] if matches!(error.details(), CodexErrorDetails::Stream(message) if message == "Overloaded")
    ));
}

#[tokio::test]
async fn dropping_a_repaired_response_closes_the_adapter_stream() {
    let (tx, rx) = mpsc::channel(4);
    let repaired = repair_plain_text_tool_calls(rx, &["read".to_string()]);
    let mut response =
        response_stream(repaired, HashSet::new(), /*required_stop_reason*/ None);
    tx.send(AssistantMessageEvent::Start {
        partial: message(Vec::new()),
    })
    .await
    .unwrap();
    assert!(matches!(
        response.next().await,
        Some(Ok(ResponseEvent::Created { .. }))
    ));
    tx.send(AssistantMessageEvent::TextStart {
        content_index: 0,
        partial: message(Vec::new()),
    })
    .await
    .unwrap();
    tx.send(AssistantMessageEvent::TextDelta {
        content_index: 0,
        delta: "[tool:read]".to_string(),
        partial: None,
    })
    .await
    .unwrap();
    drop(response);
    tokio::time::timeout(std::time::Duration::from_secs(1), tx.closed())
        .await
        .expect("cancelling the response must close even a held or idle adapter stream");
}
