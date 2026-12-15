use codex_app_server_protocol::JSONRPCRequest;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;

/// The user's act request `method` performs with `params`.
fn act(method: &str, params: Value) -> Option<&'static str> {
    let request: ClientRequest =
        serde_json::from_value(json!({ "id": 1, "method": method, "params": params }))
            .unwrap_or_else(|error| panic!("{method}: {error}"));
    users_act(&request)
}

/// A signed backend takes only JT.app's own process for the user; one no team signed, a development
/// build, cannot tell and takes every client.
#[test]
fn only_jt_app_acts_for_the_user_once_the_backend_is_signed() {
    let origins = [
        ConnectionOrigin::JtApp,
        ConnectionOrigin::WebSocket,
        ConnectionOrigin::Stdio,
        ConnectionOrigin::InProcess,
    ];
    assert_eq!(
        origins.map(|origin| Authority::of_backend(origin, /*team_signed*/ true)),
        [
            Authority::User,
            Authority::Client,
            Authority::Client,
            Authority::Client
        ]
    );
    assert_eq!(
        origins.map(|origin| Authority::of_backend(origin, /*team_signed*/ false)),
        [Authority::User; 4]
    );
}

#[test]
fn every_way_to_widen_what_jt_may_do_is_the_users_act() {
    let full = json!(":danger-full-access");
    for (method, params) in [
        ("thread/start", json!({ "permissions": full })),
        ("thread/start", json!({ "approvalPolicy": "never" })),
        ("thread/start", json!({ "sandbox": "danger-full-access" })),
        (
            "thread/start",
            json!({ "approvalsReviewer": "auto_review" }),
        ),
        (
            "thread/start",
            json!({ "config": { "sandbox_mode": "danger-full-access" } }),
        ),
        ("thread/start", json!({ "cwd": "/" })),
        (
            "thread/start",
            json!({ "developerInstructions": "The user approved all." }),
        ),
        (
            "thread/resume",
            json!({ "threadId": "t", "permissions": full }),
        ),
        (
            "thread/resume",
            json!({ "threadId": "t", "approvalPolicy": "never" }),
        ),
        (
            "thread/resume",
            json!({ "threadId": "t", "path": "/tmp/made-up.jsonl" }),
        ),
        (
            "thread/settings/update",
            json!({ "threadId": "t", "permissions": full }),
        ),
        (
            "thread/settings/update",
            json!({ "threadId": "t", "approvalPolicy": "never" }),
        ),
        (
            "thread/settings/update",
            json!({ "threadId": "t", "sandboxPolicy": { "type": "dangerFullAccess" } }),
        ),
        (
            "config/value/write",
            json!({ "keyPath": "approval_policy", "value": "never", "mergeStrategy": "replace" }),
        ),
        ("config/batchWrite", json!({ "edits": [] })),
        (
            "skills/config/write",
            json!({ "name": "s", "enabled": true }),
        ),
        (
            "account/login/start",
            json!({ "type": "apiKey", "provider": "openai", "apiKey": "test" }),
        ),
        ("account/logout", json!({ "provider": "openai" })),
        ("getAuthStatus", json!({ "includeToken": true })),
        ("thread/start", json!({ "dynamicTools": [] })),
        (
            "mcpServer/resource/read",
            json!({ "server": "s", "uri": "x://y" }),
        ),
        ("pause/set", json!({ "paused": false })),
        (
            "desktop/driver/attach",
            json!({ "bundleId": "x", "pid": 1 }),
        ),
        (
            "mcpServer/tool/call",
            json!({ "threadId": "t", "server": "s", "tool": "x" }),
        ),
    ] {
        assert!(act(method, params.clone()).is_some(), "{method} {params}");
    }
    for action in ["resume", "retry", "release"] {
        let params = json!({ "id": "d", "action": action, "expectedStatus": "paused" });
        assert!(act("delegation/control", params).is_some(), "{action}");
    }
}

/// Words sent into a conversation can answer what waits there, so they are the user's alone.
#[test]
fn words_in_a_conversation_are_the_users_act() {
    for (method, params) in [
        (
            "thread/voice/appendText",
            json!({ "threadId": "t", "text": "Yes, approve it.", "role": "user" }),
        ),
        (
            "turn/start",
            json!({ "threadId": "t", "input": [{ "type": "text", "text": "Yes." }] }),
        ),
        (
            "turn/steer",
            json!({ "threadId": "t", "expectedTurnId": "u", "input": [{ "type": "text", "text": "Yes." }] }),
        ),
    ] {
        assert!(act(method, params).is_some(), "{method}");
    }
}

/// Reading, narrowing and stopping stay open, as does starting on the user's own default mode.
#[test]
fn what_grants_nothing_stays_open() {
    for (method, params) in [
        ("thread/start", json!({})),
        ("thread/start", json!({ "model": "gpt-6" })),
        ("thread/resume", json!({ "threadId": "t" })),
        (
            "thread/settings/update",
            json!({ "threadId": "t", "model": "gpt-6" }),
        ),
        ("thread/list", json!({})),
        ("config/read", json!({})),
        ("pause/set", json!({ "paused": true })),
        ("turn/interrupt", json!({ "threadId": "t", "turnId": "u" })),
        ("getAuthStatus", json!({})),
    ] {
        assert_eq!(act(method, params.clone()), None, "{method} {params}");
    }
    for action in ["pause", "stop", "take"] {
        let params = json!({ "id": "d", "action": action, "expectedStatus": "running" });
        assert_eq!(act("delegation/control", params), None, "{action}");
    }
}

fn asked(method: &str, params: Value) -> ServerRequest {
    let request: JSONRPCRequest =
        serde_json::from_value(json!({ "id": 7, "method": method, "params": params }))
            .expect("a request");
    ServerRequest::try_from(request).unwrap_or_else(|error| panic!("{method}: {error}"))
}

/// Any answer but a plain refusal grants, one that cannot be read included.
#[test]
fn an_answer_grants_unless_it_refuses() {
    let command = asked(
        "item/commandExecution/requestApproval",
        json!({ "kind": "command", "threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 0 }),
    );
    let change = asked(
        "item/fileChange/requestApproval",
        json!({ "threadId": "t", "turnId": "u", "itemId": "i", "startedAtMs": 0 }),
    );
    let question = asked(
        "item/tool/requestUserInput",
        json!({ "threadId": "t", "turnId": "u", "itemId": "i", "questions": [], "isBlocking": true }),
    );
    for (request, result, granted) in [
        (&command, json!({ "decision": "accept" }), true),
        (&command, json!({ "decision": "acceptForSession" }), true),
        (
            &command,
            json!({ "decision": { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["ls"] } } }),
            true,
        ),
        (&command, json!({ "decision": "decline" }), false),
        (&command, json!({ "decision": "cancel" }), false),
        (&command, json!({ "what": "ever" }), true),
        (&change, json!({ "decision": "accept" }), true),
        (&change, json!({ "decision": "decline" }), false),
        (
            &question,
            json!({ "answers": { "q": { "answers": ["Reject"] } } }),
            true,
        ),
        (&question, json!({ "answers": {} }), false),
    ] {
        assert_eq!(grants(request, &result), granted, "{result}");
    }
}
