use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use pretty_assertions::assert_eq;

use super::*;
use crate::test_support::fences;
use crate::test_support::message;
use crate::test_support::names;

enum Block<'a> {
    Text(&'a [&'a str]),
    Thinking(&'a str),
}

/// A reply's events as JT's reducers send them: each block started, streamed and ended in
/// turn, then the end.
fn reply_events(blocks: &[Block<'_>]) -> (Vec<AssistantMessageEvent>, AssistantMessage) {
    let mut partial = message(Vec::new());
    let mut events = vec![AssistantMessageEvent::Start {
        partial: partial.clone(),
    }];
    for (content_index, block) in blocks.iter().enumerate() {
        match block {
            Block::Text(chunks) => {
                partial.content.push(AssistantBlock::Text(TextContent {
                    text: String::new(),
                    text_signature: None,
                }));
                events.push(AssistantMessageEvent::TextStart {
                    content_index,
                    partial: partial.clone(),
                });
                for chunk in *chunks {
                    if let Some(AssistantBlock::Text(text)) = partial.content.last_mut() {
                        text.text.push_str(chunk);
                    }
                    events.push(AssistantMessageEvent::TextDelta {
                        content_index,
                        delta: chunk.to_string(),
                        partial: None,
                    });
                }
                events.push(AssistantMessageEvent::TextEnd {
                    content_index,
                    content: chunks.concat(),
                    partial: partial.clone(),
                });
            }
            Block::Thinking(thinking) => {
                partial
                    .content
                    .push(AssistantBlock::Thinking(ThinkingContent {
                        thinking: thinking.to_string(),
                        thinking_signature: None,
                        redacted: None,
                    }));
                events.push(AssistantMessageEvent::ThinkingStart {
                    content_index,
                    partial: partial.clone(),
                });
                events.push(AssistantMessageEvent::ThinkingDelta {
                    content_index,
                    delta: thinking.to_string(),
                    partial: None,
                });
                events.push(AssistantMessageEvent::ThinkingEnd {
                    content_index,
                    content: thinking.to_string(),
                    partial: partial.clone(),
                });
            }
        }
    }
    (events, partial)
}

fn done(blocks: &[Block<'_>], reason: DoneReason) -> Vec<AssistantMessageEvent> {
    let (mut events, mut message) = reply_events(blocks);
    message.stop_reason = match reason {
        DoneReason::Stop => StopReason::Stop,
        DoneReason::Length => StopReason::Length,
        DoneReason::ToolUse => StopReason::ToolUse,
    };
    events.push(AssistantMessageEvent::Done { reason, message });
    events
}

fn repair(events: Vec<AssistantMessageEvent>) -> Vec<AssistantMessageEvent> {
    let mut stream =
        PlainTextToolCallStream::new(names(&["read", "write_file"]), Some(Box::new(fences)));
    let mut out: Vec<AssistantMessageEvent> = events
        .into_iter()
        .flat_map(|event| stream.push(event))
        .collect();
    out.extend(stream.finish());
    out
}

fn block_text(block: Option<&AssistantBlock>) -> String {
    match block {
        Some(AssistantBlock::Text(text)) => format!("text {:?}", text.text),
        Some(AssistantBlock::Thinking(thinking)) => format!("thinking {:?}", thinking.thinking),
        Some(AssistantBlock::ToolCall(call)) => format!(
            "call {} {}",
            call.name,
            serde_json::Value::Object(call.arguments.clone())
        ),
        None => "missing".to_string(),
    }
}

/// What JT does with the events: the text it streams, the entries it records at each block's
/// end from that event's partial, and how the reply ended.
fn seen(events: &[AssistantMessageEvent]) -> (String, Vec<String>, String) {
    let mut streamed = String::new();
    let mut recorded = Vec::new();
    let mut ended = String::new();
    let mut open_items = 0;
    for event in events {
        match event {
            AssistantMessageEvent::TextStart { .. } => open_items += 1,
            AssistantMessageEvent::TextDelta { delta, .. } => streamed.push_str(delta),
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
            } => {
                if matches!(event, AssistantMessageEvent::TextEnd { .. }) {
                    open_items -= 1;
                }
                recorded.push(block_text(partial.content.get(*content_index)));
            }
            AssistantMessageEvent::Done { reason, message } => {
                ended = format!("{reason:?} {:?}", message.stop_reason);
            }
            AssistantMessageEvent::Error { .. } => ended = "error".to_string(),
            _ => {}
        }
    }
    assert_eq!(
        open_items, 0,
        "every text block started is ended: {events:#?}"
    );
    (streamed, recorded, ended)
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

#[test]
fn a_reply_without_calls_passes_unchanged() {
    let events = done(
        &[
            Block::Thinking("plan"),
            Block::Text(&["Here is [x] and ", "[y].\n", "Done"]),
        ],
        DoneReason::Stop,
    );
    assert_eq!(repair(events.clone()), events);
}

#[test]
fn a_reply_of_only_a_call_becomes_the_call() {
    let events = done(
        &[
            Block::Thinking("look"),
            Block::Text(&["\n", "[tool:re", "ad]{\"path\":", "\"a.txt\"}"]),
        ],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)),
        (
            String::new(),
            strings(&["thinking \"look\"", "call read {\"path\":\"a.txt\"}"]),
            "ToolUse ToolUse".to_string()
        )
    );
}

#[test]
fn every_form_is_promoted() {
    for chunks in [
        &["[read]\n{\"path\":\"a\"}\n[/read]"][..],
        &["<|channel|>commentary to=read code<|message|>{\"path\":\"a\"}<|call|>"],
        &["<function=read>\n<parameter=path>\na\n</parameter>\n</function>"],
        &["[tool:read]{\"path\":\"a\"}[END_TOOL_REQUEST]"],
    ] {
        assert_eq!(
            seen(&repair(done(&[Block::Text(chunks)], DoneReason::Stop))).1,
            strings(&["call read {\"path\":\"a\"}"]),
            "{chunks:?}"
        );
    }
}

#[test]
fn a_call_before_visible_text_is_removed_and_the_text_shown() {
    let events = done(
        &[Block::Text(&[
            "[tool:read]{\"path\":\"a\"}\n",
            "The file says hi.",
        ])],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)),
        (
            "The file says hi.".to_string(),
            strings(&["text \"The file says hi.\""]),
            "Stop Stop".to_string()
        )
    );
}

#[test]
fn calls_separated_by_prose_in_one_delta_are_all_held_or_removed() {
    for chunks in [
        &["[tool:read]{}\nVisible\n[tool:read]{}"][..],
        &["[tool:read]{}\nVisible\n[tool:re", "ad]{}"],
    ] {
        assert_eq!(
            seen(&repair(done(&[Block::Text(chunks)], DoneReason::Stop))),
            (
                "Visible\n".to_string(),
                strings(&["text \"Visible\\n\""]),
                "Stop Stop".to_string(),
            ),
            "{chunks:?}",
        );
    }
}

#[test]
fn a_call_after_visible_text_is_held_and_removed() {
    let events = done(
        &[Block::Text(&[
            "Let me look.\n",
            "[tool:read]{\"path\":\"a\"}",
        ])],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)),
        (
            "Let me look.\n".to_string(),
            strings(&["text \"Let me look.\\n\""]),
            "Stop Stop".to_string()
        )
    );
}

#[test]
fn a_call_in_its_own_block_after_visible_text_is_not_run() {
    let events = done(
        &[
            Block::Text(&["Checking."]),
            Block::Thinking("then"),
            Block::Text(&["[tool:read]{\"path\":\"a\"}"]),
        ],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)),
        (
            "Checking.".to_string(),
            strings(&["text \"Checking.\"", "thinking \"then\""]),
            "Stop Stop".to_string()
        )
    );
}

#[test]
fn text_that_only_looks_like_a_call_is_sent_as_it_came() {
    let events = done(
        &[Block::Text(&[
            "Intro\n[",
            "x] marks\n",
            "[re",
            "ading list]\n  ",
        ])],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)),
        (
            "Intro\n[x] marks\n[reading list]\n  ".to_string(),
            strings(&["text \"Intro\\n[x] marks\\n[reading list]\\n  \""]),
            "Stop Stop".to_string()
        )
    );
}

#[test]
fn a_call_in_code_or_to_an_unknown_tool_stays_text() {
    for chunks in [
        &["```\n", "[tool:read]{\"path\":\"a\"}\n", "```\n"][..],
        &["[tool:delete]{\"path\":\"a\"}"],
    ] {
        let events = done(&[Block::Text(chunks)], DoneReason::Stop);
        assert_eq!(repair(events.clone()), events, "{chunks:?}");
    }
}

#[test]
fn a_cut_off_call_is_removed_not_run() {
    for (chunks, reason) in [
        (&["[tool:read]{\"path\":\"a\"}"][..], DoneReason::Length),
        (&["[tool:read]{\"path\":"], DoneReason::Stop),
    ] {
        assert_eq!(
            seen(&repair(done(&[Block::Text(chunks)], reason))),
            (
                String::new(),
                Vec::new(),
                format!(
                    "{reason:?} {:?}",
                    match reason {
                        DoneReason::Length => StopReason::Length,
                        _ => StopReason::Stop,
                    }
                )
            ),
            "{chunks:?}"
        );
    }
}

#[test]
fn an_error_drops_a_known_call_and_keeps_other_text() {
    let (mut events, mut partial) = reply_events(&[Block::Text(&["[tool:read]{\"path\":\"a\"}"])]);
    events.pop();
    partial.stop_reason = StopReason::Error;
    events.push(AssistantMessageEvent::Error {
        reason: ErrorReason::Error,
        error: partial,
    });
    assert_eq!(
        seen(&repair(events)),
        (String::new(), Vec::new(), "error".to_string())
    );
}

#[test]
fn two_calls_in_a_row_are_both_promoted() {
    let events = done(
        &[Block::Text(&[
            "[tool:read]{\"path\":\"a\"}\n",
            "[tool:write_file]{\"path\":\"b\"}\n",
        ])],
        DoneReason::Stop,
    );
    assert_eq!(
        seen(&repair(events)).1,
        strings(&[
            "call read {\"path\":\"a\"}",
            "call write_file {\"path\":\"b\"}"
        ])
    );
}

#[test]
fn a_fence_protects_a_call_in_a_later_delta_or_block() {
    for blocks in [
        vec![Block::Text(&[
            "```text\n",
            "[tool:read]{\"path\":\"a\"}\n",
            "```",
        ])],
        vec![
            Block::Text(&["```text\n"]),
            Block::Thinking("aside"),
            Block::Text(&["[tool:read]{\"path\":\"a\"}\n"]),
        ],
    ] {
        let events = done(&blocks, DoneReason::Stop);
        assert_eq!(repair(events.clone()), events);
    }
}

/// Inline code defeats the fence fast path, so the full Markdown parse decides.
#[test]
fn inline_code_falls_back_to_the_full_parse() {
    let events = done(
        &[Block::Text(&[
            "See `x`\n",
            "[tool:read]{\"path\":\"a\"}\n",
            "done",
        ])],
        DoneReason::Stop,
    );
    assert_eq!(seen(&repair(events)).0, "See `x`\ndone");
}

#[test]
fn an_open_fence_ends_with_its_reply() {
    let mut stream = PlainTextToolCallStream::new(names(&["read"]), Some(Box::new(fences)));
    let first = done(&[Block::Text(&["```\nopen fence"])], DoneReason::Stop);
    let second = done(
        &[Block::Text(&["[tool:read]{\"path\":\"a\"}"])],
        DoneReason::Stop,
    );
    let first_out: Vec<_> = first
        .iter()
        .cloned()
        .flat_map(|event| stream.push(event))
        .collect();
    let second_out: Vec<_> = second
        .into_iter()
        .flat_map(|event| stream.push(event))
        .collect();
    assert_eq!(
        (first_out, seen(&second_out).1),
        (first, strings(&["call read {\"path\":\"a\"}"]))
    );
}

#[test]
fn a_bare_prefix_at_the_end_is_sent() {
    for word in ["analysis", "comment", "[", "<"] {
        let events = done(&[Block::Text(&["Hi\n", word])], DoneReason::Stop);
        assert_eq!(
            seen(&repair(events)).1,
            vec![format!("text {:?}", format!("Hi\n{word}"))]
        );
    }
}
