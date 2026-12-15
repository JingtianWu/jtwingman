use super::SharedRecovery;
use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputAudioSpeechStarted;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use pretty_assertions::assert_eq;

fn frame(value: u8) -> (RealtimeAudioFrame, Vec<u8>) {
    let pcm = vec![value; 4800];
    let frame = RealtimeAudioFrame {
        position: None,
        data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &pcm),
        sample_rate: 24_000,
        num_channels: 1,
        samples_per_channel: Some(2400),
        item_id: None,
    };
    (frame, pcm)
}

#[test]
fn input_during_an_always_listening_resend_waits_for_the_mode_to_return() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.begin_connection(
        RealtimeInputMode::AlwaysListening,
        RealtimeInputMode::AlwaysListening,
    );
    let (_, pcm) = frame(1);
    ledger.accept_frame(pcm);

    // The next connection judges that audio as a push-to-talk turn first.
    let connected = ledger.connection_input_mode(RealtimeInputMode::AlwaysListening);
    assert_eq!(connected, RealtimeInputMode::PushToTalk);
    let resend = ledger.begin_connection(RealtimeInputMode::AlwaysListening, connected);
    assert_eq!(resend.turns.len(), 1);
    assert!(ledger.holding_input());

    let (held, pcm) = frame(2);
    assert!(ledger.hold_frame(held.clone(), pcm).is_ok());
    ledger.observe(
        resend.connection,
        &RealtimeEvent::InputAudioSpeechStarted(RealtimeInputAudioSpeechStarted {
            item_id: Some("item_1".to_string()),
            audio_start_ms: Some(0),
        }),
    );

    let resolution = ledger.resolve(resend.connection);
    assert_eq!(
        resolution.map(|resolution| (resolution.input_mode, resolution.released)),
        Some((Some(RealtimeInputMode::AlwaysListening), vec![held]))
    );
    assert!(!ledger.holding_input());
}

#[test]
fn frames_are_refused_when_voice_is_off() {
    let recovery = SharedRecovery::new();
    let (held, pcm) = frame(1);
    assert!(recovery.lock().hold_frame(held, pcm).is_err());
}

#[test]
fn speaking_reasonings_answer_answers_the_input_it_was_for() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let generation = ledger.accept_text();
    let request_id = super::answer_request_id(ledger.request_id(Some(generation)), "answer_1");
    assert_eq!(super::spoken_answer(&request_id), Some("answer_1"));

    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_answer".to_string()),
            request_id: Some(request_id),
        },
    );
    ledger.response_done(
        connection,
        &codex_protocol::protocol::RealtimeResponseDone {
            status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
            function_call: false,
            response_id: Some("resp_answer".to_string()),
            total_tokens: None,
        },
        /*has_audio*/ false,
    );
    assert!(!ledger.asks_for(generation));
}

#[test]
fn rotation_waits_for_speech_to_be_recorded_and_preserves_the_chosen_mode() {
    let shared = SharedRecovery::new();
    let mut ledger = shared.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    assert_eq!(
        ledger.rotation_mode(),
        Some(RealtimeInputMode::AlwaysListening)
    );
    ledger.observe(
        connection,
        &RealtimeEvent::InputAudioSpeechStarted(RealtimeInputAudioSpeechStarted {
            item_id: Some("speech".to_string()),
            audio_start_ms: Some(0),
        }),
    );
    assert_eq!(ledger.rotation_mode(), None);
    ledger.observe(
        connection,
        &RealtimeEvent::InputAudioCommitted {
            item_id: "speech".to_string(),
            previous_item_id: codex_protocol::protocol::RealtimePreviousItem::First,
        },
    );
    assert_eq!(ledger.rotation_mode(), None);
    ledger.speech_recorded(connection, "speech");
    // The reply is still owed after transcription.
    assert_eq!(ledger.rotation_mode(), None);
    assert!(
        ledger
            .accept_voice_turn(
                codex_protocol::protocol::RealtimeVoiceTurnAction::Stop,
                /*connected*/ true
            )
            .is_ok()
    );
    ledger.set_input_mode(connection, RealtimeInputMode::PushToTalk);
    assert_eq!(ledger.rotation_mode(), Some(RealtimeInputMode::PushToTalk));
    ledger.rotated();
    assert_eq!(ledger.rotation_mode(), Some(RealtimeInputMode::PushToTalk));
}

/// News the user has not heard joins the reply to their newer input; once heard, it is done.
#[test]
fn unheard_news_joins_the_users_next_reply_and_heard_news_is_done() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let news = ledger.accept_report();
    assert!(ledger.reports(news));
    // The user speaks before the news is heard: their reply gives it.
    let spoken = ledger.accept_text();
    assert!(ledger.merges_report(spoken) && !ledger.reports(spoken));
    // That reply is heard: the news with it.
    let request_id = ledger.request_id(Some(spoken));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_user".to_string()),
            request_id: Some(request_id),
        },
    );
    ledger.response_done(
        connection,
        &codex_protocol::protocol::RealtimeResponseDone {
            status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
            function_call: false,
            response_id: Some("resp_user".to_string()),
            total_tokens: None,
        },
        /*has_audio*/ false,
    );
    let later = ledger.accept_text();
    assert!(!ledger.merges_report(later));

    // News whose report was heard is done too.
    let heard = ledger.accept_report();
    let request_id = ledger.request_id(Some(heard));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_news".to_string()),
            request_id: Some(request_id),
        },
    );
    ledger.response_done(
        connection,
        &codex_protocol::protocol::RealtimeResponseDone {
            status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
            function_call: false,
            response_id: Some("resp_news".to_string()),
            total_tokens: None,
        },
        /*has_audio*/ false,
    );
    let after = ledger.accept_text();
    assert!(!ledger.merges_report(after));
}

/// A press that cuts off news before the user heard it keeps the news for the reply to their
/// next input, where a typed reply it cuts off is dropped.
#[test]
fn a_press_keeps_unheard_news_for_the_next_reply() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let news = ledger.accept_report();
    assert!(ledger.asks_for(news));
    assert!(
        ledger
            .accept_voice_turn(RealtimeVoiceTurnAction::Begin, /*connected*/ true)
            .is_ok()
    );
    assert!(!ledger.asks_for(news), "no separate report after the press");
    let spoken = ledger.accept_text();
    assert!(ledger.merges_report(spoken));
}

#[test]
fn repeated_stops_keep_unheard_news() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.accept_report();
    for _ in 0..2 {
        assert!(
            ledger
                .accept_voice_turn(RealtimeVoiceTurnAction::Stop, /*connected*/ true)
                .is_ok()
        );
    }
    let input = ledger.accept_text();
    assert!(ledger.merges_report(input));
}

#[test]
fn ending_voice_drops_held_news() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.accept_report();
    assert!(
        ledger
            .accept_voice_turn(RealtimeVoiceTurnAction::Stop, /*connected*/ true)
            .is_ok()
    );
    ledger.end_session();
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let input = ledger.accept_text();
    assert!(!ledger.merges_report(input));
}

#[test]
fn later_news_still_waits_for_the_user_after_a_stop() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.accept_report();
    assert!(
        ledger
            .accept_voice_turn(RealtimeVoiceTurnAction::Stop, /*connected*/ true)
            .is_ok()
    );
    let later = ledger.accept_report();
    assert!(
        !ledger.asks_for(later),
        "a new report must not undo the interruption"
    );
    let input = ledger.accept_text();
    assert!(ledger.merges_report(input));
}

#[test]
fn a_silent_press_does_not_release_held_news() {
    for ending in [
        RealtimeVoiceTurnAction::End,
        RealtimeVoiceTurnAction::Discard,
    ] {
        let recovery = SharedRecovery::new();
        let mut ledger = recovery.lock();
        let connection = ledger
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
            .connection;
        ledger.accept_report();
        assert!(
            ledger
                .accept_voice_turn(RealtimeVoiceTurnAction::Stop, /*connected*/ true)
                .is_ok()
        );
        ledger.accept_report();
        assert!(
            ledger
                .accept_voice_turn(RealtimeVoiceTurnAction::Begin, /*connected*/ true)
                .is_ok()
        );
        assert!(ledger.accept_voice_turn(ending, /*connected*/ true).is_ok());
        let resolution = ledger.resolve(connection).expect("the key turn ended");
        assert!(
            !resolution.reply_requested,
            "silence is not a new request from the user"
        );
        let input = ledger.accept_text();
        assert!(ledger.merges_report(input));
    }
}

#[test]
fn waiting_for_the_user_keeps_news_they_have_not_heard() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.accept_report();
    let input = ledger.accept_text();
    let mut steps = crate::realtime_conversation::voice_steps::VoiceSteps::new();
    steps.new_input(input);
    steps.admit(codex_voice::WAIT_FOR_USER_TOOL_NAME, "wait");
    ledger.steps = Some(steps);
    ledger.voice_step_finished("wait", crate::session::thinking_steps::ToolEnd::Succeeded);
    assert!(
        !ledger.asks_for(input),
        "the user's input is settled silently"
    );
    let next = ledger.accept_text();
    assert!(ledger.merges_report(next), "the unheard news is still owed");
}

#[test]
fn news_refused_again_is_still_owed_after_the_users_reply() {
    let shared = SharedRecovery::new();
    let mut ledger = shared.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    let call = crate::executor_notices::WorkCall::of(&record);
    let report = ledger.accept_report();
    ledger.keep_refused_news(call.clone(), "Finished".to_string(), Some(report));
    let user = ledger.accept_text();
    assert!(ledger.merges_report(user));
    // The provider refuses the retry as well, but the user's own question is answered.
    ledger.keep_refused_news(call, "Finished".to_string(), /*generation*/ None);
    let request_id = ledger.request_id(Some(user));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("answer".to_string()),
            request_id: Some(request_id),
        },
    );
    ledger.response_done(
        connection,
        &codex_protocol::protocol::RealtimeResponseDone {
            response_id: Some("answer".to_string()),
            status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
            function_call: false,
            total_tokens: None,
        },
        /*has_audio*/ false,
    );
    let next = ledger.accept_text();
    assert!(
        ledger.merges_report(next),
        "the user's answer did not deliver the refused news"
    );
}

#[test]
fn each_connection_starts_fast_thinkings_reply_afresh_and_keeps_the_turn() {
    use super::super::voice_steps::Admission;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    // A call answered without a reply leaves the reply's calls behind.
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(/*generation*/ 1);
    assert_eq!(steps.admit("remain_silent", "silent_1"), Admission::Run);

    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let steps = ledger.steps.as_mut().unwrap();
    assert_eq!(steps.admit("remain_silent", "silent_2"), Admission::Run);

    // A replacement is a new connection too.
    ledger.rotated();
    let steps = ledger.steps.as_mut().unwrap();
    assert_eq!(steps.admit("remain_silent", "silent_3"), Admission::Run);

    // The turn's step goes on: a report step stays tool-free on the next connection.
    steps.report_work(/*generation*/ 2);
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let steps = ledger.steps.as_mut().unwrap();
    assert!(matches!(
        steps.kind(),
        crate::session::thinking_steps::StepKind::Report { .. }
    ));
}

#[test]
fn slow_thinkings_quiet_end_settles_the_request_handed_to_it() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let generation = ledger.accept_text();
    // Slow thinking's quiet end answers only a request that was handed to it.
    ledger.thinking_ended_quietly(&["deeper".to_string()]);
    assert!(ledger.asks_for(generation));

    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(generation);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "deeper");
    ledger.voice_step_finished("deeper", ToolEnd::Succeeded);
    assert!(ledger.asks_for(generation));

    ledger.thinking_ended_quietly(&["deeper".to_string()]);
    assert!(!ledger.asks_for(generation));
    let resend =
        ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    assert_eq!(resend.reask, None);
}

#[test]
fn a_hand_over_finishing_after_reconnect_can_still_settle_its_input() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let generation = ledger.accept_text();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(generation);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "deeper");
    // Dispatch keeps the admission across a reconnect, and finishes on the new connection.
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    ledger.voice_step_finished("deeper", ToolEnd::Succeeded);
    ledger.thinking_ended_quietly(&["deeper".to_string()]);
    assert!(!ledger.asks_for(generation));
}

#[test]
fn an_earlier_quiet_step_does_not_settle_a_newer_hand_over() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let first = ledger.accept_text();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(first);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "first");
    ledger.voice_step_finished("first", ToolEnd::Succeeded);
    // Reasoning accepted a quiet tool for the first input; a new hand-over joins that
    // turn before its step finishes. The existing inference has not seen the new input.
    let second = ledger.accept_text();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(second);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "second");
    ledger.voice_step_finished("second", ToolEnd::Succeeded);
    ledger.thinking_ended_quietly(&["first".to_string()]);
    assert!(ledger.asks_for(second));
    ledger.thinking_ended_quietly(&["second".to_string()]);
    assert!(!ledger.asks_for(second));
}

#[test]
fn a_late_hand_over_does_not_claim_new_input() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    let first = ledger.accept_text();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(first);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "first");
    let second = ledger.accept_text();
    ledger.steps.as_mut().unwrap().new_input(second);
    ledger.voice_step_finished("first", ToolEnd::Succeeded);
    ledger.thinking_ended_quietly(&["first".to_string()]);
    assert!(ledger.asks_for(second));
}

/// News voice was given for report `report`, as inbox item `item`.
fn submitted(ledger: &mut super::Recovery, item: &str) -> u64 {
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    let call = crate::executor_notices::WorkCall::of(&record).about(item.to_string());
    ledger
        .submitted_news
        .push((call, "Codex finished".to_string()));
    ledger.accept_report()
}

fn played(response_id: &str) -> codex_protocol::realtime_playback::RealtimePlaybackReport {
    use codex_protocol::realtime_playback::RealtimeAudioPosition;
    use codex_protocol::realtime_playback::RealtimePlaybackItem;
    use codex_protocol::realtime_playback::RealtimePlaybackOutcome;
    codex_protocol::realtime_playback::RealtimePlaybackReport {
        realtime_session_id: "session".to_string(),
        items: vec![RealtimePlaybackItem {
            position: RealtimeAudioPosition {
                response_id: response_id.to_string(),
                item_id: "item_reply".to_string(),
                content_index: 0,
            },
            played_frames: 480,
            outcome: RealtimePlaybackOutcome::Playing,
        }],
    }
}

#[test]
fn a_played_reply_marks_its_news_heard() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let report = submitted(&mut ledger, "ntc_1");
    let request_id = ledger.request_id(Some(report));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_news".to_string()),
            request_id: Some(request_id),
        },
    );

    // Audio of another reply is not this news.
    assert_eq!(ledger.heard(&played("resp_other")), Vec::<String>::new());
    assert_eq!(
        ledger.heard(&played("resp_news")),
        vec!["ntc_1".to_string()]
    );
    assert_eq!(
        ledger.heard(&played("resp_news")),
        Vec::<String>::new(),
        "heard once"
    );
}

#[test]
fn a_reply_that_played_no_audio_leaves_its_news_unheard() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let report = submitted(&mut ledger, "ntc_1");
    let request_id = ledger.request_id(Some(report));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_news".to_string()),
            request_id: Some(request_id),
        },
    );

    let unheard = ledger.response_done(
        connection,
        &codex_protocol::protocol::RealtimeResponseDone {
            response_id: Some("resp_news".to_string()),
            status: codex_protocol::protocol::RealtimeResponseStatus::Completed,
            function_call: false,
            total_tokens: None,
        },
        /*has_audio*/ false,
    );

    assert_eq!(unheard, vec!["ntc_1".to_string()]);
    assert_eq!(ledger.heard(&played("resp_news")), Vec::<String>::new());
}

#[test]
fn a_late_playback_after_reconnect_marks_only_its_news_heard() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    let report = submitted(&mut ledger, "ntc_played");
    let request_id = ledger.request_id(Some(report));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("resp_news".to_string()),
            request_id: Some(request_id),
        },
    );
    // Other news was refused and never belonged to the reply now playing.
    let call = ledger.submitted_news[0]
        .0
        .clone()
        .about("ntc_refused".to_string());
    ledger.keep_refused_news(call, "Other news".to_string(), /*generation*/ None);
    ledger.begin_connection(
        RealtimeInputMode::AlwaysListening,
        RealtimeInputMode::AlwaysListening,
    );
    assert!(ledger.submitted_news.is_empty());

    assert_eq!(
        ledger.heard(&played("resp_news")),
        vec!["ntc_played".to_string()]
    );
    assert_eq!(
        ledger
            .refused_news
            .iter()
            .map(|(call, _)| call.item.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("ntc_refused")],
        "played news must not be retried, while refused news is still owed"
    );
    assert_eq!(ledger.heard(&played("resp_news")), Vec::<String>::new());
    let next = ledger.accept_text();
    assert!(ledger.merges_report(next));
}

fn news_about(item: &str) -> (crate::executor_notices::WorkCall, String) {
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    (
        crate::executor_notices::WorkCall::of(&record).about(item.to_string()),
        "Codex finished".to_string(),
    )
}

#[test]
fn news_from_before_voice_started_joins_the_users_next_reply_once() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let connection = ledger
        .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
        .connection;

    ledger.hold_news(vec![news_about("ntc_1")]);
    // Voice starting again holds nothing twice.
    ledger.hold_news(vec![news_about("ntc_1")]);
    assert_eq!(ledger.refused_news.len(), 1);

    let input = ledger.accept_text();
    assert!(
        ledger.merges_report(input),
        "the reply gives the earlier news"
    );
    // Newer words before that reply was heard join the input, and the news with it.
    let joined = ledger.accept_text();
    assert!(ledger.merges_report(joined));

    // The reply gives the news, as its request does, and its audio plays.
    let news = ledger.refused_news.remove(0);
    ledger.submitted_news.push(news);
    let request_id = ledger.request_id(Some(joined));
    ledger.response_created(
        connection,
        &codex_protocol::protocol::RealtimeResponseCreated {
            response_id: Some("reply".to_string()),
            request_id: Some(request_id),
        },
    );
    assert_eq!(ledger.heard(&played("reply")), vec!["ntc_1".to_string()]);

    let later = ledger.accept_text();
    assert!(!ledger.merges_report(later), "given once");
}

#[test]
fn news_from_before_voice_started_does_not_hold_back_newer_news() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    ledger.hold_news(vec![news_about("ntc_1")]);

    // Newer news is still told when it comes, and its report gives the earlier news too.
    let report = ledger.accept_report();
    assert!(ledger.reports(report));
    assert!(ledger.asks_for(report));
    assert_eq!(ledger.refused_news.len(), 1);
}

#[test]
fn ending_voice_names_the_news_the_user_did_not_hear() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let (told, text) = news_about("ntc_told");
    ledger.submitted_news.push((told, text));
    ledger.hold_news(vec![news_about("ntc_held")]);

    let unheard = ledger.end_session();

    assert_eq!(
        unheard,
        vec!["ntc_held".to_string(), "ntc_told".to_string()]
    );
}

#[test]
fn restarted_voice_does_not_hold_back_newer_news() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    ledger.hold_news(vec![news_about("ntc_1")]);
    ledger.end_session();

    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    // Still-unread news is loaded again from the inbox at start.
    ledger.hold_news(vec![news_about("ntc_1")]);
    let report = ledger.accept_report();
    assert!(ledger.reports(report));
    assert!(ledger.asks_for(report));
    assert_eq!(ledger.refused_news.len(), 1);
}

#[test]
fn a_request_handed_to_slow_thinking_is_not_asked_again_on_reconnect() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    let generation = ledger.accept_text();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(generation);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "deeper");
    ledger.voice_step_finished("deeper", ToolEnd::Succeeded);

    // The connection drops while slow thinking still works: it answers, not fast thinking.
    let resend =
        ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);

    assert_eq!(resend.reask, None);
    assert!(
        ledger.asks_for(generation),
        "slow thinking's answer still settles it"
    );
}

#[test]
fn handed_over_speech_is_replayed_without_asking_again_but_new_speech_is_answered() {
    use crate::session::thinking_steps::ToolEnd;
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger.steps = Some(super::super::voice_steps::VoiceSteps::new());
    let connection = ledger
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    ledger.accept_frame(vec![1; 20 * 24_000 * 2]);
    ledger.observe(
        connection,
        &RealtimeEvent::InputAudioCommitted {
            item_id: "handed_over".to_string(),
            previous_item_id: codex_protocol::protocol::RealtimePreviousItem::First,
        },
    );
    let generation = ledger.owed_generation().unwrap();
    let steps = ledger.steps.as_mut().unwrap();
    steps.new_input(generation);
    steps.admit(codex_voice::THINK_DEEPER_TOOL_NAME, "deeper");
    ledger.voice_step_finished("deeper", ToolEnd::Succeeded);

    // Its transcript has not arrived, so reconnect still needs to replay the speech.
    let connected = ledger.connection_input_mode(RealtimeInputMode::AlwaysListening);
    let resend = ledger.begin_connection(RealtimeInputMode::AlwaysListening, connected);
    assert_eq!((resend.reask, resend.turns.len()), (None, 1));
    ledger.observe(
        resend.connection,
        &RealtimeEvent::InputAudioSpeechStarted(RealtimeInputAudioSpeechStarted {
            item_id: Some("replayed".to_string()),
            audio_start_ms: Some(0),
        }),
    );
    let resolved = ledger.resolve(resend.connection).unwrap();
    assert!(!resolved.reply_requested);
    assert!(ledger.asks_for(generation));

    // A later utterance whose commit was lost still asks for its own reply on reconnect.
    ledger.accept_frame(vec![2; 20 * 24_000 * 2]);
    let connected = ledger.connection_input_mode(RealtimeInputMode::AlwaysListening);
    let resend = ledger.begin_connection(RealtimeInputMode::AlwaysListening, connected);
    assert_eq!(resend.turns.len(), 2);
    // Keep the latest 30 seconds across both turns, trimming the older speech first.
    assert_eq!(
        resend
            .turns
            .iter()
            .map(|turn| turn
                .iter()
                .map(|frame| frame.samples_per_channel.unwrap())
                .sum::<u32>())
            .collect::<Vec<_>>(),
        vec![10 * 24_000, 20 * 24_000],
    );
    let mut replies = Vec::new();
    for _ in &resend.turns {
        ledger.observe(
            resend.connection,
            &RealtimeEvent::InputAudioSpeechStarted(RealtimeInputAudioSpeechStarted {
                item_id: None,
                audio_start_ms: None,
            }),
        );
        let resolved = ledger.resolve(resend.connection).unwrap();
        replies.push((resolved.reply_requested, resolved.generation));
    }
    assert_eq!(replies, vec![(false, generation), (true, generation + 1)]);
    assert!(!ledger.asks_for(generation));
}

#[test]
fn ending_voice_drops_notes_no_connection_delivered() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    ledger
        .unsent_notes
        .push(codex_history::entry::ConversationEntry {
            id: Some("result_call_1:outcome".to_string()),
            origin: codex_history::entry::EntryOrigin {
                runtime: codex_history::entry::EntryRuntime::Voice,
                provider: String::new(),
                api: String::new(),
                model: String::new(),
                base_url_hash: None,
                session_hash: None,
            },
            metadata: None,
            harness: None,
            body: codex_history::entry::EntryBody::Context(codex_history::entry::ContextEntry {
                content: vec![codex_history::entry::EntryContent::Text {
                    text: "[done] lookup: found".to_string(),
                }],
            }),
        });

    ledger.end_session();
    let resend =
        ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);

    assert_eq!(resend.notes, Vec::new());
}

/// News the provider refuses again when it is given again, for a reason inside the news
/// itself, is not given on every later reply: after `NEWS_RESENDS` refused resends it is left
/// to the inbox, unheard.
#[test]
fn news_refused_again_and_again_is_left_to_the_inbox() {
    let recovery = SharedRecovery::new();
    let mut ledger = recovery.lock();
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    let call = crate::executor_notices::WorkCall::of(&record);
    let other = crate::executor_notices::WorkCall::of(&codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Book the table".to_string(),
        codex_executor::Strategy::Execute,
    ));
    ledger.keep_refused_news(
        call.clone(),
        "Finished".to_string(),
        /*generation*/ None,
    );
    ledger.keep_refused_news(
        other.clone(),
        "Booked".to_string(),
        /*generation*/ None,
    );

    let mut given_up = Vec::new();
    for _ in 0..super::NEWS_RESENDS {
        given_up.push(ledger.news_refused_again(&call, "Finished"));
    }

    let mut expected = vec![false; super::NEWS_RESENDS as usize - 1];
    expected.push(true);
    assert_eq!(given_up, expected);
    // Only that news is dropped; other news is still given again.
    assert_eq!(ledger.refused_news, vec![(other, "Booked".to_string())]);
}
