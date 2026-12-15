use super::ToolResult;
use super::ToolResults;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolResultEntry;
use pretty_assertions::assert_eq;

fn result(call_id: &str, epoch: u64) -> ToolResult {
    ToolResult {
        items: vec![ConversationEntry {
            id: None,
            origin: EntryOrigin {
                runtime: EntryRuntime::Voice,
                provider: String::new(),
                api: String::new(),
                model: String::new(),
                base_url_hash: None,
                session_hash: None,
            },
            metadata: None,
            harness: None,
            body: EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some(call_id.to_string()),
                name: None,
                namespace: None,
                output: ToolOutput::Text("done".to_string()),
                success: None,
            }),
        }],
        tools: Vec::new(),
        instructions: String::new(),
        epoch,
        reply: codex_voice::ToolReply::Later,
        notes: Vec::new(),
    }
}

#[test]
fn a_call_received_before_a_stop_keeps_its_epoch_when_dispatched_after_it() {
    let mut tools = ToolResults::default();
    tools.call_received("call_1");
    let before = tools.epoch();
    tools.end_epoch();

    let epoch = tools.dispatch_epoch("call_1");

    assert_eq!(epoch, before);
    assert!(!tools.call_finished(&result("call_1", epoch)));
    assert!(!tools.running());
}

#[test]
fn a_call_received_after_a_stop_belongs_to_the_new_epoch() {
    let mut tools = ToolResults::default();
    tools.end_epoch();
    tools.call_received("call_2");

    let epoch = tools.dispatch_epoch("call_2");

    assert_eq!(epoch, tools.epoch());
    assert!(tools.running());
    assert!(tools.call_finished(&result("call_2", epoch)));
    assert!(!tools.running());
}
