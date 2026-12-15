use std::collections::HashSet;

use super::RealtimeResponseCreateOrigin;
use super::RealtimeResponseCreateQueue;
use super::RealtimeSpeech;
use super::Speech;
use super::handle_speech_output;
use crate::realtime_conversation::recovery::SharedRecovery;
use crate::realtime_conversation::tool_results::ToolResult;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolResultEntry;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice_test_support::fake::FakeVoiceSession;
use codex_voice_test_support::fake::VoiceCommand;
use pretty_assertions::assert_eq;

#[test]
fn isolated_readout_usage_does_not_reach_conversation_compaction() {
    use codex_voice::VoiceEvent;
    use codex_voice::VoiceUsage;

    let usage = VoiceUsage {
        total_tokens: 20_000,
        ..VoiceUsage::default()
    };
    assert_eq!(
        super::super::hud_event::hud_event(VoiceEvent::ReadoutUsage(usage), "s"),
        None
    );
    let event = super::super::hud_event::hud_event(
        VoiceEvent::ReplyDone {
            reply: Some(codex_voice::ReplyId("conversation".to_string())),
            status: codex_voice::ReplyStatus::Completed,
            awaits_tool_result: false,
            usage: Some(usage),
        },
        "s",
    );
    assert!(
        matches!(event, Some(codex_protocol::protocol::RealtimeEvent::ResponseDone(done))
        if done.total_tokens == Some(20_000))
    );
}

fn speech(text: &str) -> Result<RealtimeSpeech, async_channel::RecvError> {
    Ok(RealtimeSpeech::StandaloneSpeech(Speech {
        text: text.to_string(),
        answer_id: None,
        beat: None,
    }))
}

fn result(call_id: &str, epoch: u64) -> Result<RealtimeSpeech, async_channel::RecvError> {
    Ok(RealtimeSpeech::CapabilityOutput(ToolResult {
        items: vec![ConversationEntry {
            id: Some(format!("result_{call_id}")),
            origin: EntryOrigin {
                runtime: EntryRuntime::Voice,
                provider: String::new(),
                api: String::new(),
                model: String::new(),
                base_url_hash: None,
                session_hash: None,
            },
            metadata: None,
            harness: None,
            body: EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some(call_id.to_string()),
                name: None,
                namespace: None,
                output: ToolOutput::Text("done".to_string()),
                success: Some(true),
            }),
        }],
        tools: Vec::new(),
        instructions: "Be JT.".to_string(),
        epoch,
        reply: codex_voice::ToolReply::Later,
        notes: Vec::new(),
    }))
}

/// What the session was asked to say and reply to, in order.
fn replies(voice: &FakeVoiceSession) -> Vec<String> {
    voice
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            VoiceCommand::Say { text, .. } => Some(format!("say {text}")),
            VoiceCommand::GenerateReply(request) => Some(format!("reply {}", request.id.0)),
            _ => None,
        })
        .collect()
}

/// The user's newer input is answered first; thinking's waiting answer follows, each text its
/// own reply.
#[tokio::test]
async fn the_users_newer_input_is_answered_before_waiting_speech() {
    let recovery = SharedRecovery::new();
    let generation = recovery.lock().accept_text();
    let request = recovery.lock().request_id(Some(generation));
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery);
    queue
        .pending_speech
        .extend(["one", "two"].map(|text| Speech {
            text: text.to_string(),
            answer_id: None,
            beat: None,
        }));

    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("first");
    assert_eq!(replies(&voice), vec![format!("reply {request}")]);
    queue.mark_finished(&voice, "test").await.expect("second");
    queue.mark_finished(&voice, "test").await.expect("third");
    queue.mark_finished(&voice, "test").await.expect("idle");

    assert_eq!(
        replies(&voice),
        vec!["say one".to_string(), "say two".to_string()]
    );
}

#[tokio::test]
async fn speech_waits_for_the_reply_in_progress() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    queue.mark_started();

    handle_speech_output(speech("later"), &voice, &mut queue, &HashSet::new())
        .await
        .expect("queued");
    assert_eq!(replies(&voice), Vec::<String>::new());

    queue.mark_finished(&voice, "test").await.expect("spoken");
    assert_eq!(replies(&voice), vec!["say later".to_string()]);
}

#[tokio::test]
async fn a_reply_request_that_raced_another_reply_is_sent_again_once_it_ends() {
    let recovery = SharedRecovery::new();
    let generation = recovery.lock().accept_text();
    let request = recovery.lock().request_id(Some(generation));
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery);
    voice.fail_next(VoiceError::new(VoiceErrorClass::ReplyInProgress, "busy"));

    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("a raced request is not a failure");
    queue.mark_finished(&voice, "test").await.expect("resent");

    assert_eq!(
        replies(&voice),
        vec![format!("reply {request}"), format!("reply {request}")]
    );
}

#[tokio::test]
async fn other_reply_failures_reach_the_caller() {
    let recovery = SharedRecovery::new();
    let generation = recovery.lock().accept_text();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery);
    voice.fail_next(VoiceError::transient("gone"));

    let outcome = queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await;

    assert!(outcome.is_err());
    assert!(!queue.active_default_response);
}

#[tokio::test]
async fn results_continue_once_every_call_has_answered_and_the_user_is_quiet() {
    let recovery = SharedRecovery::new();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery);
    queue.pending_calls = HashSet::from(["call_1".to_string(), "call_2".to_string()]);

    handle_speech_output(result("call_1", 0), &voice, &mut queue, &HashSet::new())
        .await
        .expect("first result");
    assert_eq!(replies(&voice), Vec::<String>::new());

    queue.user_speaking = true;
    handle_speech_output(result("call_2", 0), &voice, &mut queue, &HashSet::new())
        .await
        .expect("second result");
    assert_eq!(replies(&voice), Vec::<String>::new());

    queue.user_speaking = false;
    queue
        .send_create_if_ready(&voice, "test")
        .await
        .expect("continued");
    assert_eq!(replies(&voice), vec!["reply jt-0".to_string()]);
}

#[tokio::test]
async fn a_result_sends_its_tools_and_entries_but_skips_replayed_ones() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    queue.mark_started();
    // Voice made both calls on this connection.
    queue
        .calls
        .extend(["call_1".to_string(), "call_2".to_string()]);

    handle_speech_output(result("call_1", 0), &voice, &mut queue, &HashSet::new())
        .await
        .expect("result");
    handle_speech_output(
        result("call_2", 0),
        &voice,
        &mut queue,
        &HashSet::from(["result_call_2".to_string()]),
    )
    .await
    .expect("replayed result");

    let commands = voice.take_commands();
    let kinds = commands
        .iter()
        .map(|command| match command {
            VoiceCommand::UpdateSession(update) => {
                format!("update {}", update.instructions.as_deref().unwrap_or(""))
            }
            VoiceCommand::SubmitToolResult(result) => {
                format!("result {}", result.entry.id.as_deref().unwrap_or(""))
            }
            other => format!("{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            "update Be JT.".to_string(),
            "result result_call_1".to_string(),
            "update Be JT.".to_string(),
        ]
    );
}

#[tokio::test]
async fn the_connection_is_quiet_only_with_nothing_owed_or_in_progress() {
    let recovery = SharedRecovery::new();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    assert!(queue.is_quiet());
    let generation = recovery.lock().accept_text();
    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("asked");
    assert!(!queue.is_quiet(), "a reply is in progress");
    queue.mark_finished(&voice, "test").await.expect("finished");
    queue.pending_calls.insert("call".to_string());
    assert!(!queue.is_quiet(), "a call is unanswered");
    queue.pending_calls.clear();
    queue.user_speaking = true;
    assert!(!queue.is_quiet(), "the user is speaking");
}

fn origin() -> EntryOrigin {
    EntryOrigin {
        runtime: EntryRuntime::Voice,
        provider: String::new(),
        api: String::new(),
        model: String::new(),
        base_url_hash: None,
        session_hash: None,
    }
}

/// Runs a voice call of the current reply to `end` and hands its result to the queue.
async fn call_ends(
    voice: &FakeVoiceSession,
    queue: &mut RealtimeResponseCreateQueue,
    recovery: &SharedRecovery,
    call_id: &str,
    end: crate::session::thinking_steps::ToolEnd,
) {
    {
        let mut recovery = recovery.lock();
        let steps = recovery.steps.as_mut().expect("fast thinking");
        steps.admit("clock__curr_time", call_id);
        let _ = steps.finished(call_id, end);
    }
    queue
        .mark_finished(voice, "test")
        .await
        .expect("reply done");
    queue.pending_calls.insert(call_id.to_string());
    handle_speech_output(result(call_id, 0), voice, queue, &HashSet::new())
        .await
        .expect("result");
}

fn reply_requests(voice: &FakeVoiceSession) -> Vec<codex_voice::ReplyRequest> {
    voice
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            VoiceCommand::GenerateReply(request) => Some(request),
            _ => None,
        })
        .collect()
}

#[test_case::test_case(
    crate::session::thinking_steps::ToolEnd::Succeeded,
    codex_voice::ToolChoice::Auto
)]
#[test_case::test_case(
    crate::session::thinking_steps::ToolEnd::Failed,
    codex_voice::ToolChoice::None
)]
#[tokio::test]
async fn a_tool_finishing_after_reconnect_keeps_its_follow_up(
    end: crate::session::thinking_steps::ToolEnd,
    choice: codex_voice::ToolChoice,
) {
    use codex_protocol::protocol::RealtimeInputMode;
    let recovery = SharedRecovery::new();
    {
        let mut ledger = recovery.lock();
        ledger.steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
        ledger.begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
        let generation = ledger.accept_text();
        let steps = ledger.steps.as_mut().unwrap();
        steps.new_input(generation);
        steps.admit("clock__curr_time", "clock");
        ledger.tools.call_received("clock");
        // Repeated connections still wait for this call's continuation.
        for _ in 0..2 {
            let resend = ledger
                .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
            assert_eq!(resend.reask, None);
        }
        ledger.voice_step_finished("clock", end);
    }
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery);
    queue.pending_calls.insert("clock".to_string());
    handle_speech_output(
        result("clock", /*epoch*/ 0),
        &voice,
        &mut queue,
        &HashSet::new(),
    )
    .await
    .expect("the pending tool's result");
    let requests = reply_requests(&voice);
    assert_eq!(
        requests.len(),
        1,
        "the tool result needs its follow-up reply"
    );
    assert_eq!(requests[0].tool_choice, Some(choice));
}

#[tokio::test]
async fn new_user_input_replaces_a_deferred_reports_step() {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let report = recovery.lock().accept_report();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    voice.fail_next(VoiceError::new(VoiceErrorClass::ReplyInProgress, "busy"));
    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(report),
            "report",
        )
        .await
        .expect("deferred");
    let user = recovery.lock().accept_text();
    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(user), "user")
        .await
        .expect("queued");
    queue.mark_finished(&voice, "ready").await.expect("sent");
    let requests = reply_requests(&voice);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].tool_choice, Some(codex_voice::ToolChoice::None));
    assert_eq!(requests[1].tool_choice, Some(codex_voice::ToolChoice::Auto));
}

/// Fast thinking: each reply allows one call; after a tool three more replies, then a report
/// that offers no tools and knows the limit was reached.
#[tokio::test]
async fn each_reply_carries_its_steps_rules() {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let generation = recovery.lock().accept_text();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("asked");
    for index in 0..4 {
        call_ends(
            &voice,
            &mut queue,
            &recovery,
            &format!("call_{index}"),
            crate::session::thinking_steps::ToolEnd::Succeeded,
        )
        .await;
    }
    let requests = reply_requests(&voice);
    assert_eq!(requests.len(), 5);
    for request in &requests[..4] {
        assert_eq!(
            (
                &request.tool_choice,
                request.parallel_tool_calls,
                &request.tools
            ),
            (&Some(codex_voice::ToolChoice::Auto), Some(false), &None)
        );
    }
    let report = &requests[4];
    assert_eq!(
        (&report.tool_choice, &report.tools),
        (&Some(codex_voice::ToolChoice::None), &Some(Vec::new()))
    );
    assert!(
        report
            .instructions
            .as_deref()
            .is_some_and(|text| text.contains("limit")),
        "{report:?}"
    );
}

/// A provider without per-reply settings gets the step's instructions and tools as a session
/// update first, and a report is marked in-band.
#[tokio::test]
async fn without_per_reply_settings_the_step_goes_in_a_session_update() {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let generation = recovery.lock().accept_text();
    let mut capabilities = codex_voice_test_support::fake::full_capabilities();
    capabilities.per_response_tool_choice = false;
    let voice = FakeVoiceSession::new(capabilities);
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.origin = Some(origin());
    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("asked");
    voice.take_commands();
    call_ends(
        &voice,
        &mut queue,
        &recovery,
        "call_1",
        crate::session::thinking_steps::ToolEnd::Failed,
    )
    .await;
    let commands = voice
        .take_commands()
        .into_iter()
        .filter(|command| !matches!(command, VoiceCommand::SubmitToolResult(_)))
        .collect::<Vec<_>>();
    let [
        VoiceCommand::UpdateSession(_),
        VoiceCommand::UpdateSession(step),
        VoiceCommand::AppendContext(marker),
        VoiceCommand::GenerateReply(request),
    ] = commands.as_slice()
    else {
        panic!("unexpected commands: {commands:?}");
    };
    assert_eq!(step.tools, Some(Vec::new()));
    assert!(
        step.instructions
            .as_deref()
            .is_some_and(|text| text.starts_with("Be JT.") && text.contains("calls no tools"))
    );
    assert!(format!("{marker:?}").contains("[REPORT]"));
    assert_eq!(
        (&request.instructions, &request.tool_choice, &request.tools),
        (&None, &None, &None)
    );
}

#[tokio::test]
async fn reasking_an_unheard_report_keeps_its_step_on_both_providers() {
    for per_reply in [true, false] {
        let recovery = SharedRecovery::new();
        recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
        let generation = recovery.lock().accept_text();
        let mut capabilities = codex_voice_test_support::fake::full_capabilities();
        capabilities.per_response_tool_choice = per_reply;
        let voice = FakeVoiceSession::new(capabilities);
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue
            .request_create(
                &voice,
                RealtimeResponseCreateOrigin::Input(generation),
                "user",
            )
            .await
            .expect("reply");
        call_ends(
            &voice,
            &mut queue,
            &recovery,
            "failed_call",
            crate::session::thinking_steps::ToolEnd::Failed,
        )
        .await;
        voice.take_commands();
        // A replacement connection replays the history and reasks the same input.
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue.session_instructions = Some("Be JT.".to_string());
        queue.session_tools = Some(vec![codex_voice::wait_for_user_tool()]);
        queue.origin = Some(origin());
        queue
            .request_create(
                &voice,
                RealtimeResponseCreateOrigin::Input(generation),
                "reconnect",
            )
            .await
            .expect("report");
        let commands = voice.take_commands();
        if per_reply {
            assert!(commands.iter().any(|command| matches!(command,
                VoiceCommand::GenerateReply(request) if request.tools == Some(Vec::new())
                    && request.tool_choice == Some(codex_voice::ToolChoice::None))));
        } else {
            assert!(commands.iter().any(|command| matches!(command,
                VoiceCommand::UpdateSession(update) if update.tools == Some(Vec::new())
                    && update.instructions.as_deref().is_some_and(|text|
                        text.starts_with("Be JT.") && text.contains("calls no tools")))));
        }
        // A real new user input restores the normal tools.
        let generation = recovery.lock().accept_text();
        queue
            .mark_finished(&voice, "report done")
            .await
            .expect("done");
        queue
            .request_create(
                &voice,
                RealtimeResponseCreateOrigin::Input(generation),
                "new input",
            )
            .await
            .expect("new reply");
        assert_eq!(
            recovery.lock().steps.as_ref().unwrap().kind(),
            &crate::session::thinking_steps::StepKind::Act
        );
    }
}

#[test]
fn a_silent_wait_answers_only_the_input_that_requested_it() {
    for newer_input in [false, true] {
        let recovery = SharedRecovery::new();
        let mut recovery = recovery.lock();
        let generation = recovery.accept_text();
        let mut steps = crate::realtime_conversation::voice_steps::VoiceSteps::new();
        steps.new_input(generation);
        steps.admit("wait_for_user", "wait_1");
        recovery.steps = Some(steps);
        let owed = if newer_input {
            recovery.accept_text()
        } else {
            generation
        };
        recovery.voice_step_finished("wait_1", crate::session::thinking_steps::ToolEnd::Succeeded);
        assert_eq!(recovery.asks_for(owed), newer_input);
    }
}

/// Neither thinking's answer nor a report starts while the user speaks; once the user is done
/// their turn goes first.
#[tokio::test]
async fn nothing_starts_while_the_user_speaks() {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let news = recovery.lock().accept_report();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.pending_speech.push_back(Speech {
        text: "Thinking's answer.".to_string(),
        answer_id: None,
        beat: None,
    });
    queue.user_speaking = true;
    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(news), "news")
        .await
        .expect("held");
    assert_eq!(replies(&voice), Vec::<String>::new());

    // The user's turn ends with a request: it is answered first, with the news merged in, and
    // thinking's answer follows.
    let spoken = recovery.lock().accept_text();
    queue.user_speaking = false;
    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(spoken), "user")
        .await
        .expect("asked");
    let requests = reply_requests(&voice);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tool_choice, Some(codex_voice::ToolChoice::Auto));
    assert!(
        requests[0]
            .instructions
            .as_deref()
            .is_some_and(|text| text.contains(codex_prompts::steps::merge_with_user())),
        "{:?}",
        requests[0]
    );
    queue.mark_finished(&voice, "test").await.expect("spoken");
    assert_eq!(replies(&voice), vec!["say Thinking's answer.".to_string()]);
}

#[tokio::test]
async fn merged_news_stays_with_the_answer_after_a_quick_tool() {
    for end in [
        crate::session::thinking_steps::ToolEnd::Succeeded,
        crate::session::thinking_steps::ToolEnd::Failed,
    ] {
        let recovery = SharedRecovery::new();
        recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
        recovery.lock().accept_report();
        let input = recovery.lock().accept_text();
        let voice = FakeVoiceSession::default();
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue
            .request_create(&voice, RealtimeResponseCreateOrigin::Input(input), "user")
            .await
            .expect("initial reply");
        reply_requests(&voice);
        call_ends(&voice, &mut queue, &recovery, "clock", end).await;
        let requests = reply_requests(&voice);
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .instructions
                .as_deref()
                .is_some_and(|text| text.contains(codex_prompts::steps::merge_with_user())),
            "the answer after the tool must still carry the news: {requests:?}"
        );
    }
}

/// Refused news remains owed until heard, including a failed retry and a connection lost
/// after the provider accepted the retry but before it answered.
#[tokio::test]
async fn refused_news_survives_retry_failure_and_reconnect_until_heard() {
    use codex_protocol::protocol::RealtimeInputMode;
    use codex_protocol::protocol::RealtimeResponseCreated;
    use codex_protocol::protocol::RealtimeResponseDone;
    use codex_protocol::protocol::RealtimeResponseStatus;

    for fail_append in [true, false] {
        let recovery = SharedRecovery::new();
        recovery.lock().begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        );
        recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
        let record = codex_executor::DelegationRecord::new(
            "codex",
            std::path::PathBuf::from("/work"),
            "Fix the build".to_string(),
            codex_executor::Strategy::Execute,
        );
        let report = recovery.lock().accept_report();
        recovery.lock().keep_refused_news(
            crate::executor_notices::WorkCall::of(&record),
            "Finished the build".to_string(),
            Some(report),
        );
        let user = recovery.lock().accept_text();
        let voice = FakeVoiceSession::default();
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue.origin = Some(origin());
        if fail_append {
            voice.fail_next(VoiceError::transient(
                "connection lost while appending news",
            ));
        }
        let outcome = queue
            .request_create(&voice, RealtimeResponseCreateOrigin::Input(user), "user")
            .await;
        assert_eq!(outcome.is_err(), fail_append);

        let resend = recovery.lock().begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        );
        let voice = FakeVoiceSession::default();
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue.origin = Some(origin());
        queue
            .request_create(
                &voice,
                RealtimeResponseCreateOrigin::Input(resend.reask.expect("unheard reply")),
                "reconnect",
            )
            .await
            .expect("retry news");
        let commands = voice.take_commands();
        assert!(
            commands.iter().any(|command| matches!(command,
            VoiceCommand::AppendContext(entries) if entries.iter().any(|entry|
                matches!(&entry.body, EntryBody::ToolResult(result)
                    if result.output.to_text().as_deref() == Some("Finished the build"))))),
            "the replacement connection must receive unheard news: {commands:?}"
        );
        let request = commands
            .iter()
            .find_map(|command| match command {
                VoiceCommand::GenerateReply(request) => Some(request),
                _ => None,
            })
            .expect("reply");
        recovery.lock().response_created(
            resend.connection,
            &RealtimeResponseCreated {
                response_id: Some("answer".to_string()),
                request_id: Some(request.id.0.clone()),
            },
        );
        recovery.lock().response_done(
            resend.connection,
            &RealtimeResponseDone {
                response_id: Some("answer".to_string()),
                status: RealtimeResponseStatus::Completed,
                function_call: false,
                total_tokens: None,
            },
            /*has_audio*/ false,
        );
        recovery.lock().begin_connection(
            RealtimeInputMode::AlwaysListening,
            RealtimeInputMode::AlwaysListening,
        );
        let user = recovery.lock().accept_text();
        assert!(
            !recovery.lock().merges_report(user),
            "heard news is settled"
        );
    }
}

#[tokio::test]
async fn a_result_of_a_call_this_connection_never_saw_goes_as_its_note() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    queue.mark_started();
    let Ok(RealtimeSpeech::CapabilityOutput(mut output)) = result("call_1", 0) else {
        unreachable!("a result");
    };
    let mut note = output.items[0].clone();
    note.id = Some("result_call_1:outcome".to_string());
    note.body = EntryBody::Context(codex_history::entry::ContextEntry {
        content: vec![codex_history::entry::EntryContent::Text {
            text: "[done] lookup: found".to_string(),
        }],
    });
    output.notes = vec![("call_1".to_string(), note)];

    handle_speech_output(
        Ok(RealtimeSpeech::CapabilityOutput(output)),
        &voice,
        &mut queue,
        &HashSet::new(),
    )
    .await
    .expect("result");

    let commands = voice.take_commands();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, VoiceCommand::SubmitToolResult(_))),
        "{commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|command| format!("{command:?}").contains("[done] lookup: found")),
        "{commands:?}"
    );
}

/// A stop lets the idle transport rotate even while its tool finishes. The replacement must
/// get that tool's outcome as data and give unheard news with the user's next reply.
#[tokio::test]
async fn rotation_keeps_unheard_news_and_notes_a_stopped_tools_late_result() {
    use super::super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    tokio::time::timeout(Duration::from_secs(5), async {
        let recovery = SharedRecovery::new();
        let connection = recovery
            .lock()
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
            .connection;
        recovery.lock().steps = Some(voice_steps::VoiceSteps::new());
        let voice = Arc::new(FakeVoiceSession::default());
        let (control_tx, control_rx) = async_channel::unbounded();
        let (speech_tx, speech_rx) = async_channel::unbounded();
        let (audio_tx, audio_rx) = async_channel::unbounded();
        let (events_tx, events_rx) = async_channel::unbounded();
        let stop = CancellationToken::new();
        let task = tokio::spawn(run_realtime_input_task(RealtimeInputTask {
            recovery: recovery.clone(),
            origin: origin(),
            usage: None,
            connection,
            resend: Vec::new(),
            replayed: HashSet::new(),
            voice: voice.clone(),
            api_key: String::new(),
            session_id: "rotation".to_string(),
            session_settings: codex_voice::SessionUpdate::default(),
            tool_context: None,
            screen_context: false,
            running_work: None,
            waiting_for_user: None,
            control_rx,
            speech_rx,
            audio_rx,
            events_tx,
            stop_token: stop.clone(),
        }));
        voice.send_event(VoiceEvent::ToolCall {
            call_id: "call_1".to_string(),
            item: codex_voice::ItemId("item_1".to_string()),
            name: "lookup".to_string(),
            arguments: "{}".to_string(),
        });
        assert!(matches!(
            events_rx.recv().await.unwrap(),
            RealtimeEvent::FunctionCallRequested(_)
        ));
        let record = codex_executor::DelegationRecord::new(
            "codex",
            std::path::PathBuf::from("/work"),
            "Fix the build".to_string(),
            codex_executor::Strategy::Execute,
        );
        recovery.lock().accept_report();
        // The manager retains news before queuing this control message.
        recovery.lock().submitted_news.push((
            crate::executor_notices::WorkCall::of(&record),
            "Finished the build".to_string(),
        ));
        control_tx
            .send(RealtimeControl::Text(RealtimeText {
                params: ConversationTextParams {
                    text: "Finished the build".to_string(),
                    role: ConversationTextRole::Developer,
                    request_response: false,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
                items: None,
                generation: None,
                report: Some(crate::executor_notices::WorkCall::of(&record)),
            }))
            .await
            .unwrap();
        // The same channel orders this after delivery of the news.
        let (answer, quiet) = oneshot::channel();
        control_tx
            .send(RealtimeControl::Quiet(answer))
            .await
            .unwrap();
        assert!(quiet.await.unwrap().is_none());
        let wire = recovery
            .lock()
            .accept_voice_turn(RealtimeVoiceTurnAction::Stop, /*connected*/ true)
            .ok()
            .expect("voice is running")
            .unwrap();
        audio_tx
            .send(RealtimeAudioInput::VoiceTurn(wire))
            .await
            .unwrap();
        let checkpoint = loop {
            let (answer, quiet) = oneshot::channel();
            control_tx
                .send(RealtimeControl::Quiet(answer))
                .await
                .unwrap();
            if let Some(checkpoint) = quiet.await.unwrap() {
                break checkpoint;
            }
            tokio::task::yield_now().await;
        };
        let replacement = Arc::new(FakeVoiceSession::default());
        let (answer, applied) = oneshot::channel();
        control_tx
            .send(RealtimeControl::Rotate(
                rotation::Replacement {
                    revision: checkpoint.revision,
                    voice: replacement.clone(),
                    replayed: HashSet::new(),
                    ready: VoiceEvent::SessionUpdated {
                        instructions: None,
                        expires_at: None,
                    },
                    usage: Arc::new(AtomicU64::new(0)),
                },
                answer,
            ))
            .await
            .unwrap();
        assert!(applied.await.unwrap());
        assert!(
            replacement.commands().is_empty(),
            "rotation asks for no reply"
        );

        let Ok(RealtimeSpeech::CapabilityOutput(mut output)) = result("call_1", 0) else {
            unreachable!("tool result");
        };
        let note = text_entry(
            "[done] lookup: found".to_string(),
            ConversationTextRole::Developer,
            &origin(),
        );
        output.notes = vec![("call_1".to_string(), note.clone())];
        speech_tx
            .send(RealtimeSpeech::CapabilityOutput(output))
            .await
            .unwrap();
        while replacement.commands().len() < 2 {
            tokio::task::yield_now().await;
        }
        let generation = recovery.lock().accept_text();
        control_tx
            .send(RealtimeControl::Text(RealtimeText {
                params: ConversationTextParams {
                    text: "What happened?".to_string(),
                    role: ConversationTextRole::User,
                    request_response: true,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
                items: None,
                generation: Some(generation),
                report: None,
            }))
            .await
            .unwrap();
        loop {
            if replacement
                .commands()
                .iter()
                .any(|command| matches!(command, VoiceCommand::GenerateReply(_)))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        stop.cancel();
        task.await.unwrap();
        let commands = replacement.commands();
        let got_note = commands.iter().any(|command| {
            matches!(command,
            VoiceCommand::AppendContext(entries) if entries.contains(&note))
        });
        let got_news = commands.iter().any(|command| {
            matches!(command,
            VoiceCommand::AppendContext(entries) if entries.iter().any(|entry|
                matches!(&entry.body, EntryBody::ToolResult(result)
                    if result.output.to_text().as_deref() == Some("Finished the build"))))
        });
        let got_old_result = commands
            .iter()
            .any(|command| matches!(command, VoiceCommand::SubmitToolResult(_)));
        assert_eq!(
            (got_note, got_news, got_old_result),
            (true, true, false),
            "{commands:?}"
        );
    })
    .await
    .expect("rotation completes");
}

#[tokio::test]
async fn reconnect_keeps_an_outcome_until_its_delivery_succeeds() {
    use super::super::*;

    for stopped in [false, true] {
        let manager = RealtimeConversationManager::new();
        if stopped {
            manager.recovery.lock().end_session();
        }
        let note = text_entry(
            "[done] lookup: found".to_string(),
            ConversationTextRole::Developer,
            &origin(),
        );
        let Ok(RealtimeSpeech::CapabilityOutput(output)) = result("call_1", 0) else {
            unreachable!("tool result");
        };
        manager
            .capability_output(
                output.items,
                vec![("call_1".to_string(), note.clone())],
                output.tools,
                output.instructions,
                output.epoch,
                output.reply,
            )
            .await;
        let resend = manager
            .recovery
            .lock()
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
        let input = match resend.results {
            Some(result) => {
                assert!(
                    resend.notes.is_empty(),
                    "the held result carries its own note"
                );
                RealtimeAudioInput::ToolResult(result)
            }
            None => {
                assert_eq!(resend.notes, vec![note.clone()]);
                RealtimeAudioInput::Notes(resend.notes)
            }
        };
        let voice = Arc::new(FakeVoiceSession::default());
        voice.fail_next(VoiceError::transient(
            "connection lost during result delivery",
        ));
        let voice: Arc<dyn VoiceSession> = voice;
        let (events, _received) = async_channel::unbounded();
        let mut queue = RealtimeResponseCreateQueue::new(manager.recovery.clone());
        assert!(
            handle_user_audio_input(Ok(input), &voice, &events, &mut queue, &HashSet::new(),)
                .await
                .is_err()
        );

        let retry = manager
            .recovery
            .lock()
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
        assert_eq!(retry.notes, vec![note], "stopped: {stopped}");
        assert!(retry.results.is_none());
        handle_user_audio_input(
            Ok(RealtimeAudioInput::Notes(retry.notes)),
            &voice,
            &events,
            &mut queue,
            &HashSet::new(),
        )
        .await
        .expect("the retry succeeds");
        let settled = manager
            .recovery
            .lock()
            .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk);
        assert!(
            settled.notes.is_empty(),
            "delivered notes need no further retry"
        );
    }
}

#[tokio::test]
async fn news_survives_a_connection_lost_before_its_first_delivery() {
    use super::super::*;
    use codex_voice_test_support::fake::FakeVoiceAdapter;
    use std::time::Duration;

    tokio::time::timeout(Duration::from_secs(5), async {
        for (before_dispatch, disconnected) in [(true, false), (false, false), (true, true)] {
            let manager = RealtimeConversationManager::new();
            manager.recovery.lock().steps = Some(voice_steps::VoiceSteps::new());
            let adapter = Arc::new(FakeVoiceAdapter::default());
            for connection in 0..2 {
                let refused = manager.recovery.lock().refused.clone();
                let started = manager.start(RealtimeStart {
                    cancellation: CancellationToken::new(),
                    origin: origin(),
                    usage: None,
                    capabilities: None,
                    tool_context: None,
                    screen_context: false,
                    running_work: None,
                    history: Vec::new(),
                    adapter: adapter.clone(),
                    connection: VoiceConnection {
                        base_url: None,
                        api_key: String::new(),
                        headers: Vec::new(),
                    },
                    session_config: VoiceSessionConfig {
                        session_id: "news".to_string(),
                        model: None,
                        instructions: "Be JT.".to_string(),
                        tools: Vec::new(),
                        voice: "fake".to_string(),
                        mode: SessionMode::Conversation,
                        output: OutputModality::Text,
                        turn_detection: TurnDetection::Off,
                        transcription_model: None,
                        refused,
                    },
                    input_mode: RealtimeInputMode::PushToTalk,
                }).await.expect("start voice");
                let voice = adapter.connections()[connection].session.clone();
                if connection == 0 {
                    if before_dispatch {
                        manager.state.lock().await.as_ref().unwrap().stop_token.cancel();
                        while !manager.state.lock().await.as_ref().unwrap().input_task.is_finished() {
                            tokio::task::yield_now().await;
                        }
                    } else {
                        voice.fail_next(VoiceError::transient("lost while sending news"));
                    }
                    if disconnected {
                        manager.end_replaced().await;
                    }
                    let record = codex_executor::DelegationRecord::new(
                        "codex", std::path::PathBuf::from("/work"), "Fix the build".to_string(),
                        codex_executor::Strategy::Execute,
                    );
                    let accepted = manager.text_item_in(RealtimeText {
                        params: ConversationTextParams {
                            text: "Finished the build".to_string(),
                            role: ConversationTextRole::Developer,
                            request_response: true,
                            client_id: None,
                            expected_connection_id: None,
                            attachments: Vec::new(),
                        },
                        items: None,
                        generation: None,
                        report: Some(crate::executor_notices::WorkCall::of(&record)),
                    }).await;
                    assert_eq!(accepted.is_ok(), !disconnected);
                    while !disconnected && !manager.state.lock().await.as_ref().unwrap().input_task.is_finished() {
                        tokio::task::yield_now().await;
                    }
                } else {
                    if disconnected {
                        assert!(voice.commands().is_empty(), "held news asks for no reply by itself");
                        manager.text_item_in(RealtimeText {
                            params: ConversationTextParams {
                                text: "What happened?".to_string(),
                                role: ConversationTextRole::User,
                                request_response: true,
                                client_id: None,
                                expected_connection_id: None,
                                attachments: Vec::new(),
                            },
                            items: None,
                            generation: None,
                            report: None,
                        }).await.expect("the user's next input");
                    }
                    while !voice.commands().iter().any(|command| matches!(command, VoiceCommand::GenerateReply(_))) {
                        tokio::task::yield_now().await;
                    }
                    let commands = voice.commands();
                    let news = commands.iter().position(|command| matches!(command,
                        VoiceCommand::AppendContext(entries) if entries.iter().any(|entry|
                            matches!(&entry.body, EntryBody::ToolResult(result)
                                if result.output.to_text().as_deref() == Some("Finished the build")))));
                    let reply = commands.iter().position(|command| matches!(command, VoiceCommand::GenerateReply(_)));
                    manager.shutdown().await.expect("close voice");
                    assert!(matches!((news, reply), (Some(news), Some(reply)) if news < reply),
                        "news must precede its reply, before dispatch: {before_dispatch}");
                }
                drop(started);
            }
        }
    }).await.expect("recovery completes");
}

fn part(text: &str, answer_id: Option<&str>) -> Result<RealtimeSpeech, async_channel::RecvError> {
    Ok(RealtimeSpeech::StandaloneSpeech(Speech {
        text: text.to_string(),
        answer_id: answer_id.map(str::to_string),
        beat: None,
    }))
}

/// Thinking's long answer, split in three, then a notice and another answer, all waiting.
async fn answer_in_three_parts(voice: &FakeVoiceSession, queue: &mut RealtimeResponseCreateQueue) {
    for (text, answer_id) in [
        ("part one", Some("answer")),
        ("part two", Some("answer")),
        ("part three", Some("answer")),
        ("a notice", None),
        ("another answer", Some("other")),
    ] {
        handle_speech_output(part(text, answer_id), voice, queue, &HashSet::new())
            .await
            .expect("queued");
    }
}

#[tokio::test]
async fn interrupting_a_split_answer_drops_its_other_parts_and_nothing_else() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    answer_in_three_parts(&voice, &mut queue).await;
    assert_eq!(replies(&voice), vec!["say part one".to_string()]);

    // The user interrupts during part one.
    queue.cancel_active(&voice).await.expect("interrupted");
    for reason in ["cancelled", "notice", "other"] {
        queue.mark_finished(&voice, reason).await.expect("next");
    }

    assert_eq!(
        replies(&voice),
        vec!["say a notice".to_string(), "say another answer".to_string()]
    );
}

#[tokio::test]
async fn the_user_speaking_over_a_split_answer_drops_its_other_parts() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    answer_in_three_parts(&voice, &mut queue).await;
    assert_eq!(replies(&voice), vec!["say part one".to_string()]);

    // The provider stops its reply itself when the user starts speaking.
    queue.user_started_speaking();
    queue
        .mark_finished(&voice, "barged in")
        .await
        .expect("waits");
    queue.user_speaking = false;
    for reason in ["user answered", "notice", "other"] {
        queue.mark_finished(&voice, reason).await.expect("next");
    }

    assert_eq!(
        replies(&voice),
        vec!["say a notice".to_string(), "say another answer".to_string()]
    );
}

/// A reply that only speaks given words, such as slow thinking's answer, offers no tools: a
/// call in it is refused even when the step's reply so far called nothing.
#[tokio::test]
async fn a_call_in_a_reply_that_speaks_given_words_is_refused() {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let generation = recovery.lock().accept_text();
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    // The user's input gets a reply that calls nothing.
    queue
        .request_create(
            &voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "user",
        )
        .await
        .expect("asked");
    queue.mark_finished(&voice, "answered").await.expect("idle");
    // Then slow thinking's answer is spoken, and the model calls a tool in that reply.
    handle_speech_output(speech("Two meetings."), &voice, &mut queue, &HashSet::new())
        .await
        .expect("spoken");
    let admission = recovery
        .lock()
        .steps
        .as_mut()
        .expect("fast thinking")
        .admit("manage_delegation", "call_in_speech");

    assert_eq!(
        (
            replies(&voice).last().cloned(),
            matches!(
                admission,
                crate::realtime_conversation::voice_steps::Admission::Refuse(_)
            ),
        ),
        (Some("say Two meetings.".to_string()), true)
    );
}

// The confirmation step: a fresh check before each reply, and the confirmation reply.

/// A conversation with a proposed schedule and a question of its turn waiting for the user.
struct Waiting {
    session: std::sync::Arc<crate::session::session::Session>,
    turn: std::sync::Arc<crate::session::turn_context::TurnContext>,
    /// The turn's question, answered when this drops.
    _asking: tokio::task::JoinHandle<()>,
}

/// The turn's question, as the authority gate asks it.
fn gate_question() -> codex_protocol::request_user_input::RequestUserInputArgs {
    use codex_protocol::request_user_input::RequestUserInputQuestion;
    use codex_protocol::request_user_input::RequestUserInputQuestionOption;
    let option = |label: &str| RequestUserInputQuestionOption {
        label: label.to_string(),
        description: String::new(),
    };
    codex_protocol::request_user_input::RequestUserInputArgs {
        questions: vec![RequestUserInputQuestion {
            id: format!(
                "{}_call-gate",
                crate::tools::authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX
            ),
            header: "Approve tool call?".to_string(),
            question: "Allow the mail MCP server to run tool \"send\"?".to_string(),
            is_other: false,
            is_secret: false,
            options: Some(vec![
                option("Allow"),
                option(crate::tools::authority::TOOL_CALL_APPROVAL_ACCEPT_FOR_SESSION),
                option(crate::tools::authority::TOOL_CALL_APPROVAL_DENY),
            ]),
        }],
        is_blocking: true,
        auto_resolution_ms: None,
    }
}

impl Waiting {
    async fn new() -> Self {
        use codex_tools::ToolExecutor;
        let (session, turn, events) =
            crate::session::tests::make_session_and_context_with_rx().await;
        *session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
        crate::tools::handlers::ScheduleHandler::new()
            .handle(crate::tools::context::ToolInvocation {
                session: std::sync::Arc::clone(&session),
                step_context: crate::session::step_context::StepContext::for_test(
                    std::sync::Arc::clone(&turn),
                ),
                turn: std::sync::Arc::clone(&turn),
                cancellation_token: tokio_util::sync::CancellationToken::new(),
                tracker: std::sync::Arc::new(tokio::sync::Mutex::new(
                    crate::turn_diff_tracker::TurnDiffTracker::default(),
                )),
                call_id: "create-1".to_string(),
                tool_name: codex_tools::ToolName::plain("schedule"),
                source: crate::tools::context::ToolCallSource::Direct,
                payload: crate::tools::context::ToolPayload::Function {
                    arguments: serde_json::json!({
                        "action": "create",
                        "name": "Gym reminder",
                        "when": { "kind": "in", "duration": "30s" },
                        "reminder": "Go to the gym",
                    })
                    .to_string(),
                },
            })
            .await
            .expect("a proposal");
        let asking = tokio::spawn({
            let session = std::sync::Arc::clone(&session);
            let turn = std::sync::Arc::clone(&turn);
            async move {
                let _ = session
                    .request_user_input(&turn, "call-gate".to_string(), gate_question())
                    .await;
            }
        });
        loop {
            let event = events.recv().await.expect("the question goes out");
            if matches!(
                event.msg,
                codex_protocol::protocol::EventMsg::RequestUserInput(_)
            ) {
                break;
            }
        }
        Self {
            session,
            turn,
            _asking: asking,
        }
    }

    /// Nothing waits any more: the proposal is dropped and the question answered.
    async fn settle(&self) {
        assert!(crate::tools::handlers::ScheduleHandler::drop_proposal(
            &self.session,
            "create-1"
        ));
        self.session
            .notify_user_input_response(
                &self.turn.sub_id,
                codex_protocol::request_user_input::RequestUserInputResponse {
                    answers: [(
                        format!(
                            "{}_call-gate",
                            crate::tools::authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX
                        ),
                        codex_protocol::request_user_input::RequestUserInputAnswer {
                            answers: vec!["Allow".to_string()],
                        },
                    )]
                    .into(),
                },
            )
            .await;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !crate::awaiting_user::awaiting_user(&self.session)
                .await
                .is_empty()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("nothing waits");
    }
}

/// Voice's own tool, as the session offers it.
fn clock_tool() -> codex_protocol::tool_spec::FunctionTool {
    codex_protocol::tool_spec::FunctionTool {
        name: "clock__curr_time".to_string(),
        description: "The time.".to_string(),
        strict: false,
        deferred: false,
        parameters: codex_tools::JsonSchema::object(
            std::collections::BTreeMap::new(),
            /*required*/ None,
            /*additional_properties*/ None,
        ),
        output_schema: None,
    }
}

/// A queue of fast thinking for `waiting`'s conversation, on a voice with `capabilities`.
fn confirming_queue(
    waiting: &Waiting,
    capabilities: codex_voice::VoiceCapabilities,
) -> (
    SharedRecovery,
    FakeVoiceSession,
    RealtimeResponseCreateQueue,
) {
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let voice = FakeVoiceSession::new(capabilities);
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.origin = Some(origin());
    queue.session_instructions = Some("Be JT.".to_string());
    queue.session_tools = Some(vec![clock_tool()]);
    queue.waiting_for_user = Some(std::sync::Arc::downgrade(&waiting.session));
    (recovery, voice, queue)
}

/// The user's new input asks for a reply.
async fn user_input(
    recovery: &SharedRecovery,
    voice: &FakeVoiceSession,
    queue: &mut RealtimeResponseCreateQueue,
) {
    let generation = recovery.lock().accept_text();
    queue
        .request_create(
            voice,
            RealtimeResponseCreateOrigin::Input(generation),
            "test",
        )
        .await
        .expect("asked");
}

fn tool_names(tools: &[codex_protocol::tool_spec::FunctionTool]) -> Vec<&str> {
    tools.iter().map(|tool| tool.name.as_str()).collect()
}

const PENDING: &str = "# Pending Confirmation";

#[tokio::test]
async fn a_reply_while_something_waits_is_a_confirmation_step() {
    let waiting = Waiting::new().await;
    let (recovery, voice, mut queue) = confirming_queue(
        &waiting,
        codex_voice_test_support::fake::full_capabilities(),
    );

    user_input(&recovery, &voice, &mut queue).await;

    let requests = reply_requests(&voice);
    let [request] = requests.as_slice() else {
        panic!("one reply: {requests:?}");
    };
    let instructions = request.instructions.as_deref().unwrap_or_default();
    assert!(instructions.contains(PENDING), "{instructions}");
    assert!(
        instructions.contains("Do not use a preamble in this response."),
        "{instructions}"
    );
    assert!(
        !instructions.contains("Use short preambles"),
        "{instructions}"
    );
    assert_eq!(
        request.tools.as_deref().map(tool_names),
        Some(vec!["clock__curr_time", "resolve_request"])
    );
}

#[tokio::test]
async fn the_step_returns_to_routing_once_nothing_waits() {
    let waiting = Waiting::new().await;
    let (recovery, voice, mut queue) = confirming_queue(
        &waiting,
        codex_voice_test_support::fake::full_capabilities(),
    );
    user_input(&recovery, &voice, &mut queue).await;
    queue.mark_finished(&voice, "test").await.expect("done");
    voice.take_commands();

    waiting.settle().await;
    user_input(&recovery, &voice, &mut queue).await;

    let requests = reply_requests(&voice);
    let [request] = requests.as_slice() else {
        panic!("one reply: {requests:?}");
    };
    let instructions = request.instructions.as_deref().unwrap_or_default();
    assert!(!instructions.contains(PENDING), "{instructions}");
    assert!(
        instructions.contains("Use short preambles"),
        "{instructions}"
    );
    // The session's own tools, without the one that resolves.
    assert_eq!(request.tools, None);
}

/// Qwen takes no per-reply settings: the confirmation step's instructions and tools go in a
/// session update before the reply, and leave with the next ordinary step.
#[tokio::test]
async fn on_qwen_the_confirmation_step_goes_in_a_session_update() {
    let waiting = Waiting::new().await;
    let mut capabilities = codex_voice_test_support::fake::full_capabilities();
    capabilities.per_response_tool_choice = false;
    let (recovery, voice, mut queue) = confirming_queue(&waiting, capabilities);
    let updates = |voice: &FakeVoiceSession| {
        voice
            .take_commands()
            .into_iter()
            .filter_map(|command| match command {
                VoiceCommand::UpdateSession(update) => Some(update),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    user_input(&recovery, &voice, &mut queue).await;
    let confirming = updates(&voice);
    queue.mark_finished(&voice, "test").await.expect("done");
    waiting.settle().await;
    user_input(&recovery, &voice, &mut queue).await;
    let routing = updates(&voice);

    let [step] = confirming.as_slice() else {
        panic!("one update: {confirming:?}");
    };
    assert_eq!(
        step.tools.as_deref().map(tool_names),
        Some(vec!["clock__curr_time", "resolve_request"])
    );
    assert!(
        step.instructions
            .as_deref()
            .is_some_and(|text| text.starts_with("Be JT.") && text.contains(PENDING)),
        "{step:?}"
    );
    let [step] = routing.as_slice() else {
        panic!("one update: {routing:?}");
    };
    assert_eq!(
        step.tools.as_deref().map(tool_names),
        Some(vec!["clock__curr_time"])
    );
    assert!(
        step.instructions
            .as_deref()
            .is_some_and(|text| !text.contains(PENDING)),
        "{step:?}"
    );
}

/// What waits reaches the model as labelled results with the ids that answer it, never in its
/// instructions; once nothing waits, a snapshot says so.
#[tokio::test]
async fn waiting_requests_are_data_not_instructions() {
    let waiting = Waiting::new().await;
    let (recovery, voice, mut queue) = confirming_queue(
        &waiting,
        codex_voice_test_support::fake::full_capabilities(),
    );
    let results = |commands: &[VoiceCommand]| {
        commands
            .iter()
            .filter_map(|command| match command {
                VoiceCommand::AppendContext(entries) => Some(entries),
                _ => None,
            })
            .flatten()
            .filter_map(|entry| match &entry.body {
                EntryBody::ToolResult(ToolResultEntry {
                    name,
                    output: ToolOutput::Text(text),
                    ..
                }) => Some((name.clone().unwrap_or_default(), text.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    user_input(&recovery, &voice, &mut queue).await;
    let commands = voice.take_commands();
    let shown = results(&commands);
    let instructions = commands
        .iter()
        .find_map(|command| match command {
            VoiceCommand::GenerateReply(request) => request.instructions.clone(),
            _ => None,
        })
        .expect("a reply with its step");

    assert_eq!(
        shown
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["schedule", "request_user_input"]
    );
    let (_, proposal) = &shown[0];
    assert!(
        proposal.contains(r#""proposal_id":"create-1""#) && proposal.contains("Gym reminder"),
        "{proposal}"
    );
    let (_, question) = &shown[1];
    assert!(
        question.contains(r#""call_id":"call-gate""#)
            && question.contains(r#""question_id":"tool_call_approval_call-gate""#)
            && question.contains("Allow / Allow for this session / Deny"),
        "{question}"
    );
    for data in ["create-1", "Gym reminder", "call-gate", "mail MCP server"] {
        assert!(
            !instructions.contains(data),
            "{data} is in the instructions"
        );
    }

    // The same requests are not shown again; once nothing waits, a snapshot says so.
    queue.mark_finished(&voice, "test").await.expect("done");
    user_input(&recovery, &voice, &mut queue).await;
    assert_eq!(results(&voice.take_commands()), Vec::new());
    queue.mark_finished(&voice, "test").await.expect("done");
    waiting.settle().await;
    user_input(&recovery, &voice, &mut queue).await;
    let cleared = results(&voice.take_commands());
    let [(_, none)] = cleared.as_slice() else {
        panic!("one snapshot: {cleared:?}");
    };
    assert!(
        none.contains("no proposed schedule or question waits"),
        "{none}"
    );
}

/// A turn background news started is not the user's request: while a proposal and a question
/// wait, its report is no confirmation step, offers no tools, and gets none of the waiting data.
#[tokio::test]
async fn a_report_started_turn_gets_no_confirmation() {
    let waiting = Waiting::new().await;
    let (recovery, voice, mut queue) = confirming_queue(
        &waiting,
        codex_voice_test_support::fake::full_capabilities(),
    );
    let report = recovery.lock().accept_report();

    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(report), "news")
        .await
        .expect("asked");

    let commands = voice.take_commands();
    let [VoiceCommand::GenerateReply(request)] = commands.as_slice() else {
        panic!("only the report's reply: {commands:?}");
    };
    assert_eq!(
        (&request.tool_choice, &request.tools),
        (&Some(codex_voice::ToolChoice::None), &Some(Vec::new()))
    );
    assert!(
        request
            .instructions
            .as_deref()
            .is_some_and(|text| !text.contains(PENDING)),
        "{request:?}"
    );
}

/// Only the confirmation step admits the tool that resolves what waits for the user, as only it
/// offers it: once nothing waits, a call to it is refused and never runs.
#[tokio::test]
async fn only_the_confirmation_step_admits_the_resolve_tool() {
    let waiting = Waiting::new().await;
    let (recovery, voice, mut queue) = confirming_queue(
        &waiting,
        codex_voice_test_support::fake::full_capabilities(),
    );
    let admit = |call_id: &str| {
        recovery
            .lock()
            .steps
            .as_mut()
            .expect("fast thinking")
            .admit("resolve_request", call_id)
    };

    user_input(&recovery, &voice, &mut queue).await;
    let confirming = admit("resolve-1");
    queue.mark_finished(&voice, "test").await.expect("done");
    waiting.settle().await;
    user_input(&recovery, &voice, &mut queue).await;
    let routing = admit("resolve-2");

    assert_eq!(
        (confirming, routing),
        (
            crate::realtime_conversation::voice_steps::Admission::Run,
            crate::realtime_conversation::voice_steps::Admission::Refuse(
                crate::realtime_conversation::voice_steps::RESOLVE_OUTSIDE_CONFIRMATION.to_string()
            ),
        )
    );
}

/// A question that asks for the user's own words, not an approval, opens no confirmation step:
/// the reply routes as usual, so voice hands it to slow thinking.
#[tokio::test]
async fn a_question_opens_no_confirmation_step() {
    use codex_protocol::request_user_input::RequestUserInputQuestion;
    use codex_protocol::request_user_input::RequestUserInputQuestionOption;
    let (session, turn, events) = crate::session::tests::make_session_and_context_with_rx().await;
    *session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
    let _asking = tokio::spawn({
        let session = std::sync::Arc::clone(&session);
        async move {
            let option = |label: &str| RequestUserInputQuestionOption {
                label: label.to_string(),
                description: String::new(),
            };
            let _ = session
                .request_user_input(
                    &turn,
                    "call-color".to_string(),
                    codex_protocol::request_user_input::RequestUserInputArgs {
                        questions: vec![RequestUserInputQuestion {
                            id: "color".to_string(),
                            header: "Color".to_string(),
                            question: "Which color goes on the card?".to_string(),
                            is_other: true,
                            is_secret: false,
                            options: Some(vec![option("Red"), option("Blue")]),
                        }],
                        is_blocking: true,
                        auto_resolution_ms: None,
                    },
                )
                .await;
        }
    });
    loop {
        let event = events.recv().await.expect("the question goes out");
        if matches!(
            event.msg,
            codex_protocol::protocol::EventMsg::RequestUserInput(_)
        ) {
            break;
        }
    }
    assert_eq!(
        crate::awaiting_user::awaiting_user(&session).await.len(),
        1,
        "the question waits"
    );
    let recovery = SharedRecovery::new();
    recovery.lock().steps = Some(crate::realtime_conversation::voice_steps::VoiceSteps::new());
    let voice = FakeVoiceSession::new(codex_voice_test_support::fake::full_capabilities());
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.origin = Some(origin());
    queue.session_instructions = Some("Be JT.".to_string());
    queue.session_tools = Some(vec![clock_tool()]);
    queue.waiting_for_user = Some(std::sync::Arc::downgrade(&session));

    user_input(&recovery, &voice, &mut queue).await;

    let requests = reply_requests(&voice);
    let [request] = requests.as_slice() else {
        panic!("one reply: {requests:?}");
    };
    let instructions = request.instructions.as_deref().unwrap_or_default();
    assert!(!instructions.contains(PENDING), "{instructions}");
    assert!(
        instructions.contains("Use short preambles"),
        "{instructions}"
    );
    assert_eq!(request.tools, None);
}

/// A drawn explanation of three sentences, as slow thinking's tool leaves it.
fn explanation() -> Vec<codex_sketch::SpokenBeat> {
    let beats = ["One.", "Two.", "Three."].map(|say| {
        serde_json::json!({"say": say, "marks": [{"kind": "note", "x": 10, "y": 10, "text": say}]})
    });
    let arguments = serde_json::json!({"title": "Counting", "beats": beats});
    codex_sketch::Sketch::parse(&arguments.to_string(), &codex_sketch::Board::default())
        .expect("valid")
        .into_spoken("answer")
}

async fn queue_explanation(voice: &FakeVoiceSession, queue: &mut RealtimeResponseCreateQueue) {
    for beat in explanation() {
        let speech = Ok(RealtimeSpeech::StandaloneSpeech(Speech {
            text: beat.say().to_string(),
            answer_id: Some("answer".to_string()),
            beat: Some(beat),
        }));
        handle_speech_output(speech, voice, queue, &HashSet::new())
            .await
            .expect("queued");
    }
}

/// The provider's reply to the last speech asked for.
fn created(
    voice: &FakeVoiceSession,
    reply: &str,
) -> codex_protocol::protocol::RealtimeResponseCreated {
    let request = voice
        .take_commands()
        .into_iter()
        .rev()
        .find_map(|command| match command {
            VoiceCommand::Say { request, .. } => Some(request.0),
            _ => None,
        });
    codex_protocol::protocol::RealtimeResponseCreated {
        response_id: Some(reply.to_string()),
        request_id: request,
    }
}

/// Each sentence's drawings go out with the reply that speaks it, never with another reply.
#[tokio::test]
async fn each_sentence_is_drawn_with_the_reply_that_speaks_it() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    queue_explanation(&voice, &mut queue).await;

    let other = codex_protocol::protocol::RealtimeResponseCreated {
        response_id: Some("other".to_string()),
        request_id: None,
    };
    assert_eq!(queue.begin_beat(&other), None);
    let mut drawn = Vec::new();
    for reply in ["r1", "r2", "r3"] {
        let beat = queue
            .begin_beat(&created(&voice, reply))
            .expect("a sentence");
        drawn.push((beat.reply_id, beat.index, beat.count, beat.text));
        queue.mark_finished(&voice, "spoken").await.expect("next");
    }
    assert_eq!(
        drawn,
        [("r1", 0, "One."), ("r2", 1, "Two."), ("r3", 2, "Three.")].map(|(reply, index, text)| (
            reply.to_string(),
            index,
            3,
            text.to_string()
        ))
    );
}

#[tokio::test]
async fn interrupting_an_explanation_drops_its_other_sentences_and_their_drawings() {
    let voice = FakeVoiceSession::default();
    let mut queue = RealtimeResponseCreateQueue::new(SharedRecovery::new());
    queue_explanation(&voice, &mut queue).await;
    assert!(queue.begin_beat(&created(&voice, "r1")).is_some());

    queue.user_started_speaking();
    queue
        .mark_finished(&voice, "barged in")
        .await
        .expect("waits");
    queue.user_speaking = false;
    queue.mark_finished(&voice, "quiet").await.expect("idle");

    assert_eq!(replies(&voice), Vec::<String>::new());
    assert_eq!(queue.begin_beat(&created(&voice, "r2")), None);
}
