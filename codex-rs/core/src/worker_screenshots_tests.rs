use codex_history::entry::EntryOrigin;
use codex_protocol::tool_call::ToolKind;
use codex_protocol::tool_call::ToolResultEntry;
use pretty_assertions::assert_eq;

use super::*;

fn result(blocks: Vec<ToolOutputBlock>) -> ConversationEntry {
    ConversationEntry {
        id: None,
        origin: EntryOrigin::unrecorded_voice(),
        metadata: None,
        harness: None,
        body: EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some("call".to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Blocks(blocks),
            success: Some(true),
        }),
    }
}

fn image(n: u8) -> ToolOutputBlock {
    ToolOutputBlock::Image {
        url: format!("data:image/png;base64,{n}"),
        detail: None,
    }
}

fn text(text: &str) -> ToolOutputBlock {
    ToolOutputBlock::Text {
        text: text.to_string(),
    }
}

#[test]
fn only_the_latest_three_screenshots_are_sent() {
    let mut entries = vec![
        result(vec![text("state 1"), image(1)]),
        result(vec![text("state 2"), image(2), image(3)]),
        result(vec![text("clicked")]),
        result(vec![text("state 3"), image(4)]),
        result(vec![image(5)]),
    ];
    keep_latest(&mut entries);
    let left_out = text(LEFT_OUT);
    assert_eq!(
        entries,
        vec![
            result(vec![text("state 1"), left_out.clone()]),
            result(vec![text("state 2"), left_out, image(3)]),
            result(vec![text("clicked")]),
            result(vec![text("state 3"), image(4)]),
            result(vec![image(5)]),
        ]
    );
}
