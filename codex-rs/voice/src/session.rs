//! What JT asks of a voice provider.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use codex_history::entry::ConversationEntry;
use codex_protocol::tool_spec::FunctionTool;

use crate::RequestId;
use crate::VoiceCapabilities;
use crate::VoiceError;
use crate::VoiceEvent;

/// A command's or connection's outcome, delivered later.
pub type VoiceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, VoiceError>> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMode {
    /// The model listens and replies.
    Conversation,
    /// The model only transcribes.
    Transcription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputModality {
    Audio,
    Text,
}

/// Who decides that the user has finished speaking, and what follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnDetection {
    /// The provider detects speech; `silence_ms` of silence ends it.
    Provider {
        silence_ms: u32,
        /// The provider replies when speech ends.
        replies: bool,
        /// The provider stops its reply when the user starts speaking.
        interrupts: bool,
    },
    /// JT ends turns itself by committing the audio.
    Off,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

/// What a session update changes; what is absent stays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionUpdate {
    pub instructions: Option<String>,
    /// The tools the voice model may call; voice takes function tools only.
    pub tools: Option<Vec<FunctionTool>>,
}

/// One session's settings when it connects.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSessionConfig {
    /// JT's id for the session.
    pub session_id: String,
    /// The provider's model; the adapter's default when absent.
    pub model: Option<String>,
    pub instructions: String,
    /// The tools the voice model may call; voice takes function tools only.
    pub tools: Vec<FunctionTool>,
    /// The provider's voice name.
    pub voice: String,
    pub mode: SessionMode,
    pub output: OutputModality,
    pub turn_detection: TurnDetection,
    /// The model that transcribes the user; the adapter's default when absent.
    pub transcription_model: Option<String>,
    /// The conversation's items the provider refused for good, which no session sends again.
    pub refused: RefusedItems,
}

/// Items a provider refused for a reason a retry would not change. Every session of one
/// conversation shares the set: each adds what its provider refuses, and none sends those items
/// again, on its own connection or a later one.
#[derive(Debug, Clone, Default)]
pub struct RefusedItems(Arc<Mutex<HashSet<crate::ItemId>>>);

impl RefusedItems {
    pub fn insert(&self, item: crate::ItemId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(item);
    }

    pub fn contains(&self, item: &crate::ItemId) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(item)
    }
}

/// Sessions compare equal when they share one set.
impl PartialEq for RefusedItems {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// One frame of the user's audio: base64 PCM16.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFrame {
    pub data: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub samples_per_channel: Option<u32>,
}

/// A reply JT asks for, with what applies to that reply only.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyRequest {
    /// JT's id for the request; the reply that answers it names it.
    pub id: RequestId,
    pub instructions: Option<String>,
    pub tool_choice: Option<ToolChoice>,
    /// The tools this reply may call, in place of the session's.
    pub tools: Option<Vec<FunctionTool>>,
    /// Whether the reply may make more than one call.
    pub parallel_tool_calls: Option<bool>,
}

/// What follows a tool's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolReply {
    /// JT asks for the reply itself when it is ready.
    Later,
    /// The result needs no reply, as after `remain_silent`.
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VoiceToolResult {
    /// The result as JT records it: a tool-result entry, so a later context update finds the
    /// provider's copy by the entry's id.
    pub entry: ConversationEntry,
    pub reply: ToolReply,
}

/// One item of a context update.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ContextItem {
    /// An entry of JT's conversation, created when the provider's copy lacks it.
    Entry(ConversationEntry),
    /// An item already in the provider's copy, kept as it is.
    Keep(crate::ItemId),
}

/// A change to the provider's current context, leaving unrelated items in place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextEdit {
    pub prepend: Vec<ConversationEntry>,
    /// Entries placed, in order, just before an item already in the provider's copy, such as
    /// temporary context for the user's message. Needs [`crate::ContextEditing::Edit`]; an
    /// adapter that cannot place them, or that no longer holds the item, refuses them.
    pub insert_before: Option<(crate::ItemId, Vec<ConversationEntry>)>,
    pub remove: Vec<crate::ItemId>,
}

/// What a context update left undone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextUpdate {
    /// Items whose addition or removal the provider refused.
    pub rejected: Vec<crate::ItemId>,
}

/// The provider's own transcript of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTranscript {
    pub text: String,
    /// The item is finished; a reply still speaking is not.
    pub completed: bool,
}

/// A connected voice session. Commands reach the provider in the order they are called, and
/// events come back through [`VoiceSession::next_event`] in the order they happened.
pub trait VoiceSession: Send + Sync {
    fn capabilities(&self) -> &VoiceCapabilities;
    /// Changes the session's instructions, its tools, or both, as one change.
    fn update_session(&self, update: SessionUpdate) -> VoiceFuture<'_, ()>;
    fn update_turn_detection(&self, turn_detection: TurnDetection) -> VoiceFuture<'_, ()>;
    /// Makes the provider's copy of the conversation `context`, as far as its context editing
    /// allows; resolves once the provider has answered each change, naming the items it
    /// refused. A change still unanswered when this fails stays tracked, and the next update
    /// learns its outcome first.
    fn update_context(&self, context: Vec<ContextItem>) -> VoiceFuture<'_, ContextUpdate>;
    /// Applies an edit after settling earlier changes, without replacing a stale snapshot.
    /// Has the same acknowledgement and retry semantics as `update_context`.
    fn edit_context(&self, edit: ContextEdit) -> VoiceFuture<'_, ContextUpdate>;
    /// Adds `entries` after the provider's last item and waits, for a bounded time, for the
    /// provider to answer each; an item it refused is left out and joins the refused set.
    fn append_context(&self, entries: Vec<ConversationEntry>) -> VoiceFuture<'_, ()>;
    /// The provider's copy of the conversation, in order.
    fn context_items(&self) -> Vec<crate::ItemId>;
    /// The ids the provider's copy gives `entry`'s items.
    fn item_ids(&self, entry: &ConversationEntry) -> Vec<crate::ItemId>;
    /// The call id the provider's copy gives the tool result `entry` holds; none when `entry`
    /// holds no result or the copy names no call for it.
    fn result_call_id(&self, entry: &ConversationEntry) -> Option<String>;
    /// The provider's transcript of `item`, where it keeps one.
    fn item_transcript(&self, item: crate::ItemId) -> VoiceFuture<'_, Option<ItemTranscript>>;
    fn push_audio(&self, frame: AudioFrame) -> VoiceFuture<'_, ()>;
    /// One video frame or image, as a data URL.
    fn push_video(&self, image_url: String) -> VoiceFuture<'_, ()>;
    /// Ends the user's turn with the audio sent so far.
    fn commit_audio(&self) -> VoiceFuture<'_, ()>;
    /// Drops the audio sent and not yet committed; `InputCleared` follows.
    fn clear_audio(&self) -> VoiceFuture<'_, ()>;
    fn generate_reply(&self, request: ReplyRequest) -> VoiceFuture<'_, ()>;
    /// Stops the reply in progress.
    fn interrupt(&self) -> VoiceFuture<'_, ()>;
    /// Cuts a reply's audio part to what the user heard.
    fn truncate(&self, position: crate::AudioPosition, audio_end_ms: u64) -> VoiceFuture<'_, ()>;
    /// The user heard a reply's audio part to its end.
    fn playback_finished(&self, position: crate::AudioPosition) -> VoiceFuture<'_, ()>;
    /// The most input the model holds, in tokens, where the adapter knows it: a provider that
    /// cannot remove items starts over in a new connection before its context fills.
    fn input_token_limit(&self) -> Option<u64>;
    /// Speaks `text` word for word as the reply to `request`.
    fn say(&self, text: String, request: RequestId) -> VoiceFuture<'_, ()>;
    /// Answers `question` about one image, a data URL, as text, where the capabilities declare
    /// `supports_image_description`; the answer describes the image and is never the user's
    /// words.
    fn describe_image(&self, image_url: String, question: String) -> VoiceFuture<'_, String>;
    fn submit_tool_result(&self, result: VoiceToolResult) -> VoiceFuture<'_, ()>;
    /// The next event; `None` once the session has ended.
    fn next_event(&self) -> VoiceFuture<'_, Option<VoiceEvent>>;
    fn close(&self) -> VoiceFuture<'_, ()>;
}

/// Where and as whom an adapter connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceConnection {
    pub base_url: Option<String>,
    pub api_key: String,
    pub headers: Vec<(String, String)>,
}

/// One voice provider.
pub trait VoiceAdapter: Send + Sync {
    /// The adapter's id, such as `openai-realtime`.
    fn id(&self) -> &str;
    fn capabilities(&self) -> &VoiceCapabilities;
    /// The provider's voice names, its default first.
    fn voices(&self) -> &[String];
    fn connect(
        &self,
        connection: VoiceConnection,
        config: VoiceSessionConfig,
        context: Vec<ConversationEntry>,
    ) -> VoiceFuture<'_, Arc<dyn VoiceSession>>;
}
