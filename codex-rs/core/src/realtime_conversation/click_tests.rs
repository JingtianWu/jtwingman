//! The user clicks an answer or a control: voice stops as for a typed message, nothing replies to
//! the click, and nothing about what no longer waits is spoken.

use super::RealtimeResponseCreateOrigin;
use super::news_hold_tests::Voice;
use super::news_hold_tests::origin;
use super::news_hold_tests::played;
use crate::executor_notices::WorkCall;
use crate::realtime_conversation::ClickedData;
use crate::realtime_conversation::handle_click_input;
use codex_history::entry::EntryBody;
use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use codex_protocol::protocol::RealtimeResponseCreated;
use codex_voice::ReplyRequest;
use codex_voice_test_support::fake::FakeVoiceSession;
use codex_voice_test_support::fake::VoiceCommand;
use pretty_assertions::assert_eq;

/// Voice with an inbox whose waiting requests it is told about.
struct Asking {
    voice: Voice,
    inbox: Inbox,
    _home: tempfile::TempDir,
}

impl Asking {
    fn new() -> Self {
        Self::on(FakeVoiceSession::default())
    }

    /// On a provider that takes no settings with each reply, as Qwen does.
    fn on_qwen() -> Self {
        let mut capabilities = codex_voice_test_support::fake::full_capabilities();
        capabilities.per_response_tool_choice = false;
        Self::on(FakeVoiceSession::new(capabilities))
    }

    fn on(session: FakeVoiceSession) -> Self {
        let home = tempfile::tempdir().expect("home");
        let mut voice = Voice::new();
        voice.voice = session;
        Self {
            voice,
            inbox: Inbox::open(home.path().join("inbox")),
            _home: home,
        }
    }

    /// Background work asks for `what`; returns its inbox item.
    async fn asks(&mut self, what: &str) -> String {
        let item = self
            .inbox
            .raise(NewItem::new(
                format!("{}/{what}", uuid::Uuid::now_v7()),
                ItemKind::Waiting,
                what,
            ))
            .expect("kept")
            .expect("new");
        crate::executor_notices::given_to_voice(&item.id, &self.inbox);
        self.voice
            .news(
                &item.id,
                &format!("It waits for the user to decide: {what}."),
            )
            .await;
        item.id
    }

    fn answered(&self, item: &str) {
        self.inbox.resolve(item).expect("resolved");
    }

    /// The reply last asked for starts; with `heard`, its audio plays.
    fn reply_starts(&mut self, request: &ReplyRequest, heard: bool) {
        self.voice.recovery.lock().response_created(
            self.voice.connection,
            &RealtimeResponseCreated {
                response_id: Some("resp".to_string()),
                request_id: Some(request.id.0.clone()),
            },
        );
        self.voice.queue.mark_started();
        if heard {
            self.voice.queue.reply_spoke();
            self.voice.recovery.lock().heard(&played("resp"));
        }
    }

    /// The click reaches voice, with `text` as what its context is told.
    async fn clicks(&mut self, text: Option<&str>) {
        let record = codex_executor::DelegationRecord::new(
            "computer_use",
            std::path::PathBuf::from("/work"),
            "Open the news".to_string(),
            codex_executor::Strategy::Execute,
        );
        handle_click_input(
            text.map(|text| ClickedData {
                call: WorkCall::of(&record),
                text: text.to_string(),
                items: None,
            }),
            &self.voice.voice,
            &mut self.voice.queue,
            &origin(),
        )
        .await
        .expect("click");
    }

    async fn cancel_is_done(&mut self) {
        self.voice
            .queue
            .mark_finished(&self.voice.voice, "cancelled")
            .await
            .expect("finished");
    }
}

fn only_reply(asked: Vec<VoiceCommand>) -> ReplyRequest {
    let [VoiceCommand::GenerateReply(request)] = asked.as_slice() else {
        panic!("one reply is asked for: {asked:?}");
    };
    request.clone()
}

/// What the click put in voice's context, as results of a tool.
fn told(commands: &[VoiceCommand]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|command| match command {
            VoiceCommand::AppendContext(entries) => Some(entries),
            _ => None,
        })
        .flatten()
        .filter_map(|entry| match &entry.body {
            EntryBody::ToolResult(result) => match &result.output {
                codex_history::entry::ToolOutput::Text(text) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn approving_while_the_question_is_read_stops_it_and_asks_for_no_reply() {
    for mut asking in [Asking::new(), Asking::on_qwen()] {
        let item = asking.asks("Bring Chrome to the front").await;
        let question = only_reply(asking.voice.asked());
        asking.reply_starts(&question, /*heard*/ true);

        asking.answered(&item);
        asking.clicks(Some("the user chose Approve")).await;
        let commands = asking.voice.voice.take_commands();
        assert!(
            matches!(commands.first(), Some(VoiceCommand::Interrupt)),
            "{commands:?}"
        );
        assert_eq!(told(&commands), vec!["the user chose Approve".to_string()]);
        asking.cancel_is_done().await;
        assert_eq!(
            asking.voice.asked(),
            Vec::new(),
            "nothing answers the click"
        );
    }
}

#[tokio::test]
async fn a_question_answered_while_it_is_queued_is_never_read() {
    for mut asking in [Asking::new(), Asking::on_qwen()] {
        asking
            .voice
            .speak("Here is the weather.", Some("answer"))
            .await;
        asking.voice.asked();
        let item = asking.asks("Bring Chrome to the front").await;
        assert_eq!(asking.voice.asked(), Vec::new(), "the question is queued");

        asking.answered(&item);
        asking.clicks(Some("the user chose Approve")).await;
        assert_eq!(asking.voice.asked(), vec![VoiceCommand::Interrupt]);
        asking.cancel_is_done().await;
        assert_eq!(asking.voice.asked(), Vec::new());
    }
}

/// No click: the user answered by voice or text, or the request was withdrawn or expired.
#[tokio::test]
async fn a_question_that_no_longer_waits_is_dropped_however_it_was_answered() {
    let mut asking = Asking::new();
    asking.voice.speak("Done, approved.", Some("answer")).await;
    asking.voice.asked();
    let item = asking.asks("Bring Chrome to the front").await;
    asking.answered(&item);
    asking.voice.reply_played().await;
    assert_eq!(asking.voice.asked(), Vec::new());

    // It holds back nothing that comes after it.
    asking.asks("Delete the file").await;
    only_reply(asking.voice.asked());
}

#[tokio::test]
async fn the_next_question_right_after_a_click_is_read_once() {
    let mut asking = Asking::new();
    let first = asking.asks("Bring Chrome to the front").await;
    let question = only_reply(asking.voice.asked());
    asking.reply_starts(&question, /*heard*/ true);
    asking.answered(&first);
    asking.clicks(Some("the user chose Approve")).await;
    // It arrives before the cancel is done.
    asking.asks("Open a private window").await;
    assert_eq!(asking.voice.asked(), vec![VoiceCommand::Interrupt]);
    asking.cancel_is_done().await;
    let next = only_reply(asking.voice.asked());
    asking.reply_starts(&next, /*heard*/ true);
    asking.voice.reply_played().await;
    assert_eq!(asking.voice.asked(), Vec::new());
}

#[tokio::test]
async fn other_news_is_still_told_after_a_click_before_it_was_heard() {
    let mut asking = Asking::new();
    let first = asking.asks("Bring Chrome to the front").await;
    let question = only_reply(asking.voice.asked());
    asking.reply_starts(&question, /*heard*/ false);
    asking.voice.news("ntc_build", "The build finished.").await;
    asking.answered(&first);
    asking.clicks(Some("the user chose Approve")).await;
    asking.cancel_is_done().await;
    let asked = asking.voice.asked();
    let [VoiceCommand::Interrupt, VoiceCommand::GenerateReply(_)] = asked.as_slice() else {
        panic!("the other news is told: {asked:?}");
    };
}

#[tokio::test]
async fn stopping_work_during_an_explanation_drops_its_other_sentences() {
    let mut asking = Asking::new();
    asking.voice.speak("First, the sun.", Some("drawing")).await;
    asking.voice.speak("Then, the moon.", Some("drawing")).await;
    asking.voice.asked();
    asking.voice.queue.mark_started();
    asking.clicks(/*text*/ None).await;
    assert_eq!(asking.voice.asked(), vec![VoiceCommand::Interrupt]);
    asking.cancel_is_done().await;
    asking.clicks(Some("the user stopped the work")).await;
    assert_eq!(asking.voice.asked(), Vec::new());
}

/// A click never loses what the user asked for: a reply cut off before it said anything is asked
/// for again, and one that had begun to speak is not.
#[tokio::test]
async fn a_request_voice_had_not_begun_to_answer_is_still_answered() {
    for (heard, expected) in [(false, 1), (true, 0)] {
        let mut asking = Asking::new();
        let generation = asking.voice.recovery.lock().accept_text();
        asking
            .voice
            .queue
            .request_create(
                &asking.voice.voice,
                RealtimeResponseCreateOrigin::Input(generation),
                "test",
            )
            .await
            .expect("asked");
        let request = only_reply(asking.voice.asked());
        asking.reply_starts(&request, heard);
        asking.clicks(Some("the user chose Approve")).await;
        assert_eq!(asking.voice.asked(), vec![VoiceCommand::Interrupt]);
        asking.cancel_is_done().await;
        assert_eq!(asking.voice.asked().len(), expected, "heard: {heard}");
    }
}
