//! The brain adapters' contract events as JT's stream events: each finished block becomes a
//! conversation entry, and the final message reports the response and its usage.

use std::collections::HashSet;

use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ThinkingEntry;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::Usage;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::protocol::TokenUsage;
use codex_tool_call_repair::PlainTextToolCallStream;
use codex_tool_call_repair::Span;
use codex_tool_call_repair::ToolNames;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::client_common::ResponseEvent;
use crate::client_common::ResponseStream;
use crate::contract_bridge::reply_entries;

const RESPONSE_STREAM_CHANNEL_CAPACITY: usize = 1600;

/// The contract's usage as JT's token usage: input counts every prompt token, cached or not.
pub(crate) fn token_usage(usage: &Usage) -> TokenUsage {
    let as_i64 = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    let input = usage.input + usage.cache_read + usage.cache_write;
    TokenUsage {
        input_tokens: as_i64(input),
        cached_input_tokens: as_i64(usage.cache_read),
        cache_write_input_tokens: as_i64(usage.cache_write),
        output_tokens: as_i64(usage.output),
        reasoning_output_tokens: 0,
        total_tokens: as_i64(input + usage.output),
        ..TokenUsage::default()
    }
}

/// A refused or oversized prompt fails the turn; other stream failures may be retried.
fn stream_error(message: &AssistantMessage) -> CodexErr {
    if message.error_code.as_deref() == Some("context_window_exceeded") {
        return CodexErr::ContextWindowExceeded;
    }
    let text = message
        .error_message
        .clone()
        .unwrap_or_else(|| "model stream failed".to_string());
    let refused = message.diagnostics.iter().flatten().any(|diagnostic| {
        diagnostic.get("type").and_then(serde_json::Value::as_str) == Some("provider_refusal")
    });
    if refused {
        CodexErr::InvalidRequest(text)
    } else {
        CodexErr::Stream(text)
    }
}

fn empty_assistant_text() -> NewEntry {
    NewEntry::new(EntryBody::Message(MessageEntry {
        role: MessageRole::Assistant,
        content: vec![EntryContent::Text {
            text: String::new(),
        }],
        phase: None,
        signature: None,
    }))
}

/// The entry of one finished block of `message`, as the bridge records it.
fn block_entry(
    message: &AssistantMessage,
    content_index: usize,
    freeform: &HashSet<String>,
) -> Option<NewEntry> {
    let block = message.content.get(content_index)?.clone();
    reply_entries(
        &AssistantMessage {
            content: vec![block],
            ..message.clone()
        },
        freeform,
    )
    .pop()
}

/// The stream events one contract event makes. Blocks arrive one at a time, so each block's
/// item is added, streamed and done before the next.
pub(crate) fn response_events(
    event: AssistantMessageEvent,
    freeform: &HashSet<String>,
) -> Vec<Result<ResponseEvent>> {
    match event {
        AssistantMessageEvent::Start { .. } => {
            vec![Ok(ResponseEvent::Created { response_id: None })]
        }
        AssistantMessageEvent::TextStart { .. } => {
            vec![Ok(ResponseEvent::OutputItemAdded(empty_assistant_text()))]
        }
        AssistantMessageEvent::TextDelta { delta, .. } => {
            vec![Ok(ResponseEvent::OutputTextDelta(delta))]
        }
        AssistantMessageEvent::ThinkingStart { .. } => {
            vec![Ok(ResponseEvent::OutputItemAdded(NewEntry::new(
                EntryBody::Thinking(ThinkingEntry {
                    text: String::new(),
                    signature: None,
                    redacted: false,
                }),
            )))]
        }
        AssistantMessageEvent::ThinkingDelta { delta, .. } => {
            vec![Ok(ResponseEvent::ReasoningSummaryDelta {
                delta,
                summary_index: 0,
            })]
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
        }
        | AssistantMessageEvent::ToolCallEnd {
            content_index,
            partial,
            ..
        } => block_entry(&partial, content_index, freeform)
            .map(|entry| Ok(ResponseEvent::OutputItemDone(entry)))
            .into_iter()
            .collect(),
        AssistantMessageEvent::ToolCallStart { .. }
        | AssistantMessageEvent::ToolCallDelta { .. } => Vec::new(),
        AssistantMessageEvent::Done { message, .. } => vec![Ok(ResponseEvent::Completed {
            response_id: message.response_id.clone().unwrap_or_default(),
            token_usage: Some(token_usage(&message.usage)),
            usage_metadata: None,
            end_turn: None,
        })],
        AssistantMessageEvent::Error { error, .. } => vec![Err(stream_error(&error))],
    }
}

/// Tool calls the model writes as text repaired, for a request with tools.
pub(crate) fn repair_plain_text_tool_calls(
    mut rx_contract: mpsc::Receiver<AssistantMessageEvent>,
    tool_names: &[String],
) -> mpsc::Receiver<AssistantMessageEvent> {
    if tool_names.is_empty() {
        return rx_contract;
    }
    let mut repair = PlainTextToolCallStream::new(
        ToolNames(tool_names.iter().cloned().collect()),
        Some(Box::new(|text: &str| {
            codex_chat_completions::reasoning_tags::code_regions(text)
                .into_iter()
                .map(|(start, end)| Span { start, end })
                .collect()
        })),
    );
    let (tx_contract, rx_repaired) = mpsc::channel(RESPONSE_STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = tx_contract.closed() => return,
                event = rx_contract.recv() => event,
            };
            let Some(event) = event else {
                break;
            };
            for event in repair.push(event) {
                if tx_contract.send(event).await.is_err() {
                    return;
                }
            }
        }
        for event in repair.finish() {
            if tx_contract.send(event).await.is_err() {
                return;
            }
        }
    });
    rx_repaired
}

/// JT's stream of an adapter's contract events. `freeform` names the tools whose calls carry
/// raw input.
pub(crate) fn response_stream(
    mut rx_contract: mpsc::Receiver<AssistantMessageEvent>,
    freeform: HashSet<String>,
    required_stop_reason: Option<StopReason>,
) -> ResponseStream {
    let (tx_event, rx_event) = mpsc::channel(RESPONSE_STREAM_CHANNEL_CAPACITY);
    let consumer_dropped = CancellationToken::new();
    let stop = consumer_dropped.clone();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = stop.cancelled() => return,
                event = rx_contract.recv() => event,
            };
            let Some(event) = event else {
                return;
            };
            if let AssistantMessageEvent::Done { message, .. } = &event
                && required_stop_reason.is_some_and(|required| message.stop_reason != required)
            {
                let _ = tx_event
                    .send(Err(CodexErr::Stream(format!(
                        "model stopped without a complete response ({:?})",
                        message.stop_reason
                    ))))
                    .await;
                return;
            }
            for event in response_events(event, &freeform) {
                if tx_event.send(event).await.is_err() {
                    return;
                }
            }
        }
    });
    ResponseStream {
        rx_event,
        consumer_dropped,
    }
}

#[cfg(test)]
#[path = "contract_stream_tests.rs"]
mod tests;
