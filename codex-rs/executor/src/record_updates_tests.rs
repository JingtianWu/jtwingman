use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::Strategy;
use crate::protocol::SessionId;

/// A chunk of the agent's message, under the message id the agent gave it, if any.
fn chunk(id: Option<&str>, text: &str) -> Value {
    let mut update = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text },
    });
    if let Some(id) = id {
        update["messageId"] = json!(id);
    }
    update
}

fn tool_call() -> Value {
    json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run tests", "status": "pending" })
}

/// The record's last message once the executor has reported `updates` in a turn.
fn last_message(updates: Vec<Value>) -> Option<String> {
    let mut record = DelegationRecord::new(
        "codex",
        PathBuf::from("/work"),
        "Fix the build".to_string(),
        Strategy::Execute,
    );
    let mut open = None;
    for update in updates {
        let notification = SessionNotification::from_json(SessionId::new("session"), update);
        note_update(&mut record, &mut open, &notification);
    }
    record.last_message
}

#[test]
fn a_new_message_replaces_the_last_one() {
    assert_eq!(
        vec![
            // After a tool call.
            last_message(vec![
                chunk(Some("a"), "Looking"),
                chunk(Some("a"), " at it."),
                tool_call(),
                chunk(None, "Done."),
            ]),
            // Under a new message id.
            last_message(vec![chunk(Some("a"), "x"), chunk(Some("b"), "y")]),
            // After a thought.
            last_message(vec![
                chunk(None, "Looking at it."),
                json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Hm." } }),
                chunk(None, "Done."),
            ]),
            // After a plan.
            last_message(vec![
                chunk(None, "Looking at it."),
                json!({ "sessionUpdate": "plan", "entries": [{ "content": "Fix it", "status": "in_progress" }] }),
                chunk(None, "Done."),
            ]),
        ],
        vec![
            Some("Done.".to_string()),
            Some("y".to_string()),
            Some("Done.".to_string()),
            Some("Done.".to_string()),
        ]
    );
}

#[test]
fn chunks_of_one_message_join_as_streamed() {
    let long = format!("{}{}", "x".repeat(1_500), "y".repeat(1_000));
    assert_eq!(
        vec![
            last_message(vec![chunk(None, "He"), chunk(None, "llo")]),
            // A message takes the id its first chunk with one gives.
            last_message(vec![
                chunk(None, "He"),
                chunk(Some("a"), "llo"),
                chunk(Some("a"), "!"),
            ]),
            // What a call produced leaves the message open.
            last_message(vec![
                chunk(Some("a"), "Look"),
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": [] }),
                chunk(Some("a"), "ing."),
            ]),
            // A long message keeps its end.
            last_message(vec![
                chunk(Some("a"), &long[..1_500]),
                chunk(Some("a"), &long[1_500..]),
            ]),
        ],
        vec![
            Some("Hello".to_string()),
            Some("Hello!".to_string()),
            Some("Looking.".to_string()),
            Some(long[500..].to_string()),
        ]
    );
}

#[test]
fn only_a_call_report_with_an_image_shows_a_screen() {
    let shows = |update: Value| shows_screen(&SessionUpdate::from_json(update));
    let report = |content: Value| {
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "look-1",
            "content": [{ "type": "content", "content": content }],
        })
    };

    assert!(shows(report(json!({
        "type": "image",
        "data": "AAAA",
        "mimeType": "image/png",
    }))));
    // A refused action's report says why, and shows no screen.
    assert!(!shows(report(json!({
        "type": "text",
        "text": "Refused.",
    }))));
    assert!(!shows(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "image", "data": "AAAA", "mimeType": "image/png" },
    })));
}
