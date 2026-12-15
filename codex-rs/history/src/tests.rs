use anyhow::Result;
use codex_protocol::models::ConfigurationReasoning;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn response_item_envelope_accessors_preserve_item() {
    let expected_item = ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::InputText {
            text: "hello".to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let mut envelope = ResponseItemEnvelope::new(expected_item.clone());

    assert_eq!(&*envelope, &expected_item);
    let borrowed: &ResponseItem = envelope.borrow();
    assert_eq!(borrowed, &expected_item);
    let replacement_item = ResponseItem::Message {
        id: None,
        role: "assistant".to_string(),
        content: vec![ContentItem::OutputText {
            text: "goodbye".to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    *envelope = replacement_item.clone();

    assert_eq!(envelope.into_item(), replacement_item);
}

fn user_entry(text: &str, harness: Option<CodexHarnessMetadata>) -> entry::ConversationEntry {
    entry::ConversationEntry {
        id: None,
        origin: entry::EntryOrigin::unrecorded_responses(),
        metadata: None,
        harness,
        body: entry::EntryBody::Message(entry::MessageEntry {
            role: entry::MessageRole::User,
            content: vec![entry::EntryContent::Text {
                text: text.to_string(),
            }],
            phase: None,
            signature: None,
        }),
    }
}

#[test]
/// Writes entries as `entry` lines and reads them back unchanged.
fn entry_lines_round_trip_with_harness_metadata() -> Result<()> {
    let entry = user_entry(
        "hello",
        Some(CodexHarnessMetadata {
            client_authored: true,
            history_truncation_token_limit: Some(20_000),
            inherited_user_message: true,
            ..Default::default()
        }),
    );
    let line = RolloutLine {
        timestamp: "2025-01-03T12:00:00.000Z".to_string(),
        ordinal: Some(7),
        item: RolloutItem::Entry(entry.clone()),
    };

    let serialized = serde_json::to_value(&line)?;
    assert_eq!(
        serialized,
        json!({
            "timestamp": "2025-01-03T12:00:00.000Z",
            "ordinal": 7,
            "type": "entry",
            "payload": entry,
        })
    );
    let restored = serde_json::from_value::<RolloutItem>(serialized)?;
    assert!(matches!(restored, RolloutItem::Entry(restored) if restored == entry));
    Ok(())
}

#[test]
fn harness_authored_configuration_survives_the_entry_line() -> Result<()> {
    let response_item = ResponseItem::ConfigurationUpdate {
        reasoning: ConfigurationReasoning {
            effort: ReasoningEffort::High,
        },
    };
    let RolloutItem::Entry(entry) =
        RolloutItem::from_unrecorded_response_item(ResponseItemEnvelope {
            item: response_item.clone(),
            metadata: Some(CodexHarnessMetadata {
                harness_authored_configuration: true,
                ..Default::default()
            }),
        })
        .map_err(anyhow::Error::msg)?
    else {
        panic!("expected an entry");
    };
    let restored = serde_json::from_value::<RolloutItem>(serde_json::to_value(
        RolloutItem::Entry(entry.clone()),
    )?)?;

    assert!(matches!(&restored, RolloutItem::Entry(restored) if *restored == entry));
    assert_eq!(
        entry.into_response_item()?,
        ResponseItemEnvelope {
            item: response_item,
            metadata: Some(CodexHarnessMetadata {
                harness_authored_configuration: true,
                ..Default::default()
            }),
        }
    );
    Ok(())
}

#[test]
/// Keeps future metadata fields from making older binaries reject persisted items.
fn unknown_harness_metadata_fields_are_ignored() -> Result<()> {
    let mut line = serde_json::to_value(RolloutItem::Entry(user_entry(
        "hello",
        Some(CodexHarnessMetadata::default()),
    )))?;
    line["payload"]["harness"]["future_field"] = json!("value");
    let RolloutItem::Entry(entry) = serde_json::from_value::<RolloutItem>(line)? else {
        panic!("expected an entry");
    };
    assert_eq!(entry.harness, Some(CodexHarnessMetadata::default()));
    Ok(())
}

#[test]
/// Preserves the established tagged payload representation for every rollout variant.
fn rollout_item_variants_preserve_existing_payload_shapes() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let fixtures = [
        json!({
            "type": "session_meta",
            "payload": SessionMetaLine {
                meta: SessionMeta::default(),
                git: None,
            },
        }),
        json!({
            "type": "entry",
            "payload": user_entry("hello", None),
        }),
        json!({
            "type": "inter_agent_communication",
            "payload": {
                "author": "/root",
                "recipient": "/root/child",
                "other_recipients": [],
                "content": "hello",
                "trigger_turn": false,
            },
        }),
        json!({
            "type": "inter_agent_communication_metadata",
            "payload": { "trigger_turn": true },
        }),
        json!({
            "type": "compacted",
            "payload": {
                "message": "summary",
                "latest_token_usage_record": null,
            },
        }),
        json!({
            "type": "turn_context",
            "payload": {
                "cwd": cwd,
                "approval_policy": "never",
                "sandbox_policy": { "type": "danger-full-access" },
                "model": "gpt-5",
            },
        }),
        json!({
            "type": "token_usage_record",
            "payload": {
                "thread_id": "0195cda5-433d-7f9a-9d7b-a9f15b60c2e2",
                "turn_id": "turn-1",
                "session_id": "0195cda5-433d-7f9a-9d7b-a9f15b60c2e2",
                "root_turn_id": "turn-1",
                "response_id": "response-1",
                "provider": "openai",
                "api": "openai-responses",
                "model": "gpt-6-astra",
                "usage": {
                    "input_tokens": 10,
                    "cached_input_tokens": 2,
                    "cache_write_input_tokens": 0,
                    "output_tokens": 3,
                    "reasoning_output_tokens": 1,
                    "total_tokens": 13,
                },
                "turn_token_usage": {
                    "input_tokens": 10,
                    "cached_input_tokens": 2,
                    "cache_write_input_tokens": 0,
                    "output_tokens": 3,
                    "reasoning_output_tokens": 1,
                    "total_tokens": 13,
                },
                "thread_token_usage": {
                    "input_tokens": 10,
                    "cached_input_tokens": 2,
                    "cache_write_input_tokens": 0,
                    "output_tokens": 3,
                    "reasoning_output_tokens": 1,
                    "total_tokens": 13,
                },
            },
        }),
        json!({
            "type": "world_state",
            "payload": { "full": true, "state": { "cwd": "/tmp" } },
        }),
        json!({
            "type": "security_risk_score",
            "payload": {
                "scores": {
                    "action_risk": 0.92,
                    "data_exfiltration": 0.31,
                },
            },
        }),
        json!({
            "type": "event_msg",
            "payload": { "type": "warning", "message": "heads up" },
        }),
        json!({
            "type": "retained_context",
            "payload": {
                "type": "verified_answer",
                "turn_id": "turn-1",
                "call_id": "ask-1",
                "questions": [{"question": "Publish?", "answer": "Only privately."}],
            },
        }),
        json!({
            "type": "realtime_item",
            "payload": {
                "id": "segment-1",
                "realtime_session_id": "session-1",
                "created_at_ms": 1760000000000_i64,
                "type": "transcript_segment",
                "role": "assistant",
                "text": "hello",
                "origin": {
                    "runtime": "voice",
                    "provider": "openai",
                    "api": "openai-realtime",
                    "model": "gpt-realtime",
                    "session_hash": "session",
                },
            },
        }),
    ];

    for expected in fixtures {
        let item = serde_json::from_value::<RolloutItem>(expected.clone())?;
        assert_eq!(serde_json::to_value(item)?, expected);
    }
    Ok(())
}

#[test]
/// Keeps the generated schema aligned with each variant's actual persisted shape.
fn rollout_item_schema_matches_tagged_payload_and_sibling_metadata() -> Result<()> {
    let schema = serde_json::to_value(schemars::schema_for!(RolloutItem))?;
    let variants = schema["oneOf"].as_array().expect("rollout variants");
    assert_eq!(variants.len(), 13);

    for variant in variants {
        let required = variant["required"].as_array().expect("required fields");
        assert!(required.contains(&json!("type")), "schema: {variant}");
        assert!(required.contains(&json!("payload")), "schema: {variant}");
    }

    let entry = variants
        .iter()
        .find(|variant| variant["properties"]["type"]["enum"] == json!(["entry"]))
        .expect("entry schema");
    assert_eq!(
        entry["properties"]["payload"]["$ref"],
        json!("#/definitions/ConversationEntry")
    );
    // Voice's own summary is a line of its own, apart from the conversation's history.
    let voice_checkpoint = variants
        .iter()
        .find(|variant| variant["properties"]["type"]["enum"] == json!(["voice_checkpoint"]))
        .expect("voice checkpoint schema");
    assert_eq!(
        voice_checkpoint["properties"]["payload"]["$ref"],
        json!("#/definitions/VoiceCheckpoint")
    );
    let compacted = &schema["definitions"]["CompactedItem"];
    assert_eq!(
        compacted["properties"]["replacement_entries"]["items"]["$ref"],
        json!("#/definitions/ConversationEntry")
    );
    let required = compacted["required"].as_array().expect("required fields");
    assert!(!required.contains(&json!("replacement_entries")));
    assert_eq!(compacted["properties"].get("replacement_history"), None);
    Ok(())
}

#[test]
/// Preserves the stored compacted-item window metadata shape.
fn compacted_item_serializes_window_number_and_id() -> Result<()> {
    let item = CompactedItem {
        message: "summary".to_string(),
        replacement_history: None,
        retained_context: None,
        mcp_resource_origins: None,
        window_number: Some(3),
        first_window_id: Some("019b3f6e-0000-7000-8000-000000000001".to_string()),
        previous_window_id: Some("019b3f6e-0000-7000-8000-000000000002".to_string()),
        window_id: Some("019b3f6e-7a10-7cc3-8b6e-1d09e2f7a001".to_string()),
        latest_token_usage_record: None,
    };

    let serialized = serde_json::to_value(&item)?;
    assert_eq!(
        serialized,
        json!({
            "message": "summary",
            "window_number": 3,
            "first_window_id": "019b3f6e-0000-7000-8000-000000000001",
            "previous_window_id": "019b3f6e-0000-7000-8000-000000000002",
            "window_id": "019b3f6e-7a10-7cc3-8b6e-1d09e2f7a001",
            "latest_token_usage_record": null,
        })
    );
    assert_eq!(serde_json::from_value::<CompactedItem>(serialized)?, item);
    Ok(())
}

#[test]
fn copied_history_uses_persisted_history_mode() -> Result<()> {
    let thread_id = ThreadId::from_string("00000000-0000-0000-0000-000000000001")?;
    let session_meta = RolloutItem::SessionMeta(SessionMetaLine {
        meta: SessionMeta {
            session_id: thread_id.into(),
            id: thread_id,
            history_mode: ThreadHistoryMode::Legacy,
            ..SessionMeta::default()
        },
        git: None,
    });
    let history = InitialHistory::Resumed(ResumedHistory {
        conversation_id: thread_id,
        history: Arc::new(vec![session_meta.clone()]),
        rollout_path: None,
    });

    assert_eq!(
        history.get_history_mode(ThreadHistoryMode::Paginated),
        ThreadHistoryMode::Legacy
    );
    assert_eq!(
        InitialHistory::Forked(vec![session_meta]).get_history_mode(ThreadHistoryMode::Paginated),
        ThreadHistoryMode::Legacy
    );
    assert_eq!(
        InitialHistory::New.get_history_mode(ThreadHistoryMode::Paginated),
        ThreadHistoryMode::Paginated
    );
    assert_eq!(
        InitialHistory::Resumed(ResumedHistory {
            conversation_id: thread_id,
            history: Arc::new(Vec::new()),
            rollout_path: None,
        })
        .get_history_mode(ThreadHistoryMode::Paginated),
        ThreadHistoryMode::Paginated
    );
    Ok(())
}

#[test]
fn multi_agent_version_uses_newest_present_session_meta_value() -> Result<()> {
    let thread_id = ThreadId::from_string("67e55044-10b1-426f-9247-bb680e5fe0c8")?;
    let older_meta = SessionMetaLine {
        meta: SessionMeta {
            session_id: thread_id.into(),
            id: thread_id,
            multi_agent_version: Some(MultiAgentVersion::V2),
            ..Default::default()
        },
        git: None,
    };
    let newer_meta_without_version = SessionMetaLine {
        meta: SessionMeta {
            session_id: thread_id.into(),
            id: thread_id,
            multi_agent_version: None,
            ..Default::default()
        },
        git: None,
    };

    assert_eq!(
        multi_agent_version_from_items(
            &[
                RolloutItem::SessionMeta(older_meta),
                RolloutItem::SessionMeta(newer_meta_without_version),
            ],
            Some(thread_id),
        ),
        Some(MultiAgentVersion::V2)
    );
    Ok(())
}
