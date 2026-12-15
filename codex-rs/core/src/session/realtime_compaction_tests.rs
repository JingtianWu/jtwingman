use super::*;
use crate::context::RealtimeSummary;
use crate::session::tests::make_session_and_context;
use codex_history::CompactedItem;
use codex_history::ResponseItemEnvelope;
use codex_history::VoiceCheckpoint;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;
use serde_json::json;

/// Voice's summary as `summarize` gives it: an entry under the turn that wrote it.
fn summary_entry(
    item: &ResponseItemEnvelope,
    turn: &crate::session::turn_context::TurnContext,
) -> codex_history::entry::ConversationEntry {
    crate::history_entries::to_entries([item.clone()], &crate::history_entries::turn_origin(turn))
        .pop()
        .expect("summary entry")
}

/// What voice reads, as the Responses items its entries hold.
async fn voice_view(session: &Session) -> Vec<ResponseItemEnvelope> {
    crate::history_entries::to_envelopes(&session.clone_voice_view().await)
}

fn message(text: &str) -> ResponseItem {
    let mut item: ResponseItem = serde_json::from_value(
        json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":text}]}),
    )
    .unwrap();
    crate::history_entries::assign_missing_item_id(&mut item);
    item
}

#[tokio::test]
async fn frozen_prefix_replacement_retains_concurrent_suffix_and_rejects_stale_result() {
    let (session, turn) = make_session_and_context().await;
    session
        .record_response_items(&turn, &[message("old fact")])
        .await;
    let prefix = session.clone_history().await.entries().to_vec();
    let mut summary_item = ResponseItemEnvelope::new(crate::history_entries::fragment_item(
        RealtimeSummary("saved fact".into()),
    ));
    crate::history_entries::assign_missing_item_id(&mut summary_item.item);
    let summary = Summary {
        prefix,
        entry: summary_entry(&summary_item, &turn),
        response_id: "summary_response".into(),
    };
    let new_input = message("arrived while summarizing");
    session
        .record_response_items(&turn, std::slice::from_ref(&new_input))
        .await;
    let history = session.clone_history().await.annotated_items().to_vec();
    let suffix = history[summary.prefix.len()..].to_vec();
    assert!(session.install_realtime_summary(&summary).await.unwrap());
    // The summary belongs to the model that wrote it.
    assert_eq!(
        session
            .state
            .lock()
            .await
            .voice_checkpoint
            .as_ref()
            .map(|checkpoint| checkpoint.summary.origin.clone()),
        Some(crate::history_entries::turn_origin(&turn))
    );
    // Voice reads its summary, then what followed; the conversation's history is unchanged.
    let expected = [vec![summary_item], suffix].concat();
    assert_eq!(voice_view(&session).await, expected);
    assert_eq!(session.clone_history().await.annotated_items(), history);
    // The prefix no longer opens what voice reads.
    assert!(!session.install_realtime_summary(&summary).await.unwrap());
    assert_eq!(voice_view(&session).await, expected);
}

#[tokio::test]
async fn resume_restores_voice_checkpoint_until_a_later_compaction() {
    let (session, turn) = make_session_and_context().await;
    let covered = ResponseItemEnvelope::new(message("covered fact"));
    let after = ResponseItemEnvelope::new(message("after the summary"));
    let summary = crate::history_entries::to_entries(
        [ResponseItemEnvelope::new(
            crate::history_entries::fragment_item(RealtimeSummary("voice summary".into())),
        )],
        &crate::history_entries::turn_origin(&turn),
    )
    .pop()
    .expect("summary entry");
    let checkpoint = VoiceCheckpoint {
        summary: summary.clone(),
        through: covered.item.id().expect("id").to_string(),
        response_id: None,
    };
    let items = vec![
        RolloutItem::from_unrecorded_response_item(covered.clone()).expect("entry"),
        RolloutItem::VoiceCheckpoint(checkpoint.clone()),
        RolloutItem::from_unrecorded_response_item(after.clone()).expect("entry"),
    ];
    let reconstructed = session
        .reconstruct_history_from_rollout(&turn, &items)
        .await;
    assert_eq!(reconstructed.voice_checkpoint, Some(checkpoint));
    assert_eq!(
        crate::history_entries::to_envelopes(&reconstructed.history),
        vec![covered, after]
    );

    let compaction: CompactedItem =
        serde_json::from_value(json!({"message":"summary", "replacement_entries":[]})).unwrap();
    let mut items = items;
    items.push(RolloutItem::Compacted(compaction));
    let reconstructed = session
        .reconstruct_history_from_rollout(&turn, &items)
        .await;
    assert_eq!(reconstructed.voice_checkpoint, None);
}

#[tokio::test]
async fn replay_does_not_duplicate_checkpoint_suffix_persisted_after_checkpoint() {
    let (session, turn) = make_session_and_context().await;
    let summary = ResponseItemEnvelope::new(crate::history_entries::fragment_item(
        RealtimeSummary("old fact".into()),
    ));
    let suffix = ResponseItemEnvelope::new(message("concurrent input"));
    let mut checkpoint: CompactedItem =
        serde_json::from_value(json!({"message":"old fact", "replacement_entries":[]})).unwrap();
    checkpoint.replacement_history = Some(crate::history_entries::to_entries(
        vec![summary.clone(), suffix.clone()],
        &codex_history::entry::EntryOrigin::unrecorded_responses(),
    ));
    let items = vec![
        RolloutItem::Compacted(checkpoint),
        RolloutItem::from_unrecorded_response_item(suffix.clone()).expect("entry"),
    ];
    let reconstructed = session
        .reconstruct_history_from_rollout(&turn, &items)
        .await;
    assert_eq!(
        crate::history_entries::to_envelopes(&reconstructed.history),
        vec![summary, suffix]
    );
}

#[tokio::test]
async fn checkpoint_includes_persisted_transcripts_before_the_deferred_context_sync() {
    use codex_protocol::protocol::*;
    let (mut session, turn) = make_session_and_context().await;
    session
        .record_response_items(&turn, &[message("old fact")])
        .await;
    let prefix = session.clone_history().await.entries().to_vec();
    session.realtime_history = Some(tokio::sync::Mutex::default());
    session
        .send_event_raw(Event {
            id: "voice".into(),
            msg: EventMsg::RealtimeConversationStarted(RealtimeConversationStartedEvent {
                realtime_session_id: Some("voice".into()),
                ..Default::default()
            }),
        })
        .await;
    for payload in [
        RealtimeEvent::ConversationItemAdded {
            item_id: "input".into(),
            previous_item_id: RealtimePreviousItem::First,
            kind: codex_protocol::protocol::RealtimeItemKind::UserSpeech,
        },
        RealtimeEvent::InputTranscriptDone(RealtimeTranscriptDone {
            item_id: Some("input".into()),
            text: "concurrent lantern".into(),
        }),
    ] {
        session
            .send_event_raw(Event {
                id: "voice".into(),
                msg: EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                    realtime_session_id: None,
                    payload,
                }),
            })
            .await;
    }
    // Production fanout calls sync after delivery; the summary can complete in this gap.
    assert_eq!(session.clone_history().await.entries(), prefix);
    let mut item = ResponseItemEnvelope::new(crate::history_entries::fragment_item(
        RealtimeSummary("old summary".into()),
    ));
    crate::history_entries::assign_missing_item_id(&mut item.item);
    let summary = Summary {
        prefix,
        entry: summary_entry(&item, &turn),
        response_id: "response".into(),
    };
    assert!(session.install_realtime_summary(&summary).await.unwrap());
    let completed = session.realtime_compaction_items().await.completed;
    let transcript = ResponseItemEnvelope::new(serde_json::from_value(json!({"type":"message", "id":completed[0].1[0], "role":"user", "content":[{"type":"input_text", "text":"concurrent lantern"}]})).unwrap());
    // The persisted transcript is in the history, after the summary in voice's view.
    assert_eq!(
        voice_view(&session).await,
        vec![item.clone(), transcript.clone()]
    );
    session.sync_realtime_context().await;
    assert_eq!(voice_view(&session).await, vec![item, transcript]);
}

/// What a voice turn records, such as its tool calls and their results, belongs to the voice
/// session, not to the reasoning model.
#[tokio::test]
async fn a_voice_turn_records_under_the_voice_session() {
    let (session, _turn) = make_session_and_context().await;
    let target = crate::realtime_tools::context::VoiceTarget {
        origin: codex_history::entry::EntryOrigin {
            runtime: codex_history::entry::EntryRuntime::Voice,
            provider: "openai".to_string(),
            api: "openai-realtime".to_string(),
            model: "gpt-realtime".to_string(),
            base_url_hash: Some("endpoint".to_string()),
            session_hash: Some("session".to_string()),
        },
        input_modalities: vec![codex_protocol::openai_models::InputModality::Text],
    };
    let voice_turn = session
        .new_realtime_turn(&target, "voice-turn".to_string())
        .await
        .expect("voice turn");
    session
        .record_response_items(&voice_turn, &[message("spoken request")])
        .await;
    let history = session.clone_history().await;
    assert_eq!(
        history.entries().last().map(|entry| &entry.origin),
        Some(&target.origin)
    );
}
