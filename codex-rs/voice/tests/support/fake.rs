//! A voice session with no provider behind it: it records what JT asks, fails when told to,
//! and delivers the events a test sends.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use codex_history::entry::ConversationEntry;
use codex_voice::AudioFormat;
use codex_voice::AudioFrame;
use codex_voice::AudioPosition;
use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::ContextItem;
use codex_voice::ContextUpdate;
use codex_voice::ItemId;
use codex_voice::ItemTranscript;
use codex_voice::ReplyRequest;
use codex_voice::RequestId;
use codex_voice::SessionUpdate;
use codex_voice::TurnDetection;
use codex_voice::VoiceAdapter;
use codex_voice::VoiceCapabilities;
use codex_voice::VoiceConnection;
use codex_voice::VoiceError;
use codex_voice::VoiceEvent;
use codex_voice::VoiceFuture;
use codex_voice::VoiceSession;
use codex_voice::VoiceSessionConfig;
use codex_voice::VoiceToolResult;

/// What JT asked of the session, in order.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceCommand {
    UpdateSession(SessionUpdate),
    UpdateTurnDetection(TurnDetection),
    UpdateContext(Vec<ContextItem>),
    EditContext(ContextEdit),
    AppendContext(Vec<ConversationEntry>),
    PushAudio(AudioFrame),
    PushVideo(String),
    CommitAudio,
    ClearAudio,
    GenerateReply(ReplyRequest),
    Interrupt,
    Truncate(AudioPosition, u64),
    PlaybackFinished(AudioPosition),
    Say { text: String, request: RequestId },
    DescribeImage { image_url: String, question: String },
    SubmitToolResult(VoiceToolResult),
    Close,
}

/// What a fake session answers about any image.
pub const DESCRIBED_IMAGE: &str = "A described image.";

/// A provider that can do everything JT asks.
pub fn full_capabilities() -> VoiceCapabilities {
    let pcm = AudioFormat {
        encoding: codex_voice::AudioEncoding::Pcm16,
        sample_rate_hz: 24_000,
        channels: 1,
    };
    VoiceCapabilities {
        message_truncation: true,
        turn_detection: true,
        can_disable_turn_detection: true,
        user_transcription: true,
        auto_tool_reply_generation: false,
        audio_output: true,
        manual_function_calls: true,
        supports_overlapping_speech: false,
        context_editing: ContextEditing::Edit,
        mutable_instructions: true,
        mutable_tools: true,
        per_response_tool_choice: true,
        supports_say: true,
        max_say_chars: None,
        input_audio_formats: vec![pcm],
        output_audio_formats: vec![pcm],
        handles_input_audio_barge_in: true,
        supports_tool_calls: true,
        image_input: true,
        supports_image_description: true,
        supports_video_frames: true,
        supports_session_resumption: false,
        provider_native_delegation: false,
    }
}

#[derive(Default)]
struct State {
    commands: Vec<VoiceCommand>,
    failures: VecDeque<VoiceError>,
    items: Vec<ItemId>,
}

pub struct FakeVoiceSession {
    capabilities: VoiceCapabilities,
    state: Mutex<State>,
    events: async_channel::Receiver<VoiceEvent>,
    sender: async_channel::Sender<VoiceEvent>,
}

impl Default for FakeVoiceSession {
    fn default() -> Self {
        Self::new(full_capabilities())
    }
}

impl FakeVoiceSession {
    pub fn new(capabilities: VoiceCapabilities) -> Self {
        let (sender, events) = async_channel::unbounded();
        Self {
            capabilities,
            state: Mutex::new(State::default()),
            events,
            sender,
        }
    }

    /// Everything asked so far, in order.
    pub fn commands(&self) -> Vec<VoiceCommand> {
        self.state().commands.clone()
    }

    /// Takes everything asked so far.
    pub fn take_commands(&self) -> Vec<VoiceCommand> {
        std::mem::take(&mut self.state().commands)
    }

    /// The next command fails with `error`, after it is recorded.
    pub fn fail_next(&self, error: VoiceError) {
        self.state().failures.push_back(error);
    }

    /// An event the session delivers next.
    pub fn send_event(&self, event: VoiceEvent) {
        let _ = self.sender.try_send(event);
    }

    /// Ends the session's events.
    pub fn end(&self) {
        self.sender.close();
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn record(&self, command: VoiceCommand) -> Result<(), VoiceError> {
        let mut state = self.state();
        state.commands.push(command);
        state.failures.pop_front().map_or(Ok(()), Err)
    }

    fn command(&self, command: VoiceCommand) -> VoiceFuture<'_, ()> {
        let result = self.record(command);
        Box::pin(async move { result })
    }
}

fn entry_item(entry: &ConversationEntry) -> Option<ItemId> {
    entry.id.clone().map(ItemId)
}

impl VoiceSession for FakeVoiceSession {
    fn capabilities(&self) -> &VoiceCapabilities {
        &self.capabilities
    }

    fn update_session(&self, update: SessionUpdate) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::UpdateSession(update))
    }

    fn update_turn_detection(&self, turn_detection: TurnDetection) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::UpdateTurnDetection(turn_detection))
    }

    fn update_context(&self, context: Vec<ContextItem>) -> VoiceFuture<'_, ContextUpdate> {
        let items = context
            .iter()
            .filter_map(|item| match item {
                ContextItem::Entry(entry) => entry_item(entry),
                ContextItem::Keep(id) => Some(id.clone()),
            })
            .collect();
        let result = self.record(VoiceCommand::UpdateContext(context));
        if result.is_ok() {
            self.state().items = items;
        }
        Box::pin(async move { result.map(|()| ContextUpdate::default()) })
    }

    fn edit_context(&self, edit: ContextEdit) -> VoiceFuture<'_, ContextUpdate> {
        let prepend = edit
            .prepend
            .iter()
            .filter_map(entry_item)
            .collect::<Vec<_>>();
        let remove = edit.remove.clone();
        let result = self.record(VoiceCommand::EditContext(edit));
        if result.is_ok() {
            let mut state = self.state();
            state.items.retain(|item| !remove.contains(item));
            state.items.splice(0..0, prepend);
        }
        Box::pin(async move { result.map(|()| ContextUpdate::default()) })
    }

    fn append_context(&self, entries: Vec<ConversationEntry>) -> VoiceFuture<'_, ()> {
        let items = entries.iter().filter_map(entry_item).collect::<Vec<_>>();
        let result = self.record(VoiceCommand::AppendContext(entries));
        if result.is_ok() {
            self.state().items.extend(items);
        }
        Box::pin(async move { result })
    }

    fn context_items(&self) -> Vec<ItemId> {
        self.state().items.clone()
    }

    fn item_ids(&self, entry: &ConversationEntry) -> Vec<ItemId> {
        entry_item(entry)
            .filter(|item| self.state().items.contains(item))
            .into_iter()
            .collect()
    }

    /// The fake keeps JT's own call ids.
    fn result_call_id(&self, entry: &ConversationEntry) -> Option<String> {
        let codex_history::entry::EntryBody::ToolResult(result) = &entry.body else {
            return None;
        };
        result.call_id.clone()
    }

    fn item_transcript(&self, _item: ItemId) -> VoiceFuture<'_, Option<ItemTranscript>> {
        Box::pin(async { Ok(None) })
    }

    fn push_audio(&self, frame: AudioFrame) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::PushAudio(frame))
    }

    fn push_video(&self, image_url: String) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::PushVideo(image_url))
    }

    fn commit_audio(&self) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::CommitAudio)
    }

    fn clear_audio(&self) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::ClearAudio)
    }

    fn generate_reply(&self, request: ReplyRequest) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::GenerateReply(request))
    }

    fn interrupt(&self) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::Interrupt)
    }

    fn truncate(&self, position: AudioPosition, audio_end_ms: u64) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::Truncate(position, audio_end_ms))
    }

    fn playback_finished(&self, position: AudioPosition) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::PlaybackFinished(position))
    }

    fn input_token_limit(&self) -> Option<u64> {
        None
    }

    fn say(&self, text: String, request: RequestId) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::Say { text, request })
    }

    /// Answers with [`DESCRIBED_IMAGE`].
    fn describe_image(&self, image_url: String, question: String) -> VoiceFuture<'_, String> {
        let result = self.record(VoiceCommand::DescribeImage {
            image_url,
            question,
        });
        Box::pin(async move { result.map(|()| DESCRIBED_IMAGE.to_string()) })
    }

    fn submit_tool_result(&self, result: VoiceToolResult) -> VoiceFuture<'_, ()> {
        self.command(VoiceCommand::SubmitToolResult(result))
    }

    fn next_event(&self) -> VoiceFuture<'_, Option<VoiceEvent>> {
        Box::pin(async move { Ok(self.events.recv().await.ok()) })
    }

    fn close(&self) -> VoiceFuture<'_, ()> {
        let result = self.record(VoiceCommand::Close);
        self.sender.close();
        Box::pin(async move { result })
    }
}

/// One session a [`FakeVoiceAdapter`] connected.
pub struct FakeConnection {
    pub connection: VoiceConnection,
    pub config: VoiceSessionConfig,
    pub context: Vec<ConversationEntry>,
    pub session: Arc<FakeVoiceSession>,
}

/// An adapter whose sessions are [`FakeVoiceSession`]s.
pub struct FakeVoiceAdapter {
    capabilities: VoiceCapabilities,
    voices: Vec<String>,
    connections: Mutex<Vec<Arc<FakeConnection>>>,
    failures: Mutex<VecDeque<VoiceError>>,
}

impl Default for FakeVoiceAdapter {
    fn default() -> Self {
        Self::new(full_capabilities())
    }
}

impl FakeVoiceAdapter {
    pub fn new(capabilities: VoiceCapabilities) -> Self {
        Self {
            capabilities,
            voices: vec!["fake".to_string()],
            connections: Mutex::new(Vec::new()),
            failures: Mutex::new(VecDeque::new()),
        }
    }

    /// The sessions connected so far, in order.
    pub fn connections(&self) -> Vec<Arc<FakeConnection>> {
        self.connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The next connection fails with `error`.
    pub fn fail_next_connection(&self, error: VoiceError) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(error);
    }
}

impl VoiceAdapter for FakeVoiceAdapter {
    fn id(&self) -> &str {
        "fake"
    }

    fn capabilities(&self) -> &VoiceCapabilities {
        &self.capabilities
    }

    fn voices(&self) -> &[String] {
        &self.voices
    }

    fn connect(
        &self,
        connection: VoiceConnection,
        config: VoiceSessionConfig,
        context: Vec<ConversationEntry>,
    ) -> VoiceFuture<'_, Arc<dyn VoiceSession>> {
        let failure = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        if let Some(error) = failure {
            return Box::pin(async move { Err(error) });
        }
        let session = Arc::new(FakeVoiceSession::new(self.capabilities.clone()));
        session.state().items = context.iter().filter_map(entry_item).collect();
        self.connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::new(FakeConnection {
                connection,
                config,
                context,
                session: Arc::clone(&session),
            }));
        Box::pin(async move { Ok(session as Arc<dyn VoiceSession>) })
    }
}
