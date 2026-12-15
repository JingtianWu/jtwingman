//! Background work's news goes into voice's context at once, and its report waits until voice
//! is idle: no speech under way or queued, the user quiet, and no request slow thinking still
//! answers.

use std::collections::HashSet;

use super::RealtimeResponseCreateQueue;
use super::RealtimeSpeech;
use super::ReasoningAnswer;
use super::Speech;
use super::handle_speech_output;
use crate::realtime_conversation::RealtimeText;
use crate::realtime_conversation::handle_text_input;
use crate::realtime_conversation::recovery::SharedRecovery;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeResponseCreated;
use codex_protocol::protocol::RealtimeResponseDone;
use codex_protocol::protocol::RealtimeResponseStatus;
use codex_voice::ReplyRequest;
use codex_voice_test_support::fake::FakeVoiceSession;
use codex_voice_test_support::fake::VoiceCommand;
use pretty_assertions::assert_eq;

/// The instruction the user approved for a report of news that newer items followed.
fn maybe_told(call_ids: &str) -> String {
    format!(
        "New results arrived from background tool calls (call_ids: {call_ids}).\n\
         You may have already mentioned them in your most recent replies.\n\
         If you already told the user everything in these results, reply with an empty response (no text at all).\n\
         Otherwise, summarize only what you have not said yet, with a natural transition.\n\
         Never repeat information you have already told the user."
    )
}

pub(super) fn played(
    response_id: &str,
) -> codex_protocol::realtime_playback::RealtimePlaybackReport {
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

const MAYBE_TOLD_MARK: &str = "You may have already mentioned them in your most recent replies.";

pub(super) fn origin() -> EntryOrigin {
    EntryOrigin {
        runtime: EntryRuntime::Voice,
        provider: String::new(),
        api: String::new(),
        model: String::new(),
        base_url_hash: None,
        session_hash: None,
    }
}

pub(super) struct Voice {
    pub(super) recovery: SharedRecovery,
    pub(super) connection: u64,
    pub(super) voice: FakeVoiceSession,
    pub(super) queue: RealtimeResponseCreateQueue,
}

impl Voice {
    pub(super) fn new() -> Self {
        let recovery = SharedRecovery::new();
        let connection = recovery
            .lock()
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
            .connection;
        recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue.origin = Some(origin());
        Self {
            recovery,
            connection,
            voice: FakeVoiceSession::default(),
            queue,
        }
    }

    /// What the manager does as slow thinking takes a request or ends: the ledger at once, the
    /// connection in the order of the speech it sent.
    async fn reasoning(&mut self, answer: ReasoningAnswer) {
        answer.apply(&mut self.recovery.lock().reasoning);
        handle_speech_output(
            Ok(RealtimeSpeech::Reasoning(answer)),
            &self.voice,
            &mut self.queue,
            &HashSet::new(),
        )
        .await
        .expect("reasoning");
    }

    /// Background work's news, as inbox item `item`, as the manager hands it over; returns the
    /// report's input and the news's call id in voice's context.
    pub(super) async fn news(&mut self, item: &str, text: &str) -> (u64, String) {
        let record = codex_executor::DelegationRecord::new(
            "codex",
            std::path::PathBuf::from("/work"),
            "Play chess".to_string(),
            codex_executor::Strategy::Execute,
        );
        let call = crate::executor_notices::WorkCall::of(&record).about(item.to_string());
        let generation = {
            let mut recovery = self.recovery.lock();
            recovery
                .submitted_news
                .push((call.clone(), text.to_string()));
            recovery.accept_report()
        };
        handle_text_input(
            RealtimeText {
                params: ConversationTextParams {
                    text: text.to_string(),
                    role: ConversationTextRole::Developer,
                    request_response: true,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
                items: None,
                generation: Some(generation),
                report: Some(call),
            },
            &self.voice,
            &mut self.queue,
            &origin(),
        )
        .await
        .expect("news");
        let call_id = self
            .voice
            .commands()
            .iter()
            .rev()
            .find_map(|command| match command {
                VoiceCommand::AppendContext(entries) => {
                    entries.iter().find_map(|entry| match &entry.body {
                        EntryBody::ToolResult(result) => result.call_id.clone(),
                        _ => None,
                    })
                }
                _ => None,
            })
            .expect("the news is in the context");
        (generation, call_id)
    }

    pub(super) async fn speak(&mut self, text: &str, answer_id: Option<&str>) {
        handle_speech_output(
            Ok(RealtimeSpeech::StandaloneSpeech(Speech {
                text: text.to_string(),
                answer_id: answer_id.map(str::to_string),
                beat: None,
            })),
            &self.voice,
            &mut self.queue,
            &HashSet::new(),
        )
        .await
        .expect("speech");
    }

    /// The reply in progress started and ended on the server.
    pub(super) async fn reply_played(&mut self) {
        self.queue.mark_started();
        self.queue
            .mark_finished(&self.voice, "played")
            .await
            .expect("finished");
    }

    /// What voice was asked to say and reply to, in order, since last asked.
    pub(super) fn asked(&self) -> Vec<VoiceCommand> {
        self.voice
            .take_commands()
            .into_iter()
            .filter(|command| {
                matches!(
                    command,
                    VoiceCommand::Say { .. }
                        | VoiceCommand::GenerateReply(_)
                        | VoiceCommand::Interrupt
                )
            })
            .collect()
    }
}

/// The double answer after "stop": voice handed the request over, the work's "finished" news
/// arrived while slow thinking still worked, and voice answered the news itself before slow
/// thinking's answer was spoken.
async fn news_during_a_hand_over() -> (Voice, String, ReplyRequest, u64) {
    let mut voice = Voice::new();
    voice.reasoning(ReasoningAnswer::Pending(1)).await;
    let (report, call_id) = voice.news("ntc_chess", "The chess task finished.").await;
    assert_eq!(
        voice.asked(),
        Vec::new(),
        "the news waits for slow thinking"
    );

    voice
        .speak("I stopped the chess task.", Some("answer_stop"))
        .await;
    let asked = voice.asked();
    let [VoiceCommand::Say { text, request }] = asked.as_slice() else {
        panic!("slow thinking's answer is spoken first: {asked:?}");
    };
    assert_eq!(text, "I stopped the chess task.");
    voice.recovery.lock().response_created(
        voice.connection,
        &RealtimeResponseCreated {
            response_id: Some("resp_answer".to_string()),
            request_id: Some(request.0.clone()),
        },
    );
    let heard = voice.recovery.lock().heard(&played("resp_answer"));
    assert_eq!(
        heard,
        Vec::<String>::new(),
        "the answer gives none of the news"
    );
    voice.reasoning(ReasoningAnswer::Ended(2)).await;
    assert_eq!(
        voice.asked(),
        Vec::new(),
        "the answer is still being spoken"
    );

    voice.reply_played().await;
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(request)] = asked.as_slice() else {
        panic!("the news's report follows the answer: {asked:?}");
    };
    assert_eq!(
        request.id.0,
        voice.recovery.lock().request_id(Some(report)),
        "the report answers the news"
    );
    let request = request.clone();
    (voice, call_id, request, report)
}

#[tokio::test]
async fn news_during_an_open_hand_over_waits_until_reasonings_answer_has_played() {
    let (voice, _, request, report) = news_during_a_hand_over().await;
    assert_eq!(request.tool_choice, Some(codex_voice::ToolChoice::None));
    assert!(
        voice.recovery.lock().asks_for(report),
        "the news is owed until its own report is heard"
    );
}

#[tokio::test]
async fn a_report_after_newer_items_asks_whether_voice_already_told_it() {
    let (_, call_id, request, _) = news_during_a_hand_over().await;
    let instructions = request.instructions.expect("the report's step");
    assert!(
        instructions.contains(&maybe_told(&call_id)),
        "{instructions}"
    );
}

#[tokio::test]
async fn news_while_voice_is_idle_is_reported_at_once() {
    let mut voice = Voice::new();
    let (report, _) = voice.news("ntc_build", "The build finished.").await;
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(request)] = asked.as_slice() else {
        panic!("the news is reported at once: {asked:?}");
    };
    assert_eq!(request.id.0, voice.recovery.lock().request_id(Some(report)));
    // Nothing followed the news: the report tells it as before.
    assert!(
        request
            .instructions
            .as_deref()
            .is_some_and(|text| !text.contains(MAYBE_TOLD_MARK)),
        "{request:?}"
    );
}

#[tokio::test]
async fn news_interrupts_no_speech_and_waits_for_all_of_it() {
    let mut voice = Voice::new();
    voice.speak("part one", Some("answer")).await;
    voice.speak("part two", Some("answer")).await;
    voice.speak("a notice", None).await;
    let first = voice.asked();
    assert!(
        matches!(first.as_slice(), [VoiceCommand::Say { text, .. }] if text == "part one"),
        "{first:?}"
    );
    voice.news("ntc_build", "The build finished.").await;
    assert_eq!(voice.asked(), Vec::new(), "no interruption, no reply yet");

    let mut spoken = Vec::new();
    for _ in 0..3 {
        voice.reply_played().await;
        spoken.extend(voice.asked());
    }
    let [
        VoiceCommand::Say { text: two, .. },
        VoiceCommand::Say { text: notice, .. },
        VoiceCommand::GenerateReply(report),
    ] = spoken.as_slice()
    else {
        panic!("the speech, then the report: {spoken:?}");
    };
    assert_eq!((two.as_str(), notice.as_str()), ("part two", "a notice"));
    assert_eq!(report.tool_choice, Some(codex_voice::ToolChoice::None));
}

#[tokio::test]
async fn an_empty_reply_to_a_report_that_asked_marks_its_news_heard() {
    let (voice, _, request, _) = news_during_a_hand_over().await;
    let mut recovery = voice.recovery.lock();
    recovery.response_created(
        voice.connection,
        &RealtimeResponseCreated {
            response_id: Some("resp_report".to_string()),
            request_id: Some(request.id.0),
        },
    );
    let done = RealtimeResponseDone {
        status: RealtimeResponseStatus::Completed,
        function_call: false,
        response_id: Some("resp_report".to_string()),
        total_tokens: None,
    };
    let told = recovery.told_news_done(voice.connection, &done, /*has_audio*/ false);
    let unheard = recovery.response_done(voice.connection, &done, /*has_audio*/ false);
    assert_eq!(
        (told, unheard),
        (vec!["ntc_chess".to_string()], Vec::<String>::new())
    );
    let next = recovery.accept_text();
    assert!(!recovery.merges_report(next), "the news is done");
}

/// One reasoning turn's end can reach voice after the next turn's start: the later change wins
/// whatever the order of its messages.
#[tokio::test]
async fn an_earlier_turns_late_end_keeps_the_next_turns_hold() {
    let mut voice = Voice::new();
    voice.reasoning(ReasoningAnswer::Pending(2)).await;
    voice.reasoning(ReasoningAnswer::Ended(1)).await;
    voice.news("ntc_build", "The build finished.").await;
    assert_eq!(voice.asked(), Vec::new(), "the second turn still works");

    voice.reasoning(ReasoningAnswer::Ended(3)).await;
    let asked = voice.asked();
    assert!(
        matches!(asked.as_slice(), [VoiceCommand::GenerateReply(_)]),
        "{asked:?}"
    );
}

#[tokio::test]
async fn the_manager_keeps_the_latest_change_whatever_order_it_learns_them() {
    let manager = crate::realtime_conversation::RealtimeConversationManager::new();
    manager.reasoning(ReasoningAnswer::Pending(2)).await;
    manager.reasoning(ReasoningAnswer::Ended(1)).await;
    assert!(ReasoningAnswer::pending(manager.recovery.lock().reasoning));
    manager.reasoning(ReasoningAnswer::Ended(3)).await;
    assert!(!ReasoningAnswer::pending(manager.recovery.lock().reasoning));
}

/// A reconnect asks for the report again without the instruction, so an empty reply there
/// leaves the news unheard.
#[tokio::test]
async fn after_a_reconnect_an_empty_report_leaves_its_news_unheard() {
    let (voice, _, _, report) = news_during_a_hand_over().await;
    let connection = voice
        .recovery
        .lock()
        .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
        .connection;
    let again = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(voice.recovery.clone());
    queue.origin = Some(origin());
    queue
        .request_create(
            &again,
            super::RealtimeResponseCreateOrigin::Input(report),
            "reconnect",
        )
        .await
        .expect("asked again");
    let request = again
        .take_commands()
        .into_iter()
        .find_map(|command| match command {
            VoiceCommand::GenerateReply(request) => Some(request),
            _ => None,
        })
        .expect("the report again");
    let mut recovery = voice.recovery.lock();
    recovery.response_created(
        connection,
        &RealtimeResponseCreated {
            response_id: Some("resp_again".to_string()),
            request_id: Some(request.id.0),
        },
    );
    let done = RealtimeResponseDone {
        status: RealtimeResponseStatus::Completed,
        function_call: false,
        response_id: Some("resp_again".to_string()),
        total_tokens: None,
    };
    let told = recovery.told_news_done(connection, &done, /*has_audio*/ false);
    let unheard = recovery.response_done(connection, &done, /*has_audio*/ false);
    assert_eq!(
        (told, unheard),
        (Vec::<String>::new(), vec!["ntc_chess".to_string()])
    );
}

/// News a reply already told is settled: a later report's instruction names only what is
/// still untold.
#[tokio::test]
async fn a_reports_call_ids_name_only_untold_news() {
    let mut voice = Voice::new();
    voice.speak("Working on it.", None).await;
    voice.news("ntc_tests", "The tests passed.").await;
    // A stop keeps the unheard news for the user's next turn; news after it asks for no report.
    assert!(
        voice
            .recovery
            .lock()
            .accept_voice_turn(
                codex_protocol::protocol::RealtimeVoiceTurnAction::Stop,
                /*connected*/ true,
            )
            .is_ok()
    );
    voice.reply_played().await;
    voice.news("ntc_lint", "Lint is clean.").await;
    voice.asked();
    // The user's next words are answered with both, and that reply is heard.
    let user = voice.recovery.lock().accept_text();
    voice
        .queue
        .request_create(
            &voice.voice,
            super::RealtimeResponseCreateOrigin::Input(user),
            "user",
        )
        .await
        .expect("user reply");
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(reply)] = asked.as_slice() else {
        panic!("the user's reply: {asked:?}");
    };
    {
        let mut recovery = voice.recovery.lock();
        recovery.response_created(
            voice.connection,
            &RealtimeResponseCreated {
                response_id: Some("resp_user".to_string()),
                request_id: Some(reply.id.0.clone()),
            },
        );
        assert_eq!(
            recovery.heard(&played("resp_user")),
            vec!["ntc_tests".to_string(), "ntc_lint".to_string()]
        );
    }
    voice.reply_played().await;

    // Later news, told after a reply: its report names it alone.
    voice.speak("Anything else?", None).await;
    voice.asked();
    let (_, build) = voice.news("ntc_build", "The build finished.").await;
    voice.reply_played().await;
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(report)] = asked.as_slice() else {
        panic!("the report: {asked:?}");
    };
    let instructions = report.instructions.as_deref().unwrap_or_default();
    assert!(instructions.contains(&maybe_told(&build)), "{instructions}");
}

/// News kept for the user's next turn asks for no reply, least of all one to the input owed now,
/// which voice may have handed to slow thinking.
#[tokio::test]
async fn news_kept_for_the_next_turn_asks_no_reply_to_the_owed_input() {
    let mut voice = Voice::new();
    voice.recovery.lock().accept_text();
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    // News refused while reconnecting waits for the user's next turn.
    voice.queue.keep_refused_news(
        crate::executor_notices::WorkCall::of(&record),
        "The build finished.".to_string(),
        /*generation*/ None,
    );
    voice.news("ntc_tests", "The tests passed.").await;
    assert_eq!(
        voice.asked(),
        Vec::new(),
        "no second answer to the owed input"
    );
}

/// Always listening, the user's turn is still ending between the end of their speech and the
/// server's commit: news waits, then joins the reply to their words.
#[tokio::test]
async fn always_listening_news_waits_until_the_users_turn_is_committed() {
    use codex_voice::VoiceEvent;
    use std::sync::Arc;

    let recovery = SharedRecovery::new();
    let connection = recovery
        .lock()
        .begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        )
        .connection;
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let fake = Arc::new(FakeVoiceSession::default());
    let voice: Arc<dyn codex_voice::VoiceSession> = fake.clone();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.origin = Some(origin());
    let (events_tx, _events_rx) = async_channel::unbounded();
    let mut playback = crate::realtime_playback::RealtimePlayback::default();
    let speech = codex_voice::SpeechId("user_1".to_string());
    for event in [
        VoiceEvent::SpeechStarted {
            speech: Some(speech.clone()),
            audio_start_ms: Some(0),
        },
        VoiceEvent::SpeechStopped {
            speech: Some(speech.clone()),
            audio_end_ms: Some(800),
        },
    ] {
        crate::realtime_conversation::handle_voice_event(
            event,
            &voice,
            &origin(),
            /*usage*/ None,
            "",
            "session",
            &events_tx,
            &mut playback,
            &mut queue,
            &recovery,
            connection,
        )
        .await
        .expect("speech");
    }
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        codex_executor::Strategy::Execute,
    );
    let call = crate::executor_notices::WorkCall::of(&record).about("ntc_build".to_string());
    let generation = {
        let mut recovery = recovery.lock();
        recovery
            .submitted_news
            .push((call.clone(), "The build finished.".to_string()));
        recovery.accept_report()
    };
    handle_text_input(
        RealtimeText {
            params: ConversationTextParams {
                text: "The build finished.".to_string(),
                role: ConversationTextRole::Developer,
                request_response: true,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            },
            items: None,
            generation: Some(generation),
            report: Some(call),
        },
        voice.as_ref(),
        &mut queue,
        &origin(),
    )
    .await
    .expect("news");
    // Anything that lets queued replies go finds the turn still ending.
    handle_speech_output(
        Ok(RealtimeSpeech::Reasoning(ReasoningAnswer::Ended(1))),
        voice.as_ref(),
        &mut queue,
        &HashSet::new(),
    )
    .await
    .expect("nothing pending");
    assert!(
        !fake
            .commands()
            .iter()
            .any(|command| matches!(command, VoiceCommand::GenerateReply(_))),
        "the news waits for the user's turn"
    );

    crate::realtime_conversation::handle_voice_event(
        VoiceEvent::SpeechCommitted {
            speech,
            previous: codex_voice::PreviousItem::Unknown,
        },
        &voice,
        &origin(),
        /*usage*/ None,
        "",
        "session",
        &events_tx,
        &mut playback,
        &mut queue,
        &recovery,
        connection,
    )
    .await
    .expect("committed");
    let replies = fake
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            VoiceCommand::GenerateReply(request) => Some(request),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [reply] = replies.as_slice() else {
        panic!("one reply, to the user's words: {replies:?}");
    };
    assert_eq!(reply.tool_choice, Some(codex_voice::ToolChoice::Auto));
    assert!(
        reply
            .instructions
            .as_deref()
            .is_some_and(|text| text.contains(codex_prompts::steps::merge_with_user())),
        "{reply:?}"
    );
}

/// A tool continuation while news waits gives none of it: refused news is given again only with
/// the report, once voice is idle.
#[tokio::test]
async fn a_continuation_while_news_waits_gives_none_of_it() {
    let mut voice = Voice::new();
    let user = voice.recovery.lock().accept_text();
    voice
        .queue
        .request_create(
            &voice.voice,
            super::RealtimeResponseCreateOrigin::Input(user),
            "user",
        )
        .await
        .expect("user reply");
    voice.reasoning(ReasoningAnswer::Pending(1)).await;
    voice.news("ntc_build", "The build finished.").await;
    let record = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Run the tests".to_string(),
        codex_executor::Strategy::Execute,
    );
    voice.recovery.lock().refused_news.push((
        crate::executor_notices::WorkCall::of(&record),
        "Old refused news.".to_string(),
    ));
    voice.voice.take_commands();

    // The user's reply called a tool; its result asks for a continuation.
    {
        let mut recovery = voice.recovery.lock();
        let steps = recovery.steps.as_mut().expect("fast thinking");
        steps.admit("clock__curr_time", "call_1");
        let _ = steps.finished("call_1", crate::session::thinking_steps::ToolEnd::Succeeded);
    }
    voice.reply_played().await;
    voice.queue.pending_calls.insert("call_1".to_string());
    voice.queue.calls.insert("call_1".to_string());
    handle_speech_output(
        Ok(RealtimeSpeech::CapabilityOutput(
            crate::realtime_conversation::tool_results::ToolResult {
                items: vec![codex_history::entry::ConversationEntry {
                    id: Some("result_call_1".to_string()),
                    origin: origin(),
                    metadata: None,
                    harness: None,
                    body: EntryBody::ToolResult(codex_history::entry::ToolResultEntry {
                        kind: codex_history::entry::ToolKind::Function,
                        call_id: Some("call_1".to_string()),
                        name: None,
                        namespace: None,
                        output: codex_history::entry::ToolOutput::Text("12:00".to_string()),
                        success: Some(true),
                    }),
                }],
                tools: Vec::new(),
                instructions: "Be JT.".to_string(),
                epoch: 0,
                reply: codex_voice::ToolReply::Later,
                notes: Vec::new(),
            },
        )),
        &voice.voice,
        &mut voice.queue,
        &HashSet::new(),
    )
    .await
    .expect("result");

    let commands = voice.voice.take_commands();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, VoiceCommand::GenerateReply(_))),
        "the continuation goes: {commands:?}"
    );
    assert!(
        !commands.iter().any(|command| matches!(command,
            VoiceCommand::AppendContext(entries) if entries.iter().any(|entry|
                matches!(&entry.body, EntryBody::ToolResult(result)
                    if result.output.to_text().as_deref() == Some("Old refused news."))))),
        "{commands:?}"
    );
}

/// While slow thinking answers a request voice handed it, the user's own words don't carry the
/// news: their reply answers them alone, and the news's report follows once voice is idle.
#[tokio::test]
async fn news_stays_held_through_the_users_turn_while_a_hand_over_is_open() {
    let mut voice = Voice::new();
    voice.reasoning(ReasoningAnswer::Pending(1)).await;
    let (_, call_id) = voice.news("ntc_chess", "The chess task finished.").await;
    assert_eq!(voice.asked(), Vec::new());

    let user = voice.recovery.lock().accept_text();
    voice
        .queue
        .request_create(
            &voice.voice,
            super::RealtimeResponseCreateOrigin::Input(user),
            "user",
        )
        .await
        .expect("user reply");
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(reply)] = asked.as_slice() else {
        panic!("the user's reply alone: {asked:?}");
    };
    assert!(
        reply
            .instructions
            .as_deref()
            .is_some_and(|text| !text.contains(codex_prompts::steps::merge_with_user())),
        "the user's reply gives no news: {reply:?}"
    );
    {
        let mut recovery = voice.recovery.lock();
        recovery.response_created(
            voice.connection,
            &RealtimeResponseCreated {
                response_id: Some("resp_user".to_string()),
                request_id: Some(reply.id.0.clone()),
            },
        );
        assert_eq!(
            recovery.heard(&played("resp_user")),
            Vec::<String>::new(),
            "hearing the user's reply is not hearing the news"
        );
    }
    voice.reply_played().await;
    assert_eq!(voice.asked(), Vec::new(), "slow thinking still works");

    voice
        .speak("I stopped the chess task.", Some("answer_stop"))
        .await;
    voice.reasoning(ReasoningAnswer::Ended(2)).await;
    voice.reply_played().await;
    let asked = voice.asked();
    let [
        VoiceCommand::Say { .. },
        VoiceCommand::GenerateReply(report),
    ] = asked.as_slice()
    else {
        panic!("slow thinking's answer, then the report: {asked:?}");
    };
    assert_eq!(report.tool_choice, Some(codex_voice::ToolChoice::None));
    let instructions = report.instructions.as_deref().unwrap_or_default();
    assert!(
        instructions.contains(&maybe_told(&call_id)),
        "{instructions}"
    );
}

/// A connection that starts while slow thinking works starts with its hold from the ledger.
#[tokio::test]
async fn a_new_connection_starts_held_while_slow_thinking_works() {
    let mut voice = Voice::new();
    ReasoningAnswer::Pending(1).apply(&mut voice.recovery.lock().reasoning);
    voice.queue = RealtimeResponseCreateQueue::new(voice.recovery.clone());
    voice.queue.origin = Some(origin());
    // The ledger learns of the end at once; this connection only once the speech before it went.
    ReasoningAnswer::Ended(2).apply(&mut voice.recovery.lock().reasoning);
    voice.news("ntc_build", "The build finished.").await;
    assert_eq!(voice.asked(), Vec::new(), "held from the ledger's copy");
    handle_speech_output(
        Ok(RealtimeSpeech::Reasoning(ReasoningAnswer::Ended(2))),
        &voice.voice,
        &mut voice.queue,
        &HashSet::new(),
    )
    .await
    .expect("ended");
    let asked = voice.asked();
    assert!(
        matches!(asked.as_slice(), [VoiceCommand::GenerateReply(_)]),
        "{asked:?}"
    );
}

/// A report asked again on a new connection waits too while slow thinking works.
#[tokio::test]
async fn a_report_asked_again_is_held_while_slow_thinking_works() {
    let mut voice = Voice::new();
    voice.reasoning(ReasoningAnswer::Pending(1)).await;
    let (report, _) = voice.news("ntc_build", "The build finished.").await;
    let resend = voice
        .recovery
        .lock()
        .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
    assert_eq!(resend.reask, Some(report), "the report is asked again");
    voice.voice = FakeVoiceSession::default();
    voice.queue = RealtimeResponseCreateQueue::new(voice.recovery.clone());
    voice.queue.origin = Some(origin());
    voice
        .queue
        .request_create(
            &voice.voice,
            super::RealtimeResponseCreateOrigin::Input(report),
            "reconnect",
        )
        .await
        .expect("asked again");
    assert_eq!(voice.asked(), Vec::new(), "slow thinking still works");
    voice.reasoning(ReasoningAnswer::Ended(2)).await;
    let asked = voice.asked();
    let [VoiceCommand::GenerateReply(request)] = asked.as_slice() else {
        panic!("the report once slow thinking ended: {asked:?}");
    };
    assert_eq!(request.id.0, voice.recovery.lock().request_id(Some(report)));
}
