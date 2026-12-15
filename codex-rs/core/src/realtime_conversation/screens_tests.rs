use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use codex_extension_api::ExtensionFuture;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_protocol::protocol::ConversationTextRole;
use codex_voice::ContextEdit;
use codex_voice::VoiceSession;
use codex_voice_test_support::fake::FakeVoiceSession;
use codex_voice_test_support::fake::VoiceCommand;
use pretty_assertions::assert_eq;

use super::super::recovery::SharedRecovery;
use super::super::response_queue::RealtimeResponseCreateOrigin;
use super::super::response_queue::RealtimeResponseCreateQueue;
use crate::tools::step_context::DisplayScreenshot;
use crate::tools::step_context::ScreenContext;
use crate::tools::step_context::ToolStepContext;
use crate::tools::step_context::ToolStepContextSource;

/// A stand-in desktop with one display, counting its captures.
#[derive(Default)]
struct StandInDisplays {
    captures: AtomicUsize,
}

impl ToolStepContext for StandInDisplays {
    fn tools(&self) -> &[&str] {
        &[]
    }

    fn gather(&self, _screens: ScreenContext) -> ExtensionFuture<'_, Option<String>> {
        Box::pin(async { None })
    }

    fn displays(&self) -> ExtensionFuture<'_, Vec<DisplayScreenshot>> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            vec![DisplayScreenshot {
                monitor: 1,
                label: "Built-in (main)".to_string(),
                image_url: "data:image/png;base64,aGk=".to_string(),
            }]
        })
    }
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

/// A reply to background news gets no screens; the reply to the user's words gets one item of
/// every display's label and screenshot, placed just before those words, before it is asked for.
#[tokio::test]
async fn only_the_reply_to_the_users_words_carries_the_screens_just_before_them() {
    let recovery = SharedRecovery::new();
    let voice = FakeVoiceSession::default();
    let displays = Arc::new(StandInDisplays::default());
    let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
    queue.origin = Some(origin());
    queue.screen_context = true;
    queue.tool_context = Some(ToolStepContextSource(displays.clone()));
    let words = super::super::text_entry(
        "What's on my screen?".to_string(),
        ConversationTextRole::User,
        &origin(),
    );
    voice
        .append_context(vec![words.clone()])
        .await
        .expect("the user's words");
    let words = voice.item_ids(&words).remove(0);
    queue.user_item = Some(words.clone());

    let news = recovery.lock().accept_report();
    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(news), "news")
        .await
        .expect("news asked");
    queue
        .mark_finished(&voice, "news done")
        .await
        .expect("finished");
    assert_eq!(
        displays.captures.load(Ordering::SeqCst),
        0,
        "news gets none"
    );
    voice.take_commands();

    let user = recovery.lock().accept_text();
    queue
        .request_create(&voice, RealtimeResponseCreateOrigin::Input(user), "user")
        .await
        .expect("reply asked");

    let commands = voice.take_commands();
    let [
        VoiceCommand::EditContext(ContextEdit {
            prepend,
            insert_before: Some((before, entries)),
            remove,
        }),
        VoiceCommand::GenerateReply(_),
    ] = commands.as_slice()
    else {
        panic!("the screens, then the reply: {commands:?}");
    };
    assert_eq!(
        (prepend.len(), remove.len(), before, entries.len()),
        (0, 0, &words, 1)
    );
    assert_eq!(
        entries[0].body,
        EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content: vec![
                EntryContent::Text {
                    text: "Current display screenshot monitor=1 label=Built-in (main)".to_string(),
                },
                EntryContent::Image {
                    url: "data:image/png;base64,aGk=".to_string(),
                    detail: None,
                },
            ],
            phase: None,
            signature: None,
        })
    );
    assert_eq!(displays.captures.load(Ordering::SeqCst), 1);
}

/// With the setting off, or on a voice that cannot take images, nothing is captured.
#[tokio::test]
async fn without_screen_context_nothing_is_captured() {
    let mut capabilities = codex_voice_test_support::fake::full_capabilities();
    capabilities.image_input = false;
    for (setting, voice) in [
        (false, FakeVoiceSession::default()),
        (true, FakeVoiceSession::new(capabilities)),
    ] {
        let recovery = SharedRecovery::new();
        let displays = Arc::new(StandInDisplays::default());
        let mut queue = RealtimeResponseCreateQueue::new(recovery.clone());
        queue.origin = Some(origin());
        queue.screen_context = setting;
        queue.tool_context = Some(ToolStepContextSource(displays.clone()));
        let words = super::super::text_entry(
            "What's on my screen?".to_string(),
            ConversationTextRole::User,
            &origin(),
        );
        voice
            .append_context(vec![words.clone()])
            .await
            .expect("the user's words");
        queue.user_item = voice.item_ids(&words).first().cloned();
        let user = recovery.lock().accept_text();
        queue
            .request_create(&voice, RealtimeResponseCreateOrigin::Input(user), "user")
            .await
            .expect("reply asked");

        assert_eq!(displays.captures.load(Ordering::SeqCst), 0, "{setting}");
        assert!(
            !voice
                .commands()
                .iter()
                .any(|command| matches!(command, VoiceCommand::EditContext(_))),
            "{setting}"
        );
    }
}
