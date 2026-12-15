//! Replies and tool names for the crate's tests.

use std::collections::HashSet;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::Usage;

use crate::Span;
use crate::ToolNames;

pub(crate) fn text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

pub(crate) fn thinking(text: &str) -> AssistantBlock {
    AssistantBlock::Thinking(ThinkingContent {
        thinking: text.to_string(),
        thinking_signature: None,
        redacted: None,
    })
}

pub(crate) fn message(content: Vec<AssistantBlock>) -> AssistantMessage {
    AssistantMessage {
        content,
        api: "openai-completions".to_string(),
        provider: "lmstudio".to_string(),
        model: "local".to_string(),
        response_model: None,
        response_id: None,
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

pub(crate) fn names(names: &[&str]) -> ToolNames {
    ToolNames(
        names
            .iter()
            .map(ToString::to_string)
            .collect::<HashSet<_>>(),
    )
}

/// Triple-backtick fences, enough for these tests.
pub(crate) fn fences(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut open = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("```") {
            match open.take() {
                None => open = Some(offset),
                Some(start) => spans.push(Span {
                    start,
                    end: offset + line.len(),
                }),
            }
        }
        offset += line.len();
    }
    if let Some(start) = open {
        spans.push(Span {
            start,
            end: text.len(),
        });
    }
    spans
}
