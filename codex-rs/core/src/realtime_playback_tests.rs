use codex_voice_test_support::fake::FakeVoiceSession;
use codex_voice_test_support::fake::VoiceCommand;
use pretty_assertions::assert_eq;

use super::*;

fn position(response_id: &str) -> RealtimeAudioPosition {
    RealtimeAudioPosition {
        response_id: response_id.to_string(),
        item_id: format!("{response_id}_item"),
        content_index: 0,
    }
}

#[tokio::test]
async fn the_voice_session_learns_how_much_of_each_part_was_heard() {
    let mut playback = RealtimePlayback::default();
    for response in ["heard", "cut"] {
        playback.observe(&RealtimeEvent::AudioOutputStarted(position(response)));
    }
    assert!(!playback.is_idle(), "rotation waits for playback receipts");
    let voice = FakeVoiceSession::default();
    let report = |response: &str, outcome| RealtimePlaybackItem {
        position: position(response),
        played_frames: 0,
        outcome,
    };
    playback
        .apply(
            vec![
                report("heard", RealtimePlaybackOutcome::Completed),
                report("cut", RealtimePlaybackOutcome::Interrupted),
            ],
            &voice,
        )
        .await
        .expect("applied");
    assert!(playback.is_idle());
    assert_eq!(
        voice.take_commands(),
        vec![
            VoiceCommand::PlaybackFinished(voice_position(&position("heard"))),
            VoiceCommand::Truncate(voice_position(&position("cut")), 0),
        ]
    );
}
