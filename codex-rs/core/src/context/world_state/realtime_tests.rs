//! Covers the start and end of a voice conversation in reasoning's context.

use super::*;
use crate::context::world_state::WorldState;
use pretty_assertions::assert_eq;

fn rendered(world_state: &WorldState, previous: &super::super::WorldStateSnapshot) -> Vec<String> {
    world_state
        .render_diff(previous)
        .into_iter()
        .map(|fragment| fragment.render())
        .collect()
}

fn state(active: bool) -> WorldState {
    let mut world_state = WorldState::default();
    world_state.add_section(RealtimeState::new(active));
    world_state
}

#[test]
fn a_voice_conversation_starting_and_ending_is_told_once_each() {
    let idle = state(/*active*/ false);
    let talking = state(/*active*/ true);

    assert_eq!(rendered(&idle, &Default::default()), Vec::<String>::new());
    let started = rendered(&talking, &idle.snapshot());
    assert_eq!(started.len(), 1);
    assert!(started[0].starts_with("<realtime_conversation>\nRealtime conversation started."));
    assert!(started[0].contains("spoken to the user word for word"));
    assert_eq!(
        rendered(&talking, &talking.snapshot()),
        Vec::<String>::new()
    );
    let ended = rendered(&idle, &talking.snapshot());
    assert_eq!(ended.len(), 1);
    assert!(ended[0].starts_with("<realtime_conversation>\nRealtime conversation ended."));
}

#[test]
fn compacted_away_start_instructions_are_given_again_while_voice_runs() {
    let talking = state(/*active*/ true);
    let snapshot = talking.snapshot();
    let retained = ContextualUserFragment::into(RealtimeConversationInstructions { started: true });

    assert_eq!(
        talking
            .render_history_diff(Some(&snapshot), std::slice::from_ref(&retained))
            .len(),
        0
    );
    assert_eq!(
        talking
            .render_history_diff(Some(&snapshot), &[] as &[codex_history::entry::NewEntry])
            .into_iter()
            .map(|fragment| fragment.render())
            .collect::<Vec<_>>(),
        rendered(&talking, &Default::default())
    );
}
