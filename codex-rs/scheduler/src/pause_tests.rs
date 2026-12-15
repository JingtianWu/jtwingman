use pretty_assertions::assert_eq;

use super::*;

const T0: i64 = 1_800_000_000_000;

#[test]
fn pausing_and_resuming_are_idempotent_and_keep_reason_and_time() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path();
    assert_eq!((is_paused(folder), pause_state(folder)), (false, None));

    let paused = pause(folder, Some("deploy window"), T0).unwrap();
    let expected = PauseState {
        reason: Some("deploy window".to_string()),
        paused_at: Some(T0),
        paused_work: Vec::new(),
    };
    assert_eq!(paused, expected);
    assert!(is_paused(folder));
    // The file holds the reason and the time, in JT's own shape.
    let kept: serde_json::Value =
        serde_json::from_slice(&std::fs::read(folder.join("paused")).unwrap()).unwrap();
    assert_eq!(
        kept,
        serde_json::json!({ "reason": "deploy window", "pausedAt": T0, "pausedWork": [] })
    );

    // Pausing again keeps the pause as it was.
    assert_eq!(pause(folder, Some("again"), T0 + 1_000).unwrap(), expected);
    // The work the switch paused is kept with it.
    keep_paused_work(folder, vec!["dlg_1".to_string()]).unwrap();
    let with_work = PauseState {
        paused_work: vec!["dlg_1".to_string()],
        ..expected
    };
    assert_eq!(pause_state(folder), Some(with_work.clone()));

    // Resuming answers what the switch said, once.
    assert_eq!(resume(folder).unwrap(), Some(with_work));
    assert_eq!((is_paused(folder), pause_state(folder)), (false, None));
    assert!(!folder.join("paused").exists());
    assert_eq!(resume(folder).unwrap(), None);
    // With nothing paused, there is no work to keep.
    keep_paused_work(folder, vec!["dlg_2".to_string()]).unwrap();
    assert!(!is_paused(folder));
}

#[test]
fn an_empty_or_corrupt_pause_file_still_pauses() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path();
    for written in ["", "not json", "{\"reason\": 5}"] {
        std::fs::write(folder.join("paused"), written).unwrap();
        assert_eq!(
            (is_paused(folder), pause_state(folder)),
            (true, Some(PauseState::default())),
            "{written:?}"
        );
        // Pausing keeps it paused; resuming lifts it.
        assert!(pause(folder, Some("now"), T0).is_ok());
        assert!(is_paused(folder));
        assert_eq!(resume(folder).unwrap(), Some(PauseState::default()));
        assert!(!is_paused(folder));
    }
}

#[test]
fn the_pause_is_read_from_the_data_folder_each_time() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path();
    assert!(!is_paused(folder));
    assert!(!check_paused(folder, "the scheduler"));

    // Another process, or the user by hand, pauses everything: it holds at once.
    std::fs::write(
        folder.join("paused"),
        r#"{ "reason": "by hand", "pausedAt": 1800000000000 }"#,
    )
    .unwrap();
    assert!(is_paused(folder));
    assert!(check_paused(folder, "the scheduler"));
    assert_eq!(
        pause_state(folder),
        Some(PauseState {
            reason: Some("by hand".to_string()),
            paused_at: Some(T0),
            paused_work: Vec::new(),
        })
    );

    // And resumes it the same way.
    std::fs::remove_file(folder.join("paused")).unwrap();
    assert!(!is_paused(folder));
    assert!(!check_paused(folder, "the scheduler"));
}

#[test]
fn each_change_of_the_switch_is_marked_for_this_process() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path();
    let mut changes = pause_changes(folder);
    let mut marked = || {
        let marked = changes.has_changed().unwrap();
        changes.mark_unchanged();
        marked
    };

    pause(folder, None, T0).unwrap();
    let paused = marked();
    // Pausing what is already paused changes nothing.
    pause(folder, None, T0 + 1_000).unwrap();
    let paused_again = marked();
    keep_paused_work(folder, vec!["dlg_1".to_string()]).unwrap();
    let kept = marked();
    resume(folder).unwrap();
    let resumed = marked();
    // Nothing was paused, so nothing changes.
    resume(folder).unwrap();
    let resumed_again = marked();

    assert_eq!(
        (paused, paused_again, kept, resumed, resumed_again),
        (true, false, true, true, false)
    );
}
