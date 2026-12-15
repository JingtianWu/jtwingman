use super::VoiceTurnHold;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeItemKind;
use codex_protocol::protocol::RealtimePreviousItem;
use codex_protocol::protocol::RealtimeTranscriptDone;
use codex_protocol::protocol::RealtimeVoiceTurn;
use pretty_assertions::assert_eq;

fn started() -> RealtimeEvent {
    RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Started)
}

fn released() -> RealtimeEvent {
    RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
        reply_requested: true,
        discarded: false,
    })
}

fn discarded() -> RealtimeEvent {
    RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::Ended {
        reply_requested: false,
        discarded: true,
    })
}

fn committed(id: &str) -> RealtimeEvent {
    RealtimeEvent::InputAudioCommitted {
        item_id: id.to_string(),
        previous_item_id: RealtimePreviousItem::default(),
    }
}

fn user_item(id: &str) -> RealtimeEvent {
    RealtimeEvent::ConversationItemAdded {
        item_id: id.to_string(),
        previous_item_id: RealtimePreviousItem::default(),
        kind: RealtimeItemKind::UserMessage,
    }
}

fn transcript(id: &str, text: &str) -> RealtimeEvent {
    RealtimeEvent::InputTranscriptDone(RealtimeTranscriptDone {
        text: text.to_string(),
        item_id: Some(id.to_string()),
    })
}

fn admit_all(hold: &mut VoiceTurnHold, events: Vec<RealtimeEvent>) -> Vec<RealtimeEvent> {
    events
        .into_iter()
        .flat_map(|event| hold.admit(event))
        .collect()
}

#[test]
fn released_turn_delivers_its_speech_in_order_at_the_end() {
    let mut hold = VoiceTurnHold::default();

    let during = admit_all(
        &mut hold,
        vec![
            started(),
            committed("a"),
            user_item("a"),
            transcript("a", "Hey"),
        ],
    );
    assert_eq!(during, Vec::new());

    let at_end = hold.admit(released());
    assert_eq!(
        at_end,
        vec![
            committed("a"),
            user_item("a"),
            transcript("a", "Hey"),
            released()
        ]
    );
    // A transcript that arrives after release is delivered at once.
    assert_eq!(
        hold.admit(transcript("a", "Hey there")),
        vec![transcript("a", "Hey there")]
    );
}

#[test]
fn discarded_turn_never_delivers_its_speech_even_late() {
    let mut hold = VoiceTurnHold::default();
    let delivered = admit_all(
        &mut hold,
        vec![
            started(),
            committed("a"),
            transcript("a", "never mind"),
            discarded(),
            transcript("a", "never mind, late"),
        ],
    );
    assert_eq!(delivered, vec![discarded()]);
}

#[test]
fn late_transcript_of_a_released_turn_is_not_held_by_a_newer_turn() {
    let mut hold = VoiceTurnHold::default();
    admit_all(&mut hold, vec![started(), committed("a"), released()]);

    let delivered = admit_all(
        &mut hold,
        vec![
            started(),
            transcript("a", "first"),
            committed("b"),
            discarded(),
        ],
    );
    assert_eq!(delivered, vec![transcript("a", "first"), discarded()]);
}

#[test]
fn a_press_before_the_previous_turn_ends_keeps_each_turns_speech_apart() {
    let mut hold = VoiceTurnHold::default();
    // The second press begins before the first turn's end reaches the fanout; the
    // server only processes the second turn's audio after the first turn ended.
    let delivered = admit_all(
        &mut hold,
        vec![
            started(),
            committed("a"),
            started(),
            released(),
            committed("b"),
            discarded(),
        ],
    );
    assert_eq!(delivered, vec![committed("a"), released(), discarded()]);
}

#[test]
fn speech_outside_push_to_talk_turns_passes_through() {
    let mut hold = VoiceTurnHold::default();
    let events = vec![committed("a"), user_item("a"), transcript("a", "hello")];
    assert_eq!(admit_all(&mut hold, events.clone()), events);
}
