use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::StopReason;
use pretty_assertions::assert_eq;

use super::*;
use crate::Normalization;
use crate::normalize_terminal_message;
use crate::test_support::fences;
use crate::test_support::message;
use crate::test_support::names;
use crate::test_support::text;
use crate::test_support::thinking;

fn texts(message: &AssistantMessage) -> Vec<String> {
    message
        .content
        .iter()
        .map(|block| match block {
            AssistantBlock::Text(text) => format!("text {}", text.text),
            AssistantBlock::Thinking(thinking) => format!("thinking {}", thinking.thinking),
            AssistantBlock::ToolCall(call) => format!(
                "call {} {}",
                call.name,
                serde_json::Value::Object(call.arguments.clone())
            ),
        })
        .collect()
}

fn normalize(
    reply: &AssistantMessage,
    allow_promotion: bool,
) -> Option<(&'static str, Vec<String>)> {
    normalize_terminal_message(
        reply,
        allow_promotion,
        &names(&["read"]),
        Some(&fences),
        false,
    )
    .map(|normalization| match normalization {
        Normalization::Promoted(projection) => ("promoted", texts(&projection.message)),
        Normalization::Scrubbed(projection) => ("scrubbed", texts(&projection.message)),
    })
}

#[test]
fn a_reply_of_only_calls_is_promoted_around_its_reasoning() {
    let reply = message(vec![
        thinking("look"),
        text("[tool:read]{\"path\":\"a\"}\n[read]\n{\"path\":\"b\"}[/read]"),
    ]);
    let Some(Normalization::Promoted(projection)) =
        normalize_terminal_message(&reply, true, &names(&["read"]), None, false)
    else {
        panic!("not promoted");
    };
    assert_eq!(
        (
            texts(&projection.message),
            projection.message.stop_reason,
            projection.source_to_projected.get(&0).copied(),
        ),
        (
            vec![
                "thinking look".to_string(),
                "call read {\"path\":\"a\"}".to_string(),
                "call read {\"path\":\"b\"}".to_string(),
            ],
            StopReason::ToolUse,
            Some(0),
        )
    );
    let AssistantBlock::ToolCall(call) = &projection.message.content[1] else {
        panic!("not a call");
    };
    assert_eq!((call.id.len(), call.id.starts_with("call_")), (29, true));
}

#[test]
fn calls_mixed_into_text_are_scrubbed_and_never_promoted() {
    let reply = message(vec![text(
        "Let me look.\n[tool:read]{\"path\":\"a\"}\nDone looking.",
    )]);
    assert_eq!(
        normalize(&reply, true),
        Some((
            "scrubbed",
            vec!["text Let me look.\nDone looking.".to_string()]
        ))
    );
}

#[test]
fn a_call_in_a_code_fence_stays_text() {
    let reply = message(vec![text("```\n[tool:read]{\"path\":\"a\"}\n```\n")]);
    assert_eq!(normalize(&reply, true), None);
}

#[test]
fn an_unknown_tool_or_a_cut_off_reply_is_not_promoted() {
    let unknown = message(vec![text("[tool:write]{\"path\":\"a\"}")]);
    let known = message(vec![text("[tool:read]{\"path\":\"a\"}")]);
    assert_eq!(
        (normalize(&unknown, true), normalize(&known, false)),
        (None, None)
    );
}

#[test]
fn an_oversized_call_is_scrubbed_even_alone() {
    let reply = message(vec![text(&format!(
        "[tool:read]{{\"path\":\"{}\"}}",
        "x".repeat(MAX_PAYLOAD_BYTES)
    ))]);
    assert_eq!(normalize(&reply, true), Some(("scrubbed", Vec::new())));
}

#[test]
fn a_reply_with_a_native_call_is_left_alone() {
    let mut reply = message(vec![text("[tool:read]{\"path\":\"a\"}")]);
    let Some(Normalization::Promoted(promoted)) =
        normalize_terminal_message(&reply, true, &names(&["read"]), None, false)
    else {
        panic!("not promoted");
    };
    reply.content.push(promoted.message.content[0].clone());
    assert_eq!(normalize(&reply, true), None);
}

#[test]
fn scrubbing_keeps_where_each_block_went() {
    let reply = message(vec![
        text("[tool:read]{\"path\":\"a\"}\n"),
        thinking("then"),
        text("Visible."),
    ]);
    let projection = project_scrubbed_plain_text_tool_call_message(
        &reply,
        &names(&["read"]),
        None,
        ScrubOptions::default(),
    )
    .expect("scrubbed");
    assert_eq!(
        (
            texts(&projection.message),
            projection
                .source_to_projected
                .into_iter()
                .collect::<Vec<_>>()
        ),
        (
            vec!["thinking then".to_string(), "text Visible.".to_string()],
            vec![(1, 0), (2, 1)]
        )
    );
}
