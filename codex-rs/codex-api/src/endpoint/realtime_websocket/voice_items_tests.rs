use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::ProviderState;
use pretty_assertions::assert_eq;

use super::*;

fn entry(body: EntryBody) -> ConversationEntry {
    ConversationEntry {
        id: Some("msg_1".to_string()),
        origin: EntryOrigin {
            runtime: EntryRuntime::Voice,
            provider: "openai".to_string(),
            api: "openai-realtime".to_string(),
            model: "gpt-realtime".to_string(),
            base_url_hash: None,
            session_hash: None,
        },
        metadata: None,
        harness: None,
        body,
    }
}

fn text(text: &str) -> EntryContent {
    EntryContent::Text {
        text: text.to_string(),
    }
}

#[test]
fn user_messages_keep_text_and_images_and_drop_audio() {
    let items = entry_items(&entry(EntryBody::Message(MessageEntry {
        role: MessageRole::User,
        content: vec![
            text("look"),
            EntryContent::Image {
                url: "data:image/png;base64,aGk=".to_string(),
                detail: Some(ImageDetail::Original),
            },
            EntryContent::Audio {
                url: "data:audio/wav;base64,aGk=".to_string(),
            },
        ],
        phase: None,
        signature: None,
    })));

    assert_eq!(
        items,
        vec![json!({"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": "look"},
            {"type": "input_image", "image_url": "data:image/png;base64,aGk=", "detail": "high"},
        ]})]
    );
}

#[test]
fn text_fragments_become_one_part_and_context_is_a_system_message() {
    let assistant = entry_items(&entry(EntryBody::Message(MessageEntry {
        role: MessageRole::Assistant,
        content: vec![text("one"), text("two")],
        phase: None,
        signature: None,
    })));
    let context = entry_items(&entry(EntryBody::Context(ContextEntry {
        content: vec![text("rules")],
    })));
    let empty = entry_items(&entry(EntryBody::Message(MessageEntry {
        role: MessageRole::Assistant,
        content: vec![EntryContent::Image {
            url: "data:image/png;base64,aGk=".to_string(),
            detail: None,
        }],
        phase: None,
        signature: None,
    })));

    assert_eq!(
        assistant,
        vec![json!({"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": "one\n\ntwo"},
        ]})]
    );
    assert_eq!(
        context,
        vec![json!({"type": "message", "role": "system", "content": [
            {"type": "input_text", "text": "rules"},
        ]})]
    );
    assert_eq!(empty, Vec::<Value>::new());
}

#[test]
fn freeform_calls_carry_their_input_in_an_input_string() {
    let items = entry_items(&entry(EntryBody::ToolCall(ToolCallEntry {
        kind: ToolKind::Freeform,
        call_id: Some("call_1".to_string()),
        name: "apply_patch".to_string(),
        namespace: None,
        arguments: "*** Begin Patch".to_string(),
        encrypted_arguments: None,
        thought_signature: None,
    })));

    assert_eq!(
        items,
        vec![json!({
            "type": "function_call",
            "name": "apply_patch",
            "call_id": "call_1",
            "arguments": "{\"input\":\"*** Begin Patch\"}",
        })]
    );
}

/// Each image follows as a user message whose text part names it as its result's image.
#[test]
fn results_keep_their_call_and_send_images_as_user_messages() {
    let result = |call_id: Option<&str>| {
        entry_items(&entry(EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: call_id.map(str::to_string),
            name: None,
            namespace: None,
            output: ToolOutput::Blocks(vec![
                ToolOutputBlock::Text {
                    text: "listing".to_string(),
                },
                ToolOutputBlock::Image {
                    url: "data:image/png;base64,aGk=".to_string(),
                    detail: Some(ImageDetail::Low),
                },
                ToolOutputBlock::ProviderState(ProviderState {
                    kind: "encrypted_content".to_string(),
                    data: "sealed".to_string(),
                }),
            ]),
            success: Some(true),
        })))
    };
    let image = |label: &str| {
        json!({"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": label},
            {"type": "input_image", "image_url": "data:image/png;base64,aGk=", "detail": "low"},
        ]})
    };
    // The encrypted block is another model's state, which voice cannot read.
    let text = "listing";

    assert_eq!(
        result(Some("call_1")),
        vec![
            json!({"type": "function_call_output", "call_id": "call_1", "output": text}),
            image("Tool result image call_id=call_1"),
        ]
    );
    assert_eq!(
        result(None),
        vec![
            json!({"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": text},
            ]}),
            image("Tool result image"),
        ]
    );
}

#[test]
fn item_ids_fit_realtime_and_never_change() {
    let id = item_id("msg_0199e0a8-7a3c-7f10-9a9b-2b5d0c1e4f60", 1);

    assert_eq!(id.len(), 32);
    assert_eq!(id, item_id("msg_0199e0a8-7a3c-7f10-9a9b-2b5d0c1e4f60", 1));
    assert_ne!(id, item_id("msg_0199e0a8-7a3c-7f10-9a9b-2b5d0c1e4f60", 0));
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

#[test]
fn diff_keeps_the_longest_common_run_and_places_new_items_after_their_predecessor() {
    let diff = compute_diff(
        &ids(&["a", "b", "c", "d"]),
        &ids(&["a", "c", "x", "d", "y"]),
    );

    assert_eq!(diff.to_remove, ids(&["b"]));
    assert_eq!(
        diff.to_create,
        vec![
            (Some("c".to_string()), "x".to_string()),
            (Some("d".to_string()), "y".to_string()),
        ]
    );
    assert_eq!(
        diff.kept,
        vec![
            (None, "a".to_string()),
            (Some("a".to_string()), "c".to_string()),
            (Some("x".to_string()), "d".to_string()),
        ]
    );
}

#[test]
fn call_ids_over_32_characters_reach_realtime_shortened_alike_on_call_and_result() {
    let items = |call_id: &str| {
        let call = entry_items(&entry(EntryBody::ToolCall(ToolCallEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.to_string()),
            name: "background_work".to_string(),
            namespace: None,
            arguments: "{}".to_string(),
            encrypted_arguments: None,
            thought_signature: None,
        })));
        let result = entry_items(&entry(EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Text("news".to_string()),
            success: Some(true),
        })));
        (call[0]["call_id"].clone(), result[0]["call_id"].clone())
    };

    // The first 32 hex characters of the id's SHA-256.
    let shortened = json!("17c906109c30976cd09e6c5a274d47ac");
    assert_eq!(
        items("01a155bd-1eb6-7593-b157-e3f39cf4ac75"),
        (shortened.clone(), shortened)
    );
    let realtime = json!("call_kcD4mTHm5oWuFf9XRUs2BWzh");
    assert_eq!(
        items("call_kcD4mTHm5oWuFf9XRUs2BWzh"),
        (realtime.clone(), realtime)
    );
    let limit = "c".repeat(32);
    assert_eq!(items(&limit), (json!(limit), json!(limit)));
}
