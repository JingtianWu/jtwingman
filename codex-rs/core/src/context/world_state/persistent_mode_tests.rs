//! Covers retirement of persistent-mode instructions from recorded context.

use super::*;
use crate::context::world_state::WorldState;
use pretty_assertions::assert_eq;

#[test]
fn recorded_persistent_instructions_are_retired_once_with_a_snapshot() {
    let mut legacy_world_state = WorldState::default();
    legacy_world_state.add_section(PersistentModeState {
        instructions: "previous instructions".to_string(),
    });
    let mut previous = legacy_world_state.snapshot();
    let mut world_state = WorldState::default();
    world_state.add_section(PersistentModeState::default());

    for expected in [
        vec![ContextualUserFragment::into(PersistentModeState {
            instructions: REMOVAL_NOTICE.to_string(),
        })],
        Vec::new(),
    ] {
        assert_eq!(
            world_state
                .render_diff(&previous)
                .into_iter()
                .map(ContextualUserFragment::into_boxed_entry)
                .collect::<Vec<_>>(),
            expected,
        );
        previous = world_state.snapshot();
    }
}

#[test]
fn retained_persistent_instructions_are_retired_without_a_snapshot() {
    let retained = ContextualUserFragment::into(PersistentModeState {
        instructions: "previous instructions".to_string(),
    });
    let mut world_state = WorldState::default();
    world_state.add_section(PersistentModeState::default());
    assert_eq!(
        world_state
            .render_history_diff(/*previous*/ None, std::slice::from_ref(&retained))
            .into_iter()
            .map(ContextualUserFragment::into_boxed_entry)
            .collect::<Vec<_>>(),
        vec![ContextualUserFragment::into(PersistentModeState {
            instructions: REMOVAL_NOTICE.to_string(),
        })]
    );
}
