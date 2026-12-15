use super::*;
use crate::test_support::assistant;
use crate::test_support::call;
use crate::test_support::text;
use crate::test_support::tool_result;
use crate::test_support::user;
use codex_anthropic::model_contract::ClaudeModelRef;
use codex_protocol::conversation::StopReason;
use pretty_assertions::assert_eq;
use serde_json::json;

fn sanitize(messages: &mut Vec<Message>) {
    let model_id = "claude-opus-4-8";
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: "anthropic",
        api: ANTHROPIC_MESSAGES_API,
        model_id,
        reasoning: true,
        disables_reasoning_effort: false,
        claude: ClaudeModelRef::new(model_id),
    });
    sanitize_history(
        messages,
        &policy,
        &HistoryContext {
            provider: "anthropic",
            api: ANTHROPIC_MESSAGES_API,
            tool_names: &["read".to_string()],
        },
    );
}

#[test]
fn malformed_ids_drop_the_whole_signed_turn_or_the_unsigned_call() {
    for id in ["", "  "] {
        for signed in [false, true] {
            let content = if signed {
                json!([
                    {"type": "thinking", "thinking": "checking", "thinkingSignature": "sig"},
                    call(id)
                ])
            } else {
                json!([call(id)])
            };
            let mut messages = vec![user("go"), assistant(content)];
            sanitize(&mut messages);
            assert_eq!(messages, vec![user("go")], "id={id:?}, signed={signed}");
        }
    }
}

#[test]
fn a_displaced_legacy_result_does_not_preserve_a_reused_signed_call() {
    let first = assistant(json!([call("toolu_shared")]));
    let first_result = tool_result("toolu_shared");
    let signed = assistant(json!([
        {"type": "thinking", "thinking": "checking", "thinkingSignature": "sig"},
        call("toolu_shared")
    ]));
    let mut messages = vec![
        user("go"),
        first.clone(),
        first_result.clone(),
        signed,
        user("interruption"),
        tool_result(""),
    ];
    sanitize(&mut messages);
    assert_eq!(
        messages,
        vec![user("go"), first, first_result, user("interruption")]
    );
}

#[test]
fn token_limited_reasoning_only_turns_are_not_replayed() {
    for redacted in [false, true] {
        let mut truncated = assistant(json!([
            {"type": "thinking", "thinking": "unfinished", "thinkingSignature": "partial", "redacted": redacted},
            text(" ")
        ]));
        if let Message::Assistant(message) = &mut truncated {
            message.stop_reason = StopReason::Length;
        }
        let mut messages = vec![user("go"), truncated];
        sanitize(&mut messages);
        assert_eq!(messages, vec![user("go")]);
    }
}

#[test]
fn a_signed_turn_with_a_missing_result_keeps_its_content_and_gets_jts_error() {
    let signed = assistant(json!([
        {"type": "thinking", "thinking": "checking", "thinkingSignature": "sig"},
        call("toolu_signed")
    ]));
    let mut messages = vec![user("go"), signed.clone()];
    sanitize(&mut messages);
    let Message::ToolResult(result) = &messages[2] else {
        panic!("missing result must be repaired");
    };
    let mut expected = tool_result("toolu_signed");
    if let Message::ToolResult(expected) = &mut expected {
        expected.is_error = true;
        expected.timestamp = result.timestamp;
        expected.content = serde_json::from_value(json!([text(
            "[JT] missing tool result in session history; inserted synthetic error result for transcript repair."
        )])).expect("text content");
    }
    assert_eq!(messages, vec![user("go"), signed, expected]);
}
