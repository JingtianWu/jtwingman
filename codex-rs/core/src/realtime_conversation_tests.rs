use super::RealtimeInputTask;
use super::RealtimeInputTaskExit;
use super::classify_realtime_input_error;
use super::recovery::SharedRecovery;
use super::run_realtime_input_task;
use super::speech_parts;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use codex_voice_test_support::fake::FakeVoiceSession;
use pretty_assertions::assert_eq;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::Level;

/// The events logged on this thread, each as its level and message.
#[derive(Clone, Default)]
struct LoggedEvents(Arc<Mutex<Vec<(Level, String)>>>);

impl LoggedEvents {
    fn take(&self) -> Vec<(Level, String)> {
        std::mem::take(
            &mut *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl tracing::Subscriber for LoggedEvents {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Message<'a>(&'a mut String);
        impl tracing::field::Visit for Message<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    *self.0 = format!("{value:?}");
                }
            }
        }
        let mut message = String::new();
        event.record(&mut Message(&mut message));
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((*event.metadata().level(), message));
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Runs a connection's input task until the voice session's `error` ends it, and returns how
/// the task ended and the events it sent the HUD.
async fn end_the_connection_with(
    error: VoiceError,
    api_key: &str,
) -> (RealtimeInputTaskExit, Vec<RealtimeEvent>) {
    let recovery = SharedRecovery::new();
    let connection = recovery
        .lock()
        .begin_connection(RealtimeInputMode::PushToTalk, RealtimeInputMode::PushToTalk)
        .connection;
    let voice = Arc::new(FakeVoiceSession::default());
    // The senders stay open, so only the voice event can end the task.
    let (_control_tx, control_rx) = async_channel::unbounded();
    let (_speech_tx, speech_rx) = async_channel::unbounded();
    let (_audio_tx, audio_rx) = async_channel::unbounded();
    let (events_tx, events_rx) = async_channel::unbounded();
    voice.send_event(VoiceEvent::Error(error));
    let exit = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_realtime_input_task(RealtimeInputTask {
            recovery,
            origin: EntryOrigin {
                runtime: EntryRuntime::Voice,
                provider: String::new(),
                api: String::new(),
                model: String::new(),
                base_url_hash: None,
                session_hash: None,
            },
            usage: None,
            connection,
            resend: Vec::new(),
            replayed: HashSet::new(),
            voice,
            api_key: api_key.to_string(),
            session_id: "voice".to_string(),
            session_settings: codex_voice::SessionUpdate::default(),
            tool_context: None,
            screen_context: false,
            running_work: None,
            waiting_for_user: None,
            control_rx,
            speech_rx,
            audio_rx,
            events_tx,
            stop_token: CancellationToken::new(),
        }),
    )
    .await
    .expect("the error ends the connection");
    let mut events = Vec::new();
    while let Ok(event) = events_rx.try_recv() {
        events.push(event);
    }
    (exit, events)
}

#[tokio::test]
async fn the_providers_message_is_logged_with_the_failure() {
    let logged = LoggedEvents::default();
    let _guard = tracing::subscriber::set_default(logged.clone());
    let key = "sk-voice-key";
    let idle = format!(
        "Your session was closed because no user input was received for 300 seconds. ({key})\u{1b}[31m"
    );
    let outage = format!("Internal error ({key})\n");

    let (exit, events) =
        end_the_connection_with(VoiceError::new(VoiceErrorClass::Idle, idle.clone()), key).await;
    assert!(matches!(exit, RealtimeInputTaskExit::Terminal));
    assert_eq!(events, vec![RealtimeEvent::IdleEnded(idle)]);
    let (exit, events) = end_the_connection_with(VoiceError::transient(outage.clone()), key).await;
    assert!(matches!(exit, RealtimeInputTaskExit::Terminal));
    assert_eq!(events, vec![RealtimeEvent::Error(outage)]);

    let logged = logged.take();
    for expected in [
        (
            Level::WARN,
            "the voice provider ended the session for idleness: Your session was closed \
             because no user input was received for 300 seconds. ([REDACTED])\\u{1b}[31m",
        ),
        (
            Level::ERROR,
            "realtime stream error event received: Internal error ([REDACTED])\\n",
        ),
    ] {
        assert!(
            logged
                .iter()
                .any(|(level, message)| (*level, message.as_str()) == expected),
            "{expected:?} was not logged: {logged:?}"
        );
    }
    assert!(
        logged.iter().all(|(_, message)| !message.contains(key)),
        "the key was logged: {logged:?}"
    );
}

#[test]
fn classifies_voice_command_failures_as_transport_loss() {
    assert!(matches!(
        classify_realtime_input_error(
            VoiceError::transient("failed to send realtime request").into()
        ),
        RealtimeInputTaskExit::TransportLost {
            err: VoiceError {
                class: VoiceErrorClass::Transient,
                ..
            }
        }
    ));
    assert!(matches!(
        classify_realtime_input_error(anyhow::anyhow!("input channel closed")),
        RealtimeInputTaskExit::Terminal
    ));
}

#[test]
fn a_transcription_session_needs_only_the_shells_input_and_transcripts() {
    let conversation = codex_voice::VoiceSessionConfig {
        refused: Default::default(),
        session_id: "voice".to_string(),
        model: None,
        instructions: String::new(),
        tools: Vec::new(),
        voice: "marin".to_string(),
        mode: codex_voice::SessionMode::Conversation,
        output: codex_voice::OutputModality::Audio,
        turn_detection: super::turn_detection(
            codex_protocol::protocol::RealtimeInputMode::PushToTalk,
            /*jt_replies*/ true,
        ),
        transcription_model: None,
    };
    let transcription = codex_voice::VoiceSessionConfig {
        refused: Default::default(),
        mode: codex_voice::SessionMode::Transcription,
        ..conversation.clone()
    };
    let shell_audio = codex_voice::AudioFormat {
        encoding: codex_voice::AudioEncoding::Pcm16,
        sample_rate_hz: 24_000,
        channels: 1,
    };

    pretty_assertions::assert_eq!(
        super::voice_requirements(&conversation),
        codex_voice::VoiceRequirements {
            audio_output: true,
            tool_calls: true,
            user_transcription: true,
            video_frames: false,
            context_editing: Some(codex_voice::ContextEditing::Append),
            input_audio_format: Some(shell_audio),
            output_audio_format: Some(shell_audio),
        }
    );
    pretty_assertions::assert_eq!(
        super::voice_requirements(&transcription),
        codex_voice::VoiceRequirements {
            user_transcription: true,
            input_audio_format: Some(shell_audio),
            ..codex_voice::VoiceRequirements::default()
        }
    );
}

#[test]
fn exact_speech_is_whole_where_the_provider_sets_no_limit() {
    let long = "Point one says what changed. ".repeat(1_000);

    assert_eq!(speech_parts(&long, /*max_chars*/ None), vec![long.clone()]);
}

#[test]
fn exact_speech_past_a_providers_limit_is_split_after_whole_sentences() {
    let text = "It costs 3.50 today. Then... it rose! Did it?\u{201d} 价格涨了。好的\nDone.";
    let parts = speech_parts(text, Some(24));

    assert_eq!(
        parts,
        vec![
            "It costs 3.50 today. ".to_string(),
            "Then... it rose! ".to_string(),
            "Did it?\u{201d} 价格涨了。好的\nDone.".to_string(),
        ]
    );
    assert_eq!(parts.concat(), text);
}

#[test]
fn a_sentence_longer_than_the_limit_is_split_between_words() {
    let text = "one two three four five six seven";
    let parts = speech_parts(text, Some(10));

    assert_eq!(
        parts,
        vec![
            "one two ".to_string(),
            "three ".to_string(),
            "four five ".to_string(),
            "six seven".to_string(),
        ]
    );
    assert!(parts.iter().all(|part| part.chars().count() <= 10));
}

#[test]
fn speech_parts_preserve_whitespace_at_character_boundaries() {
    for text in [
        "abcdefghij next",
        "abcdefghij ",
        "          next",
        "First.\n\n          Next.",
        "你好世界你好世界你好 下一句",
    ] {
        let parts = speech_parts(text, Some(10));

        pretty_assertions::assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|part| part.chars().count() <= 10));
    }
}

/// Qwen voice goes to the region of the key's endpoint; a key saved with none takes the region
/// of the provider's configured base URL, as the key's row in the Models dialog names it, and
/// only then the international host.
#[test]
fn qwen_voice_without_a_key_region_takes_the_providers_base_url() {
    let china = "https://dashscope.aliyuncs.com/compatible-mode/v1";
    let international = "https://dashscope-intl.aliyuncs.com/compatible-mode/v1";
    let endpoint =
        |key: Option<&str>, provider: Option<&str>| super::qwen_voice_endpoint(key, provider);
    assert_eq!(
        [
            endpoint(None, Some(china)),
            endpoint(Some(international), Some(china)),
            endpoint(None, None),
        ],
        [
            codex_api::qwen_realtime_endpoint(Some(china)),
            codex_api::qwen_realtime_endpoint(Some(international)),
            codex_api::qwen_realtime_endpoint(None),
        ]
    );
    assert_ne!(
        codex_api::qwen_realtime_endpoint(Some(china)),
        codex_api::qwen_realtime_endpoint(None)
    );
}
