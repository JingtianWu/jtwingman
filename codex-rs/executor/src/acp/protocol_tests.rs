use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn updates_are_read_by_kind_and_kept_when_unknown() {
    let read = |value: Value| SessionUpdate::from_json(value);
    assert_eq!(
        vec![
            read(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Hi" } })
            ),
            read(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "image", "data": "AA", "mimeType": "image/png" } })
            ),
            read(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run tests", "status": "pending", "kind": "execute" })
            ),
            read(
                json!({ "sessionUpdate": "plan", "entries": [{ "content": "Step", "status": "pending", "priority": "high" }] })
            ),
            read(
                json!({ "sessionUpdate": "session_info_update", "title": "Work", "_meta": { "goal": null } })
            ),
            read(json!({ "sessionUpdate": "usage_update", "used": 1 })),
        ],
        vec![
            SessionUpdate::AgentMessage(Some("Hi".to_string())),
            SessionUpdate::AgentMessage(None),
            SessionUpdate::ToolCall(ToolCallInfo {
                tool_call_id: "t1".to_string(),
                title: Some("Run tests".to_string()),
                status: Some("pending".to_string()),
                kind: Some("execute".to_string()),
                raw_input: None,
                content: Vec::new(),
            }),
            SessionUpdate::Plan(vec![PlanEntry {
                content: "Step".to_string(),
                status: Some("pending".to_string()),
            }]),
            SessionUpdate::SessionInfo {
                title: Some("Work".to_string()),
                meta: json!({ "goal": null }).as_object().cloned(),
            },
            SessionUpdate::Other {
                kind: "usage_update".to_string(),
                raw: json!({ "sessionUpdate": "usage_update", "used": 1 }),
            },
        ]
    );
}

#[test]
fn a_message_chunk_keeps_its_message_id() {
    let read = |update: Value| SessionNotification::from_json(SessionId::new("session"), update);
    let said = |message_id: Option<&str>| SessionNotification {
        session_id: SessionId::new("session"),
        update: SessionUpdate::AgentMessage(Some("Hi".to_string())),
        message_id: message_id.map(str::to_string),
    };
    assert_eq!(
        (
            read(
                json!({ "sessionUpdate": "agent_message_chunk", "messageId": "msg_1", "content": { "type": "text", "text": "Hi" } })
            ),
            read(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Hi" } })
            ),
        ),
        (said(Some("msg_1")), said(None))
    );
}

#[test]
fn messages_have_the_protocols_shape() {
    assert_eq!(
        (
            serde_json::to_value(RequestPermissionResponse::selected("allow")).ok(),
            serde_json::to_value(RequestPermissionResponse::cancelled()).ok(),
            serde_json::to_value(vec![
                ContentBlock::text("Do it"),
                ContentBlock::ResourceLink {
                    name: "a.md".to_string(),
                    uri: "file:///a.md".to_string(),
                },
            ])
            .ok(),
            serde_json::from_value::<PromptResponse>(json!({ "stopReason": "something_new" })).ok(),
        ),
        (
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })),
            Some(json!({ "outcome": { "outcome": "cancelled" } })),
            Some(json!([
                { "type": "text", "text": "Do it" },
                { "type": "resource_link", "name": "a.md", "uri": "file:///a.md" },
            ])),
            Some(PromptResponse {
                stop_reason: StopReason::Other
            }),
        )
    );
}
