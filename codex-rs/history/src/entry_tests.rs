use pretty_assertions::assert_eq;

use super::*;

/// One saved entry per body kind (every arm of `body_kind`), in format version 2.
/// The old provider message is now read and rewritten as a neutral message.
const SAMPLES_V2: &[(&str, &str)] = &[
    (
        "agent_message",
        include_str!("../tests/samples/v2/agent_message.json"),
    ),
    (
        "compaction",
        include_str!("../tests/samples/v2/compaction.json"),
    ),
    (
        "configuration",
        include_str!("../tests/samples/v2/configuration.json"),
    ),
    ("context", include_str!("../tests/samples/v2/context.json")),
    (
        "hosted_tool",
        include_str!("../tests/samples/v2/hosted_tool.json"),
    ),
    ("message", include_str!("../tests/samples/v2/message.json")),
    (
        "provider",
        include_str!("../tests/samples/v2/provider.json"),
    ),
    (
        "thinking",
        include_str!("../tests/samples/v2/thinking.json"),
    ),
    (
        "tool_call",
        include_str!("../tests/samples/v2/tool_call.json"),
    ),
    (
        "tool_result",
        include_str!("../tests/samples/v2/tool_result.json"),
    ),
];

/// The same entries in format version 1, which Step 9's migration rewrites. Its tool call is a
/// local shell call, a kind JT never offered and no longer reads.
fn body_kind(body: &EntryBody) -> &'static str {
    match body {
        EntryBody::Message(_) => "message",
        EntryBody::Context(_) => "context",
        EntryBody::Thinking(_) => "thinking",
        EntryBody::ToolCall(_) => "tool_call",
        EntryBody::ToolResult(_) => "tool_result",
        EntryBody::AgentMessage(_) => "agent_message",
        EntryBody::HostedTool(_) => "hosted_tool",
        EntryBody::Compaction(_) => "compaction",
        EntryBody::Configuration(_) => "configuration",
        EntryBody::Provider(_) => "provider",
    }
}

/// Saved entries of kinds JT no longer stores: the tool set change and the compaction trigger
/// were Responses request items. Saved conversations from before are test data.
const RETIRED_SAMPLES: &[(&str, &str)] = &[
    (
        "v2 compaction_trigger",
        include_str!("../tests/samples/v2/compaction_trigger.json"),
    ),
    (
        "v2 tool_set_change",
        include_str!("../tests/samples/v2/tool_set_change.json"),
    ),
];

#[test]
fn retired_kinds_are_no_longer_read() {
    for (kind, sample) in RETIRED_SAMPLES {
        assert!(
            serde_json::from_str::<ConversationEntry>(sample).is_err(),
            "{kind}"
        );
    }
}

#[test]
fn v2_samples_preserve_content_when_read_and_rewritten() {
    for (kind, sample) in SAMPLES_V2 {
        let entry: ConversationEntry =
            serde_json::from_str(sample).unwrap_or_else(|error| panic!("{kind}: {error}"));
        let saved: serde_json::Value = serde_json::from_str(sample).expect("parse sample");
        assert_eq!(body_kind(&entry.body), *kind);
        let written = serde_json::to_value(&entry).expect("serialize entry");
        assert_eq!(written, saved, "{kind}");
    }
}

#[test]
fn write_only_metadata_is_not_read_back() {
    let entry = ConversationEntry {
        id: None,
        origin: EntryOrigin {
            runtime: EntryRuntime::Voice,
            provider: "openai".to_string(),
            api: "openai-realtime".to_string(),
            model: "gpt-realtime".to_string(),
            base_url_hash: None,
            session_hash: None,
        },
        metadata: Some(ItemMetadata {
            turn_id: Some("turn_1".to_string()),
            cell_id: Some("cell_1".to_string()),
            tool_calls_complete: Some(true),
            ..ItemMetadata::default()
        }),
        harness: None,
        body: EntryBody::Configuration(ConfigurationEntry {
            reasoning_effort: ReasoningEffort::High,
        }),
    };

    let written = serde_json::to_value(&entry).expect("serialize entry");
    assert_eq!(written["metadata"]["cell_id"], "cell_1");
    let read: ConversationEntry = serde_json::from_value(written).expect("read entry");

    assert_eq!(
        read.metadata,
        Some(ItemMetadata {
            turn_id: Some("turn_1".to_string()),
            ..ItemMetadata::default()
        })
    );
}

/// State replays only within one provider, API, model, endpoint and session.
#[test]
fn provider_state_replays_only_within_its_context() {
    let origin = EntryOrigin {
        runtime: EntryRuntime::Reasoning,
        provider: "openai".to_string(),
        api: "openai-responses".to_string(),
        model: "gpt-6-astra".to_string(),
        base_url_hash: Some("endpoint".to_string()),
        session_hash: Some("session".to_string()),
    };
    let readers = [
        ("itself", origin.clone(), true),
        (
            "voice",
            EntryOrigin {
                runtime: EntryRuntime::Voice,
                ..origin.clone()
            },
            true,
        ),
        (
            "another provider",
            EntryOrigin {
                provider: "other".to_string(),
                ..origin.clone()
            },
            false,
        ),
        (
            "another api",
            EntryOrigin {
                api: "openai-realtime".to_string(),
                ..origin.clone()
            },
            false,
        ),
        (
            "another model",
            EntryOrigin {
                model: "gpt-6-luna".to_string(),
                ..origin.clone()
            },
            false,
        ),
        (
            "another endpoint",
            EntryOrigin {
                base_url_hash: Some("proxy".to_string()),
                ..origin.clone()
            },
            false,
        ),
        (
            "another session",
            EntryOrigin {
                session_hash: Some("fork".to_string()),
                ..origin.clone()
            },
            false,
        ),
        (
            "an unrecorded session",
            EntryOrigin {
                session_hash: None,
                ..origin.clone()
            },
            false,
        ),
    ];
    for (reader, origin_of_reader, replays) in readers {
        assert_eq!(origin.replays_to(&origin_of_reader), replays, "{reader}");
        assert_eq!(
            origin_of_reader.replays_to(&origin),
            replays,
            "{reader}, reversed"
        );
    }
}

fn user_entry(content: Vec<EntryContent>) -> ConversationEntry {
    ConversationEntry {
        id: Some("msg-recorded".to_string()),
        origin: EntryOrigin::unrecorded_responses(),
        metadata: None,
        harness: None,
        body: EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            phase: None,
            signature: None,
        }),
    }
}

fn text(text: &str) -> EntryContent {
    EntryContent::Text {
        text: text.to_string(),
    }
}

#[test]
fn a_user_message_of_hook_fragments_is_a_hook_prompt() {
    let fragments = user_entry(vec![
        text(r#"<hook_prompt hook_run_id="hook-run-1">Retry with care &amp; joy.</hook_prompt>"#),
        text(r#"<hook_prompt hook_run_id="hook-run-2">Then summarize cleanly.</hook_prompt>"#),
    ]);
    assert_eq!(
        fragments.hook_prompt(),
        Some(codex_protocol::items::HookPromptItem {
            id: "msg-recorded".to_string(),
            fragments: vec![
                codex_protocol::items::HookPromptFragment {
                    text: "Retry with care & joy.".to_string(),
                    hook_run_id: "hook-run-1".to_string(),
                },
                codex_protocol::items::HookPromptFragment {
                    text: "Then summarize cleanly.".to_string(),
                    hook_run_id: "hook-run-2".to_string(),
                },
            ],
        })
    );

    let hook = r#"<hook_prompt hook_run_id="hook-run-1">Retry.</hook_prompt>"#;
    let not_hook_prompts = [
        user_entry(vec![text("plain")]),
        user_entry(vec![
            text(hook),
            EntryContent::Image {
                url: "data:image/png;base64,aGk=".to_string(),
                detail: None,
            },
        ]),
        user_entry(Vec::new()),
        ConversationEntry {
            body: EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                content: vec![text(hook)],
                phase: None,
                signature: None,
            }),
            ..user_entry(Vec::new())
        },
    ];
    for entry in not_hook_prompts {
        assert_eq!(entry.hook_prompt(), None, "{entry:?}");
    }
}
