use super::*;
use codex_protocol::ThreadId;
use codex_protocol::items::DynamicToolCallItem;
use codex_protocol::items::DynamicToolCallStatus;
use codex_protocol::items::McpToolCallItem;
use codex_protocol::items::ToolCallItem;
use codex_protocol::items::ToolCallStatus;
use codex_protocol::items::UserMessageItem;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::ItemStartedEvent;
use codex_protocol::protocol::RealtimeConversationClosedEvent;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeConversationStartedEvent;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::protocol::TurnAbortedEvent;
use codex_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;
use test_case::test_case;
use uuid::Uuid;

fn started_state() -> RealtimeHistoryState {
    let mut state = RealtimeHistoryState::default();
    state.observe(&EventMsg::TurnStarted(
        codex_protocol::protocol::TurnStartedEvent {
            turn_id: "turn-1".to_string(),
            trace_id: None,
            started_at: None,
            model_context_window: None,
            collaboration_mode_kind: Default::default(),
        },
    ));
    state.observe(&EventMsg::RealtimeConversationStarted(
        RealtimeConversationStartedEvent {
            realtime_session_id: Some("voice-1".to_string()),
            ..Default::default()
        },
    ));
    state
}

fn observe_realtime(
    state: &mut RealtimeHistoryState,
    payload: RealtimeEvent,
) -> RealtimeEventEffects {
    state.observe(&EventMsg::RealtimeConversationRealtime(
        RealtimeConversationRealtimeEvent {
            realtime_session_id: None,
            payload,
        },
    ))
}

fn completed_item(item: TurnItem) -> EventMsg {
    EventMsg::ItemCompleted(ItemCompletedEvent {
        thread_id: ThreadId::new(),
        turn_id: "turn-1".to_string(),
        item,
        started_at_ms: None,
        completed_at_ms: 0,
    })
}

fn dynamic_tool_call(id: &str, status: DynamicToolCallStatus) -> TurnItem {
    TurnItem::DynamicToolCall(DynamicToolCallItem {
        id: id.to_string(),
        namespace: Some("another_client".to_string()),
        tool: "any_dynamic_tool".to_string(),
        arguments: serde_json::Value::Null,
        status,
        content_items: None,
        success: Some(status == DynamicToolCallStatus::Completed),
        error: None,
        duration: None,
    })
}

fn contents(effects: RealtimeEventEffects) -> Vec<RealtimeItemContent> {
    effects
        .items
        .into_iter()
        .map(|item| {
            assert_eq!(Uuid::parse_str(&item.id).unwrap().get_version_num(), 7);
            item.content
        })
        .collect()
}

#[test_case(Some("turn-1"), None; "matching_turn")]
#[test_case(None, None; "without_turn_id")]
#[test_case(Some("another-turn"), Some("voice-2"); "unrelated_turn")]
fn interrupted_turn_is_not_associated_with_a_new_voice_session(
    aborted_turn_id: Option<&str>,
    expected_session_id: Option<&str>,
) {
    let mut state = RealtimeHistoryState::default();
    state.observe(&EventMsg::TurnStarted(
        codex_protocol::protocol::TurnStartedEvent {
            turn_id: "turn-1".to_string(),
            trace_id: None,
            started_at: None,
            model_context_window: None,
            collaboration_mode_kind: Default::default(),
        },
    ));
    let aborted = EventMsg::TurnAborted(TurnAbortedEvent {
        turn_id: aborted_turn_id.map(str::to_string),
        reason: TurnAbortReason::Interrupted,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    });
    assert!(state.should_observe(&aborted));
    state.observe(&aborted);
    state.observe(&EventMsg::RealtimeConversationStarted(
        RealtimeConversationStartedEvent {
            realtime_session_id: Some("voice-2".to_string()),
            ..Default::default()
        },
    ));

    let promoted = state
        .observe(&completed_item(dynamic_tool_call(
            "late-tool",
            DynamicToolCallStatus::Completed,
        )))
        .items;
    assert_eq!(
        promoted
            .iter()
            .map(|item| item.realtime_session_id.as_str())
            .collect::<Vec<_>>(),
        expected_session_id.into_iter().collect::<Vec<_>>()
    );
}

#[test]
fn interrupted_turn_keeps_its_existing_voice_session_for_late_artifacts() {
    let mut state = started_state();
    state.observe(&EventMsg::TurnAborted(TurnAbortedEvent {
        turn_id: Some("turn-1".to_string()),
        reason: TurnAbortReason::Interrupted,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    }));
    state.observe(&EventMsg::RealtimeConversationStarted(
        RealtimeConversationStartedEvent {
            realtime_session_id: Some("voice-2".to_string()),
            ..Default::default()
        },
    ));
    let promoted = state
        .observe(&completed_item(dynamic_tool_call(
            "late-tool",
            DynamicToolCallStatus::Completed,
        )))
        .items;
    assert_eq!(
        promoted
            .iter()
            .map(|item| item.realtime_session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["voice-1"]
    );
}

#[test]
fn streams_stable_segment_items_and_ignores_upstream_transcript_revisions() {
    let mut state = started_state();
    let effects = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "hello".to_string(),
            item_id: None,
        }),
    );
    assert!(effects.items.is_empty());
    let stream = effects.transcript_stream.expect("streaming delta");
    let started = stream.started_item.expect("segment start");
    assert_eq!(stream.item_id, started.id);
    assert_eq!(Uuid::parse_str(&started.id).unwrap().get_version_num(), 7);
    assert_eq!(stream.delta, "hello");

    let done = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDone(RealtimeTranscriptDone {
            text: "a substantially different upstream revision".to_string(),
            item_id: None,
        }),
    );
    assert!(started.created_at_ms > 0);
    assert_eq!(
        done.items,
        vec![RealtimeItem {
            id: started.id,
            realtime_session_id: "voice-1".to_string(),
            created_at_ms: started.created_at_ms,
            content: RealtimeItemContent::TranscriptSegment {
                role: RealtimeTranscriptRole::Assistant,
                text: "hello".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
        }],
    );
    assert!(done.transcript_stream.is_none());
}

#[test]
fn emits_the_complete_item_lifecycle_when_only_a_final_transcript_arrives() {
    let mut state = started_state();
    let effects = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDone(RealtimeTranscriptDone {
            text: "final transcript".to_string(),
            item_id: None,
        }),
    );
    let stream = effects.transcript_stream.expect("final transcript stream");
    let started = stream.started_item.expect("transcript item started");
    assert_eq!(stream.item_id, started.id);
    assert_eq!(stream.delta, "final transcript");
    assert!(started.created_at_ms > 0);
    assert_eq!(
        effects.items,
        vec![RealtimeItem {
            id: started.id,
            realtime_session_id: "voice-1".to_string(),
            created_at_ms: started.created_at_ms,
            content: RealtimeItemContent::TranscriptSegment {
                role: RealtimeTranscriptRole::Assistant,
                text: "final transcript".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
        }]
    );
}

#[test]
fn preserves_first_transcript_activity_order_when_both_speakers_are_active() {
    for roles in [
        [
            RealtimeTranscriptRole::Assistant,
            RealtimeTranscriptRole::User,
        ],
        [
            RealtimeTranscriptRole::User,
            RealtimeTranscriptRole::Assistant,
        ],
    ] {
        let mut state = started_state();
        for role in roles {
            let delta = RealtimeTranscriptDelta {
                delta: format!("{role:?} speech"),
                item_id: None,
            };
            observe_realtime(
                &mut state,
                match role {
                    RealtimeTranscriptRole::User => RealtimeEvent::InputTranscriptDelta(delta),
                    RealtimeTranscriptRole::Assistant => {
                        RealtimeEvent::OutputTranscriptDelta(delta)
                    }
                },
            );
        }
        let items = state
            .observe(&EventMsg::RealtimeConversationClosed(
                RealtimeConversationClosedEvent {
                    realtime_session_id: None,
                    reason: None,
                },
            ))
            .items;
        let observed_roles = items
            .iter()
            .filter_map(|item| match item.content {
                RealtimeItemContent::TranscriptSegment { role, .. } => Some(role),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(observed_roles, roles);
    }
}

#[test]
fn does_not_replay_a_final_transcript_after_a_promotion_split() {
    let mut state = started_state();
    observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "Already spoken".to_string(),
            item_id: None,
        }),
    );
    let promotion = completed_item(dynamic_tool_call(
        "successful-tool",
        DynamicToolCallStatus::Completed,
    ));
    assert_eq!(state.observe(&promotion).items.len(), 2);

    let done = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDone(RealtimeTranscriptDone {
            text: "Already spoken, with an upstream revision".to_string(),
            item_id: None,
        }),
    );
    assert!(done.items.is_empty());
    assert!(done.transcript_stream.is_none());
}

#[test]
fn generates_distinct_boundary_ids_for_reused_realtime_sessions() {
    let mut state = RealtimeHistoryState::default();
    let mut boundary_ids = Vec::new();
    for _ in 0..2 {
        let started = state.observe(&EventMsg::RealtimeConversationStarted(
            RealtimeConversationStartedEvent {
                realtime_session_id: Some("reused-session".to_string()),
                ..Default::default()
            },
        ));
        let closed = state.observe(&EventMsg::RealtimeConversationClosed(
            RealtimeConversationClosedEvent {
                realtime_session_id: None,
                reason: None,
            },
        ));
        for item in started.items.into_iter().chain(closed.items) {
            assert_eq!(item.realtime_session_id, "reused-session");
            assert_eq!(Uuid::parse_str(&item.id).unwrap().get_version_num(), 7);
            boundary_ids.push(item.id);
        }
    }
    let unique_ids = boundary_ids
        .iter()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(unique_ids.len(), 4);

    let fallback = state.observe(&EventMsg::RealtimeConversationStarted(
        RealtimeConversationStartedEvent {
            realtime_session_id: None,
            ..Default::default()
        },
    ));
    assert_eq!(fallback.items.len(), 1);
    assert_eq!(
        Uuid::parse_str(&fallback.items[0].realtime_session_id)
            .unwrap()
            .get_version_num(),
        7
    );
}

#[test]
fn promotes_successful_dynamic_tools_and_splits_active_transcripts() {
    let mut state = started_state();
    let first = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "Before tool. ".to_string(),
            item_id: None,
        }),
    )
    .transcript_stream
    .expect("first transcript stream");

    let failed = completed_item(dynamic_tool_call(
        "failed-tool",
        DynamicToolCallStatus::Failed,
    ));
    assert!(state.observe(&failed).items.is_empty());

    let completed = completed_item(dynamic_tool_call(
        "successful-tool",
        DynamicToolCallStatus::Completed,
    ));
    let effects = state.observe(&completed);
    assert_eq!(effects.order, RealtimeEventOrder::AfterEvent);
    let items = effects.items;
    assert_eq!(items.len(), 2);
    assert!(items[0].created_at_ms > 0);
    assert_eq!(
        items[0],
        RealtimeItem {
            id: first.item_id.clone(),
            realtime_session_id: "voice-1".to_string(),
            created_at_ms: items[0].created_at_ms,
            content: RealtimeItemContent::TranscriptSegment {
                role: RealtimeTranscriptRole::Assistant,
                text: "Before tool. ".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
        }
    );
    assert_eq!(
        items[1].content,
        RealtimeItemContent::BemItemPromoted {
            turn_id: "turn-1".to_string(),
            item_id: "successful-tool".to_string(),
            presentation: BemItemPresentation::WholeItem,
        }
    );
    assert_eq!(Uuid::parse_str(&items[1].id).unwrap().get_version_num(), 7);

    let second = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "After tool.".to_string(),
            item_id: None,
        }),
    )
    .transcript_stream
    .expect("second transcript stream");
    assert_ne!(first.item_id, second.item_id);
    assert!(second.started_item.is_some());
    assert!(state.observe(&completed).items.is_empty());

    let closed = state.observe(&EventMsg::RealtimeConversationClosed(
        RealtimeConversationClosedEvent {
            realtime_session_id: None,
            reason: None,
        },
    ));
    assert_eq!(closed.items[0].id, second.item_id);
    let late = completed_item(dynamic_tool_call(
        "late-tool",
        DynamicToolCallStatus::Completed,
    ));
    assert!(state.observe(&late).items.is_empty());

    state.observe(&EventMsg::RealtimeConversationStarted(
        RealtimeConversationStartedEvent {
            realtime_session_id: Some("voice-2".to_string()),
            ..Default::default()
        },
    ));
    let resumed = state.observe(&late).items;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].realtime_session_id, "voice-2");
}

#[test_case(|item| EventMsg::ItemStarted(ItemStartedEvent {
    thread_id: ThreadId::new(),
    turn_id: "turn-1".to_string(),
    item,
    started_at_ms: 0,
}); "started")]
#[test_case(completed_item; "completed")]
fn typed_input_seals_both_roles(user_event: fn(TurnItem) -> EventMsg) {
    let mut state = started_state();
    for event in [
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "assistant".to_string(),
            item_id: None,
        }),
        RealtimeEvent::InputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "user".to_string(),
            item_id: None,
        }),
    ] {
        observe_realtime(&mut state, event);
    }
    let effects = state.observe(&user_event(TurnItem::UserMessage(UserMessageItem::new(&[
        UserInput::Text {
            text: "typed steering".to_string(),
            text_elements: Vec::new(),
        },
    ]))));
    assert_eq!(effects.order, RealtimeEventOrder::BeforeEvent);
    assert_eq!(
        contents(effects),
        vec![
            RealtimeItemContent::TranscriptSegment {
                role: RealtimeTranscriptRole::Assistant,
                text: "assistant".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
            RealtimeItemContent::TranscriptSegment {
                role: RealtimeTranscriptRole::User,
                text: "user".to_string(),
                origin: codex_protocol::conversation::EntryOrigin::unrecorded_voice(),
                reasoning_answer: false,
            },
        ]
    );
    for event in [
        RealtimeEvent::OutputTranscriptDone(RealtimeTranscriptDone {
            text: "assistant revised".to_string(),
            item_id: None,
        }),
        RealtimeEvent::InputTranscriptDone(RealtimeTranscriptDone {
            text: "user revised".to_string(),
            item_id: None,
        }),
    ] {
        assert!(observe_realtime(&mut state, event).items.is_empty());
    }
}

fn completed_item_in(turn_id: &str, item: TurnItem) -> EventMsg {
    EventMsg::ItemCompleted(ItemCompletedEvent {
        thread_id: ThreadId::new(),
        turn_id: turn_id.to_string(),
        item,
        started_at_ms: None,
        completed_at_ms: 0,
    })
}

fn voice_session_started(realtime_session_id: &str) -> EventMsg {
    EventMsg::RealtimeConversationStarted(RealtimeConversationStartedEvent {
        realtime_session_id: Some(realtime_session_id.to_string()),
        ..Default::default()
    })
}

fn typed_message(text: &str) -> UserMessageItem {
    UserMessageItem::new(&[UserInput::Text {
        text: text.to_string(),
        text_elements: Vec::new(),
    }])
}

#[test]
fn realtime_turn_prepared_before_the_session_joins_it() {
    let mut state = RealtimeHistoryState::default();
    state.register_realtime_turn("realtime-turn");
    state.observe(&voice_session_started("voice-1"));

    let promoted = state
        .observe(&completed_item_in(
            "realtime-turn",
            dynamic_tool_call("tool", DynamicToolCallStatus::Completed),
        ))
        .items;
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].realtime_session_id, "voice-1");
    assert_eq!(
        promoted[0].content,
        RealtimeItemContent::BemItemPromoted {
            turn_id: "realtime-turn".to_string(),
            item_id: "tool".to_string(),
            presentation: BemItemPresentation::WholeItem,
        }
    );
}

#[test]
fn realtime_turn_keeps_its_session_for_late_results() {
    let mut state = RealtimeHistoryState::default();
    state.register_realtime_turn("first-turn");
    state.observe(&voice_session_started("voice-1"));
    state.register_realtime_turn("replacement-turn");
    state.observe(&EventMsg::RealtimeConversationClosed(
        RealtimeConversationClosedEvent {
            realtime_session_id: None,
            reason: None,
        },
    ));
    state.register_realtime_turn("second-turn");
    state.observe(&voice_session_started("voice-2"));

    let sessions = ["first-turn", "replacement-turn", "second-turn"].map(|turn_id| {
        let item = dynamic_tool_call(turn_id, DynamicToolCallStatus::Completed);
        state.observe(&completed_item_in(turn_id, item)).items[0]
            .realtime_session_id
            .clone()
    });
    assert_eq!(sessions, ["voice-1", "voice-1", "voice-2"]);
}

#[test]
fn promotes_typed_realtime_input_but_not_other_user_messages() {
    let mut state = started_state();
    state.register_realtime_turn("realtime-turn");

    let typed = typed_message("typed into voice");
    let typed_id = typed.id.clone();
    let effects = state.observe(&completed_item_in(
        "realtime-turn",
        TurnItem::UserMessage(typed),
    ));
    assert_eq!(
        contents(effects),
        vec![RealtimeItemContent::BemItemPromoted {
            turn_id: "realtime-turn".to_string(),
            item_id: typed_id,
            presentation: BemItemPresentation::WholeItem,
        }]
    );

    let other = completed_item(TurnItem::UserMessage(typed_message("ordinary turn input")));
    assert!(state.observe(&other).items.is_empty());
}

fn committed(item_id: &str, previous_item_id: RealtimePreviousItem) -> RealtimeEvent {
    RealtimeEvent::InputAudioCommitted {
        item_id: item_id.to_string(),
        previous_item_id,
    }
}

fn reply_added(item_id: &str, previous_item_id: &str) -> RealtimeEvent {
    RealtimeEvent::ConversationItemAdded {
        item_id: item_id.to_string(),
        previous_item_id: RealtimePreviousItem::Item(previous_item_id.to_string()),
        kind: RealtimeItemKind::AssistantMessage,
    }
}

fn keyed_delta(role: RealtimeTranscriptRole, item_id: &str, delta: &str) -> RealtimeEvent {
    let delta = RealtimeTranscriptDelta {
        delta: delta.to_string(),
        item_id: Some(item_id.to_string()),
    };
    match role {
        RealtimeTranscriptRole::User => RealtimeEvent::InputTranscriptDelta(delta),
        RealtimeTranscriptRole::Assistant => RealtimeEvent::OutputTranscriptDelta(delta),
    }
}

fn keyed_done(role: RealtimeTranscriptRole, item_id: &str, text: &str) -> RealtimeEvent {
    let done = RealtimeTranscriptDone {
        text: text.to_string(),
        item_id: Some(item_id.to_string()),
    };
    match role {
        RealtimeTranscriptRole::User => RealtimeEvent::InputTranscriptDone(done),
        RealtimeTranscriptRole::Assistant => RealtimeEvent::OutputTranscriptDone(done),
    }
}

fn said(items: &[RealtimeItem]) -> Vec<(RealtimeTranscriptRole, String)> {
    items
        .iter()
        .filter_map(|item| match &item.content {
            RealtimeItemContent::TranscriptSegment { role, text, .. } => {
                Some((*role, text.clone()))
            }
            _ => None,
        })
        .collect()
}

use RealtimeTranscriptRole::Assistant;
use RealtimeTranscriptRole::User;

#[test]
fn a_reply_that_arrives_before_the_users_transcript_keeps_the_conversation_order() {
    let mut state = started_state();
    let user_line = observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    assert_eq!(said(&user_line.started_items), vec![(User, String::new())]);
    let reply_line = observe_realtime(&mut state, reply_added("a1", "u1"));
    assert_eq!(
        said(&reply_line.started_items),
        vec![(Assistant, String::new())]
    );

    let stream = observe_realtime(&mut state, keyed_delta(Assistant, "a1", "Hi there."))
        .transcript_stream
        .expect("reply stream");
    assert_eq!(stream.started_item, None);
    assert_eq!(stream.item_id, reply_line.started_items[0].id);
    let held = observe_realtime(&mut state, keyed_done(Assistant, "a1", "Hi there."));
    assert_eq!(said(&held.items), vec![]);

    observe_realtime(&mut state, keyed_delta(User, "u1", "Hello."));
    let stored = observe_realtime(&mut state, keyed_done(User, "u1", "Hello."));
    assert_eq!(
        said(&stored.items),
        vec![
            (User, "Hello.".to_string()),
            (Assistant, "Hi there.".to_string())
        ]
    );
    assert_eq!(stored.items[0].id, user_line.started_items[0].id);
}

#[test]
fn overlapping_turns_with_identical_speech_stay_tied_to_their_items() {
    let mut state = started_state();
    observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    observe_realtime(&mut state, reply_added("a1", "u1"));
    observe_realtime(
        &mut state,
        committed("u2", RealtimePreviousItem::Item("a1".to_string())),
    );
    observe_realtime(&mut state, reply_added("a2", "u2"));

    let mut stored = Vec::new();
    for event in [
        keyed_done(Assistant, "a2", "Second reply."),
        keyed_done(User, "u2", "Stop."),
        keyed_done(Assistant, "a1", "First reply."),
        keyed_done(User, "u1", "Stop."),
    ] {
        stored.extend(observe_realtime(&mut state, event).items);
    }
    assert_eq!(
        said(&stored),
        vec![
            (User, "Stop.".to_string()),
            (Assistant, "First reply.".to_string()),
            (User, "Stop.".to_string()),
            (Assistant, "Second reply.".to_string()),
        ]
    );
}

#[test]
fn known_lines_are_stored_at_close_when_an_earlier_transcript_never_finishes() {
    let mut state = started_state();
    observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    observe_realtime(&mut state, reply_added("a1", "u1"));
    let held = observe_realtime(&mut state, keyed_done(Assistant, "a1", "Hi there."));
    assert_eq!(said(&held.items), vec![]);

    let closed = state.observe(&EventMsg::RealtimeConversationClosed(
        RealtimeConversationClosedEvent {
            realtime_session_id: None,
            reason: None,
        },
    ));
    assert_eq!(
        said(&closed.items),
        vec![(Assistant, "Hi there.".to_string())]
    );
}

#[test]
fn a_reply_cancelled_before_any_text_does_not_hold_back_later_lines() {
    let mut state = started_state();
    observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    observe_realtime(&mut state, keyed_done(User, "u1", "Hello."));
    observe_realtime(&mut state, reply_added("a1", "u1"));
    observe_realtime(
        &mut state,
        RealtimeEvent::AudioOutputStarted(
            codex_protocol::realtime_playback::RealtimeAudioPosition {
                response_id: "response".to_string(),
                item_id: "a1".to_string(),
                content_index: 0,
            },
        ),
    );
    observe_realtime(
        &mut state,
        RealtimeEvent::ConversationItemDone {
            item_id: "a1".to_string(),
        },
    );
    observe_realtime(
        &mut state,
        committed("u2", RealtimePreviousItem::Item("a1".to_string())),
    );
    let stored = observe_realtime(&mut state, keyed_done(User, "u2", "Again."));
    assert_eq!(said(&stored.items), vec![(User, "Again.".to_string())]);
}

#[test]
fn a_failed_transcription_releases_the_lines_after_it() {
    let mut state = started_state();
    observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    observe_realtime(&mut state, reply_added("a1", "u1"));
    observe_realtime(&mut state, keyed_done(Assistant, "a1", "Sorry?"));
    let released = observe_realtime(
        &mut state,
        RealtimeEvent::InputTranscriptFailed {
            item_id: "u1".to_string(),
        },
    );
    assert_eq!(
        said(&released.items),
        vec![(Assistant, "Sorry?".to_string())]
    );
}

#[test]
fn repeated_announcements_are_ignored_and_items_that_are_not_speech_keep_the_chain() {
    let mut state = started_state();
    let first = observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    let repeated = observe_realtime(
        &mut state,
        RealtimeEvent::ConversationItemAdded {
            item_id: "u1".to_string(),
            previous_item_id: RealtimePreviousItem::First,
            kind: RealtimeItemKind::UserSpeech,
        },
    );
    assert_eq!(first.started_items.len(), 1);
    assert_eq!(repeated.started_items, vec![]);

    let tool_call = observe_realtime(
        &mut state,
        RealtimeEvent::ConversationItemAdded {
            item_id: "f1".to_string(),
            previous_item_id: RealtimePreviousItem::Item("u1".to_string()),
            kind: RealtimeItemKind::Other,
        },
    );
    assert_eq!(tool_call.started_items, vec![]);
    let reply = observe_realtime(&mut state, reply_added("a1", "f1"));
    assert_eq!(said(&reply.started_items), vec![(Assistant, String::new())]);

    observe_realtime(&mut state, keyed_done(User, "u1", "Look it up."));
    let stored = observe_realtime(&mut state, keyed_done(Assistant, "a1", "Found it."));
    assert_eq!(
        said(&stored.items),
        vec![(Assistant, "Found it.".to_string())]
    );
}

#[test]
fn a_message_from_jt_that_holds_audio_is_not_speech() {
    let mut state = started_state();
    observe_realtime(
        &mut state,
        RealtimeEvent::ConversationItemAdded {
            item_id: "t1".to_string(),
            previous_item_id: RealtimePreviousItem::First,
            kind: RealtimeItemKind::UserMessage,
        },
    );
    observe_realtime(
        &mut state,
        committed("u1", RealtimePreviousItem::Item("t1".to_string())),
    );
    assert_eq!(
        state.compaction_items().pending,
        vec![("u1".to_string(), User)]
    );
}

#[test]
fn text_for_an_unknown_item_falls_back_to_arrival_order() {
    let mut state = started_state();
    let stream = observe_realtime(&mut state, keyed_delta(Assistant, "ghost", "Hello."))
        .transcript_stream
        .expect("arrival-order stream");
    assert!(stream.started_item.is_some());
    let stored = observe_realtime(&mut state, keyed_done(Assistant, "ghost", "Hello."));
    assert_eq!(said(&stored.items), vec![(Assistant, "Hello.".to_string())]);
}

#[test]
fn text_that_arrives_before_its_place_is_known_takes_the_next_place() {
    let mut state = started_state();
    let unplaced = observe_realtime(&mut state, reply_added("a1", "never-seen"));
    assert_eq!(unplaced.started_items, vec![]);

    let effects = observe_realtime(&mut state, keyed_delta(Assistant, "a1", "Hello."));
    assert_eq!(
        said(&effects.started_items),
        vec![(Assistant, String::new())]
    );
    let stored = observe_realtime(&mut state, keyed_done(Assistant, "a1", "Hello."));
    assert_eq!(said(&stored.items), vec![(Assistant, "Hello.".to_string())]);
}

#[test]
fn a_tool_call_splits_an_ordered_reply_without_replaying_its_final_text() {
    let mut state = started_state();
    observe_realtime(&mut state, committed("u1", RealtimePreviousItem::First));
    observe_realtime(&mut state, keyed_done(User, "u1", "Look it up."));
    observe_realtime(&mut state, reply_added("a1", "u1"));
    observe_realtime(
        &mut state,
        RealtimeEvent::AudioOutputStarted(
            codex_protocol::realtime_playback::RealtimeAudioPosition {
                response_id: "response".to_string(),
                item_id: "a1".to_string(),
                content_index: 0,
            },
        ),
    );
    observe_realtime(&mut state, keyed_delta(Assistant, "a1", "Before tool. "));

    let split = state.observe(&completed_item(dynamic_tool_call(
        "successful-tool",
        DynamicToolCallStatus::Completed,
    )));
    assert_eq!(
        said(&split.items),
        vec![(Assistant, "Before tool. ".to_string())]
    );
    assert!(matches!(
        split.items[1].content,
        RealtimeItemContent::BemItemPromoted { .. }
    ));

    let after = observe_realtime(&mut state, keyed_delta(Assistant, "a1", "After tool."))
        .transcript_stream
        .expect("continued stream");
    assert_ne!(
        after.started_item.as_ref().map(|item| &item.id),
        Some(&split.items[0].id)
    );
    assert!(after.started_item.is_some());
    let stored = observe_realtime(
        &mut state,
        keyed_done(Assistant, "a1", "Before tool. After tool."),
    );
    assert_eq!(
        said(&stored.items),
        vec![(Assistant, "After tool.".to_string())]
    );
}

fn voice_session_origin(model: &str) -> EntryOrigin {
    EntryOrigin {
        runtime: codex_history::entry::EntryRuntime::Voice,
        provider: "openai".to_string(),
        api: "openai-realtime".to_string(),
        model: model.to_string(),
        base_url_hash: Some("endpoint".to_string()),
        session_hash: Some("session".to_string()),
    }
}

/// Spoken transcripts belong to the voice session that produced them, in the stored line and
/// in the entries history receives; a start that replaces the session's model relabels what
/// follows.
#[test]
fn transcripts_carry_their_voice_session_origin() {
    let mut state = RealtimeHistoryState::default();
    let start = |model: &str| {
        EventMsg::RealtimeConversationStarted(RealtimeConversationStartedEvent {
            realtime_session_id: Some("voice-1".to_string()),
            origin: Some(voice_session_origin(model)),
            ..Default::default()
        })
    };
    state.observe(&start("gpt-realtime-a"));
    let said = |state: &mut RealtimeHistoryState, text: &str| {
        observe_realtime(
            state,
            RealtimeEvent::InputTranscriptDone(RealtimeTranscriptDone {
                item_id: None,
                text: text.to_string(),
            }),
        )
        .items
        .into_iter()
        .filter_map(|item| match item.content {
            RealtimeItemContent::TranscriptSegment { origin, .. } => Some(origin),
            _ => None,
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(
        said(&mut state, "first"),
        vec![voice_session_origin("gpt-realtime-a")]
    );
    state.observe(&start("gpt-realtime-b"));
    assert_eq!(
        said(&mut state, "second"),
        vec![voice_session_origin("gpt-realtime-b")]
    );
    assert_eq!(
        state
            .take_pending_context()
            .into_iter()
            .map(|entry| entry.origin)
            .collect::<Vec<_>>(),
        vec![
            voice_session_origin("gpt-realtime-a"),
            voice_session_origin("gpt-realtime-b")
        ]
    );
}

fn response_created(request_id: &str) -> RealtimeEvent {
    RealtimeEvent::ResponseCreated(codex_protocol::protocol::RealtimeResponseCreated {
        response_id: Some(format!("resp_{request_id}")),
        request_id: Some(request_id.to_string()),
    })
}

fn response_done(request_id: &str) -> RealtimeEvent {
    RealtimeEvent::ResponseDone(codex_protocol::protocol::RealtimeResponseDone {
        status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
        function_call: false,
        response_id: Some(format!("resp_{request_id}")),
        total_tokens: None,
    })
}

#[test]
fn voice_speaking_reasonings_answer_is_shown_but_not_recorded_again() {
    let mut state = started_state();
    observe_realtime(&mut state, response_created("jt-1-answer:answer_1"));
    observe_realtime(&mut state, reply_added("a1", "say_1"));
    observe_realtime(&mut state, keyed_delta(Assistant, "a1", "Forty-two."));
    observe_realtime(&mut state, response_done("jt-1-answer:answer_1"));
    // Its transcript can finish after the response; the item still speaks the answer.
    let spoken = observe_realtime(&mut state, keyed_done(Assistant, "a1", "Forty-two."));
    assert_eq!(
        said(&spoken.items),
        vec![(Assistant, "Forty-two.".to_string())]
    );
    assert!(matches!(
        spoken.items[0].content,
        RealtimeItemContent::TranscriptSegment {
            reasoning_answer: true,
            ..
        }
    ));
    assert_eq!(transcript_entry(&spoken.items[0]), None);
    assert_eq!(state.take_pending_context(), Vec::new());
    assert_eq!(
        state.compaction_items().completed,
        vec![("a1".to_string(), vec!["answer_1".to_string()])],
        "compaction must cover the spoken copy when it summarizes the canonical answer"
    );

    // Voice's own reply afterwards is part of the conversation.
    observe_realtime(&mut state, response_created("jt-2"));
    observe_realtime(&mut state, reply_added("a2", "a1"));
    observe_realtime(&mut state, keyed_delta(Assistant, "a2", "Anything else?"));
    let own = observe_realtime(&mut state, keyed_done(Assistant, "a2", "Anything else?"));
    assert_eq!(
        said(&own.items),
        vec![(Assistant, "Anything else?".to_string())]
    );
    assert_eq!(state.take_pending_context().len(), 1);
}

fn started_item(item: TurnItem) -> EventMsg {
    EventMsg::ItemStarted(ItemStartedEvent {
        thread_id: ThreadId::new(),
        turn_id: "turn-1".to_string(),
        item,
        started_at_ms: 0,
    })
}

fn jt_tool_call(id: &str, status: ToolCallStatus) -> TurnItem {
    TurnItem::ToolCall(ToolCallItem {
        id: id.to_string(),
        namespace: None,
        tool: "open_app".to_string(),
        arguments: serde_json::json!({"name": "Notes"}),
        status,
        result: None,
        success: None,
        error: None,
        duration: None,
    })
}

#[test]
fn a_tool_jt_calls_shows_from_its_start_between_the_lines_around_it() {
    let mut state = started_state();
    let before = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "Opening it. ".to_string(),
            item_id: None,
        }),
    )
    .transcript_stream
    .expect("the line before the call");

    let items = state
        .observe(&started_item(jt_tool_call(
            "open-1",
            ToolCallStatus::InProgress,
        )))
        .items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].id, before.item_id);
    assert_eq!(
        items[1].content,
        RealtimeItemContent::BemItemPromoted {
            turn_id: "turn-1".to_string(),
            item_id: "open-1".to_string(),
            presentation: BemItemPresentation::WholeItem,
        }
    );
    // Its end updates the same row; it is not placed again.
    assert!(
        state
            .observe(&completed_item(jt_tool_call(
                "open-1",
                ToolCallStatus::Failed
            )))
            .items
            .is_empty()
    );
    let after = observe_realtime(
        &mut state,
        RealtimeEvent::OutputTranscriptDelta(RealtimeTranscriptDelta {
            delta: "Done.".to_string(),
            item_id: None,
        }),
    )
    .transcript_stream
    .expect("the line after the call");
    assert_ne!(before.item_id, after.item_id);
}

#[test]
fn mcp_calls_show_from_their_start() {
    let mut state = started_state();
    let mcp: McpToolCallItem = serde_json::from_value(serde_json::json!({
        "id": "mcp-1",
        "server": "notes",
        "tool": "search",
        "arguments": {},
        "status": "inProgress",
    }))
    .expect("an MCP call item");
    assert_eq!(
        contents(state.observe(&started_item(TurnItem::McpToolCall(mcp)))),
        vec![RealtimeItemContent::BemItemPromoted {
            turn_id: "turn-1".to_string(),
            item_id: "mcp-1".to_string(),
            presentation: BemItemPresentation::WholeItem,
        }]
    );
}

#[test]
fn tool_calls_outside_voice_are_not_placed() {
    let mut state = RealtimeHistoryState::default();
    assert!(
        state
            .observe(&started_item(jt_tool_call(
                "open-1",
                ToolCallStatus::InProgress
            )))
            .items
            .is_empty()
    );
}
