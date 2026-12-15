use super::*;
use codex_history::ResponseItemEnvelope;
use codex_history::entry::EntryRuntime;
use codex_protocol::models::ResponseItem;
use codex_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;
use serde_json::Value;

/// A voice model that takes text and images.
fn target() -> VoiceTarget {
    VoiceTarget {
        origin: EntryOrigin {
            runtime: EntryRuntime::Voice,
            provider: "openai".to_string(),
            api: "openai-realtime".to_string(),
            model: "gpt-realtime".to_string(),
            base_url_hash: None,
            session_hash: None,
        },
        input_modalities: vec![InputModality::Text, InputModality::Image],
    }
}

/// What voice gets of each entry, in the entry's stored shape.
fn bodies(entries: &[ConversationEntry]) -> Vec<Value> {
    entries
        .iter()
        .map(|entry| serde_json::to_value(&entry.body).unwrap())
        .collect()
}

/// Items as history records them: entries under the reasoning model's origin.
fn recorded(items: &[ResponseItem]) -> Vec<ConversationEntry> {
    crate::history_entries::to_entries(
        items.iter().cloned().map(ResponseItemEnvelope::new),
        &EntryOrigin::unrecorded_responses(),
    )
}

fn select(items: &[ResponseItem], budget: usize) -> Vec<Value> {
    bodies(&select_history(&recorded(items), budget, &target()))
}

/// A message's text blocks as the voice model reads them, joined.
fn joined_text(body: &Value) -> String {
    body["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn voice(item: &ResponseItem) -> Vec<Value> {
    voice_for(item, &target())
}

/// What an item costs in the window: the cost of what the voice model gets of it.
fn voice_cost(item: &ResponseItem) -> usize {
    recorded(std::slice::from_ref(item))
        .iter()
        .filter_map(|entry| voice_entry(entry, &target()))
        .map(|entry| crate::context_manager::estimate_entry_token_count(&entry) as usize)
        .sum()
}

fn voice_for(item: &ResponseItem, target: &VoiceTarget) -> Vec<Value> {
    bodies(
        &recorded(std::slice::from_ref(item))
            .iter()
            .filter_map(|entry| voice_entry(entry, target))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn restart_keeps_text_fragments_and_roles() {
    for (role, content_type, body) in [
        (
            "user",
            "input_text",
            json!({"type":"message", "role":"user"}),
        ),
        (
            "assistant",
            "output_text",
            json!({"type":"message", "role":"assistant"}),
        ),
    ] {
        let recorded = json!({"type":"message", "role":role, "content":[
            {"type":content_type, "text":"The sailboat is Copper Finch."},
            {"type":content_type, "text":"Workspace access is read-only."}
        ]});
        let item: ResponseItem = serde_json::from_value(recorded.clone()).unwrap();
        let prefix = if role == "user" { "[USER] " } else { "" };
        let mut expected = body;
        expected["content"] = json!([
            {"type":"text", "text":format!("{prefix}The sailboat is Copper Finch.")},
            {"type":"text", "text":"Workspace access is read-only."}
        ]);
        assert_eq!(
            select(std::slice::from_ref(&item), /*budget*/ 1_000),
            vec![expected]
        );
        assert_eq!(
            item,
            serde_json::from_value::<ResponseItem>(recorded).unwrap()
        );
    }
}

#[test]
fn restart_replays_only_what_was_said_and_typed() {
    let items = vec![
        json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>"}]}),
        json!({"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"Workspace access is read-only."}]}),
        json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Remember violet."}]}),
        json!({"type":"function_call", "call_id":"call_silent", "name":"remain_silent", "arguments":"{}"}),
        json!({"type":"function_call_output", "call_id":"call_silent", "output":"{}"}),
        json!({"type":"custom_tool_call", "call_id":"call_patch", "name":"apply_patch", "input":"*** Begin Patch\n*** End Patch"}),
        json!({"type":"custom_tool_call_output", "call_id":"call_patch", "output":"Applied."}),
        json!({"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"Done."}]}),
    ]
    .into_iter()
    .map(|item| serde_json::from_value(item).unwrap())
    .collect::<Vec<ResponseItem>>();
    assert_eq!(
        select(&items, /*budget*/ 1_000),
        vec![
            json!({"type":"message", "role":"user", "content":[{"type":"text", "text":"[USER] Remember violet."}]}),
            json!({"type":"message", "role":"assistant", "content":[{"type":"text", "text":"Done."}]}),
        ]
    );
}

#[test]
fn context_preserves_instructions_and_image() {
    let instruction: ResponseItem = serde_json::from_value(json!({"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"Shared instruction."}]})).unwrap();
    assert_eq!(
        voice(&instruction),
        vec![json!({"type":"context", "content":[{"type":"text", "text":"Shared instruction."}]})]
    );
    let image: ResponseItem = serde_json::from_value(json!({"type":"message", "role":"user", "content":[{"type":"input_image", "image_url":"data:image/png;base64,aW1hZ2U=", "detail":"original"}]})).unwrap();
    assert_eq!(
        voice(&image),
        vec![json!({"type":"message", "role":"user", "content":[
            {"type":"text", "text":"[USER]"},
            {"type":"image", "url":"data:image/png;base64,aW1hZ2U=", "detail":"original"}
        ]})]
    );
}

#[test]
fn recorded_user_audio_reaches_voice_as_text_and_stays_recorded() {
    let folder = tempfile::tempdir().unwrap();
    let inputs = ["first.wav", "second.wav"].into_iter().map(|name| {
        let path = folder.path().join(name);
        std::fs::write(&path, b"RIFF").unwrap();
        UserInput::LocalAudio { path }
    });
    let recorded: ResponseItem = codex_protocol::models::ResponseInputItem::from(
        std::iter::once(UserInput::Text {
            text: "Compare these.".to_string(),
            text_elements: Vec::new(),
        })
        .chain(inputs)
        .collect::<Vec<_>>(),
    )
    .into();
    let before = recorded.clone();

    let projected = select(std::slice::from_ref(&recorded), /*budget*/ 10_000);

    assert_eq!(projected.len(), 1);
    let content = projected[0]["content"].as_array().unwrap();
    assert!(
        content.iter().all(|block| block["type"] == "text"),
        "{content:?}"
    );
    let text = joined_text(&projected[0]);
    assert!(text.starts_with("[USER] Compare these."), "{text}");
    assert_eq!(
        text.matches("audio content omitted because you do not support audio input")
            .count(),
        2,
        "{text}"
    );
    assert_eq!(recorded, before);
}

#[test]
fn tool_audio_reaches_voice_as_text() {
    let output: ResponseItem = serde_json::from_value(json!({
        "type":"function_call_output", "call_id":"c", "output":[
            {"type":"input_text", "text":"Recording:"},
            {"type":"input_audio", "audio_url":"data:audio/wav;base64,UklGRg=="}
        ]
    }))
    .unwrap();
    assert_eq!(
        voice(&output),
        vec![
            json!({"type":"tool_result", "kind":"function", "call_id":"c", "output":[
                {"type":"text", "text":"Recording:"},
                {"type":"text", "text":"audio content omitted because you do not support audio input"}
            ]})
        ]
    );
}

#[test]
fn only_what_the_user_said_or_typed_carries_the_user_prefix() {
    let spoken =
        crate::realtime_history::transcript_entry(&codex_protocol::realtime::RealtimeItem {
            id: "segment".to_string(),
            realtime_session_id: "session".to_string(),
            created_at_ms: 0,
            content: codex_protocol::realtime::RealtimeItemContent::TranscriptSegment {
                role: codex_protocol::realtime::RealtimeTranscriptRole::User,
                text: "Book the train.".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
        })
        .and_then(|entry| entry.to_response_item().ok())
        .map(|envelope| envelope.item)
        .unwrap();
    assert_eq!(
        voice(&spoken)[0]["content"],
        json!([{"type":"text", "text":"[USER] Book the train."}])
    );
    let environment = "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>";
    let context: ResponseItem = serde_json::from_value(json!({"type":"message", "role":"user",
        "content":[{"type":"input_text", "text":environment}]}))
    .unwrap();
    assert_eq!(
        voice(&context)[0]["content"],
        json!([{"type":"text", "text":environment}])
    );
}

#[test]
fn replay_keeps_the_most_recent_items_without_gaps() {
    let message = |role: &str, text: String| -> ResponseItem {
        let kind = if role == "assistant" {
            "output_text"
        } else {
            "input_text"
        };
        serde_json::from_value(
            json!({"type":"message", "role":role, "content":[{"type":kind, "text":text}]}),
        )
        .unwrap()
    };
    let items = vec![
        message("user", "Remember violet.".to_string()),
        message("user", "pasted line\n".repeat(2_000)),
        message("assistant", "Got it.".to_string()),
    ];
    let reply_cost = voice_cost(&items[2]);
    let budget = reply_cost + 100;

    let replayed = select(&items, budget);

    assert_eq!(replayed.len(), 2, "{replayed:#?}");
    let pasted = replayed[0]["content"][0]["text"].as_str().unwrap();
    assert!(pasted.starts_with("[USER] pasted line"), "{pasted}");
    assert!(pasted.len() < "pasted line\n".len() * 2_000, "{pasted}");
    assert_eq!(replayed[1]["content"][0]["text"], "Got it.");
}

#[test]
fn replay_reserves_the_summary_before_recent_messages() {
    for summary in [
        crate::history_entries::fragment_item(crate::context::CompactionSummary::new(
            "Remember violet.",
        )),
        crate::history_entries::fragment_item(crate::context::RealtimeSummary(
            "Remember violet.".into(),
        )),
    ] {
        let recent: ResponseItem = serde_json::from_value(json!({
            "type": "message", "role": "user",
            "content": [{"type": "input_text", "text": "recent text ".repeat(200)}]
        }))
        .unwrap();

        let replayed = select(&[summary.clone(), recent], /*budget*/ 100);

        assert_eq!(replayed.len(), 2, "{replayed:#?}");
        assert_eq!(replayed[0], voice(&summary)[0]);
        assert!(joined_text(&replayed[1]).starts_with("[USER] recent text"));
    }
}

#[test]
fn a_conversation_compaction_reaches_voice_as_its_summary_first() {
    let compaction = |summary: Option<&str>| {
        let mut entries = recorded(&[ResponseItem::Compaction {
            id: None,
            encrypted_content: "ENCRYPTED".to_string(),
            internal_chat_message_metadata_passthrough: None,
        }]);
        let EntryBody::Compaction(compaction) = &mut entries[0].body else {
            panic!("expected a compaction entry");
        };
        compaction.summary = summary.map(str::to_string);
        entries
    };
    let recent: ResponseItem = serde_json::from_value(json!({
        "type": "message", "role": "user",
        "content": [{"type": "input_text", "text": "recent text ".repeat(200)}]
    }))
    .unwrap();
    let summary_text = format!("{}\n{}", crate::compact::SUMMARY_PREFIX, "Remember violet.");
    let local_summary = crate::history_entries::fragment_item(
        crate::context::CompactionSummary::new(summary_text.clone()),
    );

    // Voice gets the plain summary as local compaction writes it, kept before recent messages,
    // and neither summary is marked as something the user said.
    let mut summarised = compaction(Some("Remember violet."));
    summarised.extend(recorded(std::slice::from_ref(&recent)));
    let replayed = bodies(&select_history(&summarised, /*budget*/ 300, &target()));
    assert_eq!(replayed.len(), 2, "{replayed:#?}");
    assert_eq!(replayed[0]["role"], "user");
    assert_eq!(joined_text(&replayed[0]), summary_text);
    assert_eq!(voice(&local_summary), vec![replayed[0].clone()]);
    assert!(joined_text(&replayed[1]).starts_with("[USER] recent text"));

    // A compaction without a plain summary has nothing voice can read.
    assert_eq!(
        bodies(
            &compaction(/*summary*/ None)
                .iter()
                .filter_map(|entry| voice_entry(entry, &target()))
                .collect::<Vec<_>>()
        ),
        Vec::<Value>::new()
    );
}

#[test]
fn replay_counts_an_attachment_by_what_the_voice_model_gets() {
    let document = format!(
        "<file name=\"long.txt\" mime=\"text/plain\" path=\"/data/a/long.txt\">\n\n<<<EXTERNAL_UNTRUSTED_CONTENT id=\"00\">>>\nSource: External\n---\n{}\n<<<END_EXTERNAL_UNTRUSTED_CONTENT id=\"00\">>>\n</file>",
        "w".repeat(60_000)
    );
    let items = vec![
        json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Remember violet."}]}),
        json!({"type":"message", "role":"user",
            "content":[{"type":"input_text", "text":"Summarize this."}, {"type":"input_text", "text":document}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text", codex_attachments::ATTACHMENT_CONTENT_KIND]}}),
    ]
    .into_iter()
    .map(|item| serde_json::from_value(item).unwrap())
    .collect::<Vec<ResponseItem>>();
    let replayed = select(
        &items,
        crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET,
    );
    let attached = joined_text(&replayed[1]);
    assert_eq!(
        (
            replayed[0]["content"][0]["text"].clone(),
            attached.starts_with("[USER] Summarize this.\n\n<file name=\"long.txt\""),
            attached.contains("of 60000 characters. Full text: /data/a/long.txt]"),
        ),
        (json!("[USER] Remember violet."), true, true)
    );
}

#[test]
fn a_voice_model_without_image_input_gets_a_placeholder() {
    let image: ResponseItem =
        serde_json::from_value(json!({"type":"message", "role":"user", "content":[
            {"type":"input_text", "text":"Look."},
            {"type":"input_image", "image_url":"data:image/png;base64,aW1hZ2U="}
        ]}))
        .unwrap();
    let text_only = VoiceTarget {
        input_modalities: vec![InputModality::Text],
        ..target()
    };

    let entries = voice_for(&image, &text_only);

    assert!(
        entries[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] == "text"),
        "{entries:?}"
    );
}

#[test]
fn replay_counts_media_by_what_the_voice_model_gets() {
    let image = json!({"type":"input_image", "image_url":"data:image/png;base64,aW1hZ2U="});
    let items = vec![
        json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Remember violet."}]}),
        json!({"type":"message", "role":"user", "content":
            std::iter::once(json!({"type":"input_text", "text":"Look at these."}))
                .chain(std::iter::repeat_n(image, 12))
                .collect::<Vec<_>>()}),
    ]
    .into_iter()
    .map(|item| serde_json::from_value(item).unwrap())
    .collect::<Vec<ResponseItem>>();
    let text_only = VoiceTarget {
        input_modalities: vec![InputModality::Text],
        ..target()
    };

    let replayed = bodies(&select_history(
        &recorded(&items),
        crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET,
        &text_only,
    ));

    assert_eq!(
        (
            replayed.len(),
            replayed[0]["content"][0]["text"].clone(),
            replayed[1]["content"]
                .as_array()
                .unwrap()
                .iter()
                .all(|block| block["type"] == "text"),
        ),
        (2, json!("[USER] Remember violet."), true),
        "{replayed:#?}"
    );
}

#[tokio::test]
async fn the_window_and_its_lookups_read_voices_view() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let message = |text: &str| {
        let mut item: ResponseItem = serde_json::from_value(
            json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":text}]}),
        )
        .unwrap();
        crate::history_entries::assign_missing_item_id(&mut item);
        item
    };
    let id = |item: &ResponseItem| item.id().expect("id").clone();
    let covered = message("covered fact");
    session
        .record_response_items(&turn, std::slice::from_ref(&covered))
        .await;
    let summary = crate::context::ContextualUserFragment::into(crate::context::RealtimeSummary(
        "saved fact".into(),
    ))
    .recorded(crate::history_entries::turn_origin(&turn));
    let installed = crate::compact::realtime::Summary {
        prefix: session.clone_history().await.entries().to_vec(),
        entry: summary.clone(),
        response_id: "summary_response".into(),
    };
    assert!(session.install_realtime_summary(&installed).await.unwrap());
    let after = message("after the summary");
    let transcript = message("already in the voice session");
    session
        .record_response_items(&turn, &[after.clone(), transcript.clone()])
        .await;

    // The window opens with voice's summary, then what followed it, less what voice holds.
    let excluded = std::collections::HashSet::from([id(&transcript).to_string()]);
    assert_eq!(
        bodies(&history(&session, &excluded, &target()).await),
        [
            bodies(
                &voice_entry(&summary, &target())
                    .into_iter()
                    .collect::<Vec<_>>()
            ),
            voice(&after),
        ]
        .concat()
    );
    // A lookup finds what follows the summary, not what it covers.
    assert_eq!(
        recorded_entry(&session, &id(&after), &target())
            .await
            .map(|entry| bodies(&[entry])),
        Some(voice(&after))
    );
    assert_eq!(
        recorded_entry(&session, &id(&covered), &target()).await,
        None
    );
}
