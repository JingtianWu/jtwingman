//! The OpenAI Realtime voice adapter: JT's voice contract over Realtime's websocket.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::MessageRole;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeVoicesList;
use codex_protocol::tool_spec::FunctionTool;
use codex_voice::AudioEncoding;
use codex_voice::AudioFormat;
use codex_voice::AudioFrame;
use codex_voice::AudioPosition;
use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::ContextItem;
use codex_voice::ContextUpdate;
use codex_voice::ItemId;
use codex_voice::ItemTranscript;
use codex_voice::OutputModality;
use codex_voice::PreviousItem;
use codex_voice::REMAIN_SILENT_TOOL_NAME;
use codex_voice::RefusedItems;
use codex_voice::ReplyRequest;
use codex_voice::RequestId;
use codex_voice::SessionMode;
use codex_voice::SessionUpdate;
use codex_voice::ToolChoice;
use codex_voice::TurnDetection;
use codex_voice::VoiceAdapter;
use codex_voice::VoiceCapabilities;
use codex_voice::VoiceConnection;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use codex_voice::VoiceFuture;
use codex_voice::VoiceSession;
use codex_voice::VoiceSessionConfig;
use codex_voice::VoiceToolResult;
use http::HeaderMap;
use http::HeaderName;
use http::HeaderValue;
use http::header::AUTHORIZATION;
use serde_json::Value;
use serde_json::json;
use tracing::warn;

use super::maintenance::RealtimeConversationRequest;
use super::methods::RealtimeWebsocketClient;
use super::methods::RealtimeWebsocketEvents;
use super::methods::RealtimeWebsocketWriter;
use super::methods_common::REALTIME_AUDIO_SAMPLE_RATE;
use super::methods_common::REALTIME_SERVER_VAD_SILENCE_MS;
use super::protocol::RealtimeEventParser;
use super::protocol::RealtimeOutputModality;
use super::protocol::RealtimeSessionConfig;
use super::protocol::RealtimeSessionMode;
use super::voice_items::compute_diff;
use super::voice_items::entry_items;
use super::voice_items::image_content;
use super::voice_items::item_id;
use super::voice_items::wire_call_id;
use crate::error::ApiError;
use crate::provider::Provider;
use context::Change;
use context::ContextChange;
use context::Wait;

const ADAPTER_ID: &str = "openai-realtime";
/// JT's default voice model.
pub const OPENAI_DEFAULT_REALTIME_MODEL: &str = "gpt-realtime-2.1-mini";
/// The realtime models offered for choosing.
pub const OPENAI_REALTIME_MODELS: [&str; 3] = [
    "gpt-realtime-2.1",
    OPENAI_DEFAULT_REALTIME_MODEL,
    "gpt-realtime-2",
];
/// Realtime refuses to commit less than 100 ms of audio.
const MIN_COMMIT_SAMPLES: u64 = REALTIME_AUDIO_SAMPLE_RATE as u64 / 10;
/// How long a context update waits for the server's acknowledgements.
const CONTEXT_UPDATE_TIMEOUT: Duration = Duration::from_secs(5);

const PCM_24K: AudioFormat = AudioFormat {
    encoding: AudioEncoding::Pcm16,
    sample_rate_hz: REALTIME_AUDIO_SAMPLE_RATE,
    channels: 1,
};

fn capabilities() -> VoiceCapabilities {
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
        supports_say: false,
        max_say_chars: None,
        input_audio_formats: vec![PCM_24K],
        output_audio_formats: vec![PCM_24K],
        handles_input_audio_barge_in: true,
        supports_tool_calls: true,
        image_input: true,
        supports_image_description: false,
        supports_video_frames: true,
        supports_session_resumption: false,
        provider_native_delegation: false,
    }
}

/// OpenAI Realtime, reached through `provider`.
pub struct OpenAiRealtimeVoice {
    provider: Provider,
    default_headers: HeaderMap,
    capabilities: VoiceCapabilities,
    voices: Vec<String>,
}

impl OpenAiRealtimeVoice {
    pub fn new(provider: Provider, default_headers: HeaderMap) -> Self {
        Self {
            provider,
            default_headers,
            capabilities: capabilities(),
            voices: Self::voice_names(),
        }
    }

    /// The provider's voice names, its default first.
    pub fn voice_names() -> Vec<String> {
        let builtin = RealtimeVoicesList::builtin();
        std::iter::once(builtin.default_v2)
            .chain(
                builtin
                    .v2
                    .into_iter()
                    .filter(|voice| *voice != builtin.default_v2),
            )
            .map(|voice| voice.wire_name().to_string())
            .collect()
    }

    async fn connect_session(
        &self,
        connection: VoiceConnection,
        config: VoiceSessionConfig,
        context: Vec<ConversationEntry>,
    ) -> Result<Arc<dyn VoiceSession>, VoiceError> {
        let voice = serde_json::from_value(Value::String(config.voice.clone()))
            .ok()
            .filter(|_| self.voices.contains(&config.voice))
            .ok_or_else(|| {
                VoiceError::new(
                    VoiceErrorClass::Configuration,
                    format!(
                        "voice `{}` is not supported; supported voices: {}",
                        config.voice,
                        self.voices.join(", ")
                    ),
                )
            })?;
        let input_mode = input_mode(config.turn_detection);
        let mut provider = self.provider.clone();
        if let Some(base_url) = connection.base_url {
            provider.base_url = base_url;
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            header_value(&format!("Bearer {}", connection.api_key))?,
        );
        for (name, value) in &connection.headers {
            let name = HeaderName::try_from(name.as_str())
                .map_err(|err| VoiceError::new(VoiceErrorClass::Configuration, err.to_string()))?;
            headers.insert(name, header_value(value)?);
        }
        let session_config = RealtimeSessionConfig {
            // JT's silence tool is part of every conversational session already.
            tools: config
                .tools
                .iter()
                .filter(|tool| tool.name != REMAIN_SILENT_TOOL_NAME)
                .map(tool_definition)
                .collect(),
            instructions: config.instructions.clone(),
            model: Some(
                config
                    .model
                    .unwrap_or_else(|| OPENAI_DEFAULT_REALTIME_MODEL.to_string()),
            ),
            session_id: Some(config.session_id),
            event_parser: RealtimeEventParser::RealtimeV2,
            session_mode: match config.mode {
                SessionMode::Conversation => RealtimeSessionMode::Conversational,
                SessionMode::Transcription => RealtimeSessionMode::Transcription,
            },
            output_modality: match config.output {
                OutputModality::Audio => RealtimeOutputModality::Audio,
                OutputModality::Text => RealtimeOutputModality::Text,
            },
            voice,
            input_mode: input_mode.unwrap_or(RealtimeInputMode::PushToTalk),
            transcription_model: config.transcription_model,
        };
        let connection = RealtimeWebsocketClient::new(provider)
            .connect(session_config, headers, self.default_headers.clone())
            .await
            .map_err(classify_api_error)?;
        let state = Arc::new(Mutex::new(SessionState {
            instructions: config.instructions,
            refused: config.refused,
            ..SessionState::default()
        }));
        let (sender, events) = async_channel::unbounded();
        tokio::spawn(read_events(connection.events(), Arc::clone(&state), sender));
        let session = Arc::new(OpenAiVoiceSession {
            writer: connection.writer(),
            events,
            capabilities: self.capabilities.clone(),
            state,
            context_lock: tokio::sync::Mutex::new(Vec::new()),
            session_type: match config.mode {
                SessionMode::Conversation => "realtime",
                SessionMode::Transcription => "transcription",
            },
        });
        if input_mode.is_none() || config.mode == SessionMode::Transcription {
            session.update_turn_detection(config.turn_detection).await?;
        }
        // A context the provider did not acknowledge in time is not worth failing the
        // session over.
        if let Err(err) = session
            .sync_context(ContextChange::Replace(
                context.into_iter().map(ContextItem::Entry).collect(),
            ))
            .await
        {
            warn!("the initial voice context was not acknowledged: {err}");
        }
        Ok(session)
    }
}

impl VoiceAdapter for OpenAiRealtimeVoice {
    fn id(&self) -> &str {
        ADAPTER_ID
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
        Box::pin(self.connect_session(connection, config, context))
    }
}

/// JT's two input modes are the server's voice detection with and without automatic replies.
fn input_mode(turn_detection: TurnDetection) -> Option<RealtimeInputMode> {
    match turn_detection {
        TurnDetection::Provider {
            silence_ms: REALTIME_SERVER_VAD_SILENCE_MS,
            replies: true,
            interrupts: true,
        } => Some(RealtimeInputMode::AlwaysListening),
        TurnDetection::Provider {
            silence_ms: REALTIME_SERVER_VAD_SILENCE_MS,
            replies: false,
            interrupts: false,
        } => Some(RealtimeInputMode::PushToTalk),
        TurnDetection::Provider { .. } | TurnDetection::Off => None,
    }
}

fn header_value(value: &str) -> Result<HeaderValue, VoiceError> {
    HeaderValue::from_str(value)
        .map_err(|err| VoiceError::new(VoiceErrorClass::Configuration, err.to_string()))
}

/// A function tool in the Realtime session's tool shape.
fn tool_definition(tool: &FunctionTool) -> Value {
    json!({
        "type": "function",
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.parameters,
    })
}

fn turn_detection_json(turn_detection: TurnDetection) -> Value {
    match turn_detection {
        TurnDetection::Provider {
            silence_ms,
            replies,
            interrupts,
        } => json!({
            "type": "server_vad",
            "interrupt_response": interrupts,
            "create_response": replies,
            "silence_duration_ms": silence_ms,
        }),
        TurnDetection::Off => Value::Null,
    }
}

fn tool_choice_json(tool_choice: &ToolChoice) -> Value {
    match tool_choice {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Named(name) => json!({"type": "function", "name": name}),
    }
}

/// Realtime has no native `say`: a reply with no context speaks the words it is told.
fn exact_speech_instructions(text: &str) -> String {
    format!("Say exactly the following:\n{text}")
}

fn classify_api_error(err: ApiError) -> VoiceError {
    let class = match &err {
        ApiError::Api { status, .. }
            if *status == http::StatusCode::UNAUTHORIZED
                || *status == http::StatusCode::FORBIDDEN =>
        {
            VoiceErrorClass::Permanent
        }
        _ => VoiceErrorClass::Transient,
    };
    VoiceError::new(class, err.to_string())
}

#[derive(Default)]
struct SessionState {
    /// The session's instructions, which a reply's own instructions extend.
    instructions: String,
    /// The provider's copy of the conversation, in order.
    remote: Vec<String>,
    /// Items JT created, with what it sent, so an update can tell a changed one.
    created: HashMap<String, Value>,
    /// Audio sent since the last commit or clear, in samples.
    uncommitted_samples: u64,
    /// The conversation's items the provider refused for good; none is sent again.
    refused: RefusedItems,
    /// The calls of refused call items: their results are never sent either.
    refused_calls: HashSet<String>,
}

impl SessionState {
    fn insert(&mut self, id: String, previous: &PreviousItem) {
        if self.remote.contains(&id) {
            return;
        }
        let index = match previous {
            PreviousItem::Unknown => self.remote.len(),
            PreviousItem::First => 0,
            PreviousItem::Item(previous) => self
                .remote
                .iter()
                .position(|id| *id == previous.0)
                .map_or(self.remote.len(), |index| index + 1),
        };
        self.remote.insert(index, id);
    }

    /// A new item's id, unique across the conversation's connections, since the items they
    /// refused stay refused on every later one.
    fn next_item_id(&self, kind: &str) -> String {
        item_id(&format!("{kind}:{}", uuid::Uuid::new_v4().simple()), 0)
    }

    /// Keeps `item` from ever being sent again; a refused call takes its result with it.
    fn refuse(&mut self, id: &str, item: &Value) {
        self.refused.insert(ItemId(id.to_string()));
        if item["type"] == "function_call"
            && let Some(call) = item["call_id"].as_str()
        {
            self.refused_calls.insert(call.to_string());
        }
    }

    /// Whether `item` must not be sent: the provider refused it, or the call it answers.
    fn is_refused(&mut self, id: &str, item: &Value) -> bool {
        if self.refused.contains(&ItemId(id.to_string())) {
            self.refuse(id, item);
            return true;
        }
        let refused_call = item["type"] == "function_call_output"
            && item["call_id"]
                .as_str()
                .is_some_and(|call| self.refused_calls.contains(call));
        if refused_call {
            self.refuse(id, item);
        }
        refused_call
    }
}

type SharedState = Arc<Mutex<SessionState>>;

fn lock(state: &SharedState) -> std::sync::MutexGuard<'_, SessionState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

struct OpenAiVoiceSession {
    writer: RealtimeWebsocketWriter,
    /// Events read by the session's reader, which also takes the acknowledgements context
    /// updates wait for, so a command never waits on the caller reading events.
    events: async_channel::Receiver<Result<VoiceEvent, VoiceError>>,
    capabilities: VoiceCapabilities,
    state: SharedState,
    /// One context update at a time, as each diffs against the copy the last one left.
    context_lock: tokio::sync::Mutex<Vec<(Change, RealtimeConversationRequest)>>,
    session_type: &'static str,
}

impl OpenAiVoiceSession {
    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        lock(&self.state)
    }

    async fn send(&self, payload: Value) -> Result<(), VoiceError> {
        self.writer
            .send_payload(payload.to_string())
            .await
            .map_err(classify_api_error)
    }

    /// The items `context` asks for, in order, with their provider ids. An entry for an item the
    /// provider made keeps the provider's id.
    /// The items `context` asks for, in order, with their provider ids; an item kept as it is
    /// has no content to send.
    fn desired_items(&self, context: &[ContextItem]) -> Vec<(String, Option<Value>)> {
        let entries = context
            .iter()
            .map(|item| match item {
                ContextItem::Entry(entry) => self
                    .entry_items(std::slice::from_ref(entry))
                    .into_iter()
                    .map(|(id, item)| (id, Some(item)))
                    .collect(),
                ContextItem::Keep(id) => vec![(id.0.clone(), None)],
            })
            .collect::<Vec<Vec<_>>>();
        entries.into_iter().flatten().collect()
    }

    fn entry_items(&self, context: &[ConversationEntry]) -> Vec<(String, Value)> {
        let state = self.state();
        let remote = state.remote.iter().collect::<HashSet<_>>();
        context
            .iter()
            .flat_map(|entry| {
                let mut items = entry_items(entry);
                let entry_id = entry
                    .id
                    .clone()
                    .unwrap_or_else(|| serde_json::to_string(&entry.body).unwrap_or_default());
                // Provider audio/image content may have no local text representation yet.
                if items.is_empty()
                    && remote.contains(&entry_id)
                    && let EntryBody::Message(message) = &entry.body
                {
                    let role = match message.role {
                        MessageRole::User => "user",
                        MessageRole::Assistant => "assistant",
                    };
                    items.push(json!({"type": "message", "role": role, "content": []}));
                }
                let provider_made = items.len() == 1 && remote.contains(&entry_id);
                items
                    .into_iter()
                    .enumerate()
                    .map(|(index, mut item)| {
                        let id = if provider_made {
                            entry_id.clone()
                        } else {
                            item_id(&entry_id, index)
                        };
                        item["id"] = json!(id);
                        (id, item)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    async fn reply(&self, request: ReplyRequest) -> Result<(), VoiceError> {
        let ReplyRequest {
            id: request,
            instructions,
            tool_choice,
            tools,
            parallel_tool_calls,
        } = request;
        let mut response = json!({"metadata": {"request_id": request.0}});
        if let Some(instructions) = instructions {
            // A reply's instructions replace the session's, so they extend them.
            let session = self.state().instructions.clone();
            response["instructions"] = json!(if session.is_empty() {
                instructions
            } else {
                format!("{session}\n{instructions}")
            });
        }
        if let Some(tool_choice) = &tool_choice {
            response["tool_choice"] = tool_choice_json(tool_choice);
        }
        if let Some(tools) = &tools {
            response["tools"] = json!(tools.iter().map(tool_definition).collect::<Vec<_>>());
        }
        if let Some(parallel_tool_calls) = parallel_tool_calls {
            response["parallel_tool_calls"] = json!(parallel_tool_calls);
        }
        self.send(json!({"type": "response.create", "response": response}))
            .await
    }

    async fn next(&self) -> Result<Option<VoiceEvent>, VoiceError> {
        match self.events.recv().await {
            Ok(event) => event.map(Some),
            Err(_) => Ok(None),
        }
    }
}

/// Items the provider added join the copy of the conversation.
fn observe(state: &SharedState, event: &VoiceEvent) {
    match event {
        VoiceEvent::ItemAdded { item, previous, .. } => {
            lock(state).insert(item.0.clone(), previous)
        }
        VoiceEvent::SpeechCommitted { speech, previous } => {
            lock(state).insert(speech.0.clone(), previous)
        }
        _ => {}
    }
}

/// Reads the connection's events until it ends, keeping the copy of the conversation current
/// before JT sees each event.
async fn read_events(
    events: RealtimeWebsocketEvents,
    state: SharedState,
    sender: async_channel::Sender<Result<VoiceEvent, VoiceError>>,
) {
    loop {
        let event = match events.next_event().await {
            Ok(Some(event)) => {
                observe(&state, &event);
                Ok(event)
            }
            Ok(None) => return,
            Err(err) => Err(classify_api_error(err)),
        };
        let failed = event.is_err();
        if sender.send(event).await.is_err() || failed {
            return;
        }
    }
}

fn frame_samples(frame: &AudioFrame) -> u64 {
    frame.samples_per_channel.map(u64::from).unwrap_or_else(|| {
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &frame.data)
            .map_or(0, |data| data.len() as u64);
        bytes / (2 * u64::from(frame.channels.max(1)))
    })
}

impl VoiceSession for OpenAiVoiceSession {
    fn capabilities(&self) -> &VoiceCapabilities {
        &self.capabilities
    }

    fn update_session(&self, update: SessionUpdate) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let mut session = json!({"type": self.session_type});
            if let Some(instructions) = update.instructions {
                self.state().instructions = instructions.clone();
                session["instructions"] = json!(instructions);
            }
            if let Some(tools) = update.tools {
                session["tools"] = json!(tools.iter().map(tool_definition).collect::<Vec<_>>());
            }
            self.send(json!({"type": "session.update", "session": session}))
                .await
        })
    }

    fn update_turn_detection(&self, turn_detection: TurnDetection) -> VoiceFuture<'_, ()> {
        Box::pin(self.send(json!({
            "type": "session.update",
            "session": {
                "type": self.session_type,
                "audio": {"input": {"turn_detection": turn_detection_json(turn_detection)}},
            },
        })))
    }

    fn update_context(&self, context: Vec<ContextItem>) -> VoiceFuture<'_, ContextUpdate> {
        Box::pin(self.sync_context(ContextChange::Replace(context)))
    }

    fn edit_context(&self, edit: ContextEdit) -> VoiceFuture<'_, ContextUpdate> {
        Box::pin(self.sync_context(ContextChange::Edit(edit)))
    }

    fn append_context(&self, entries: Vec<ConversationEntry>) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let items = self
                .entry_items(&entries)
                .into_iter()
                .map(|(_, item)| item)
                .collect();
            self.append_items(items, Wait::ForAnswers).await
        })
    }

    fn context_items(&self) -> Vec<ItemId> {
        self.state().remote.iter().cloned().map(ItemId).collect()
    }

    fn item_ids(&self, entry: &ConversationEntry) -> Vec<ItemId> {
        self.entry_items(std::slice::from_ref(entry))
            .into_iter()
            .map(|(id, _)| ItemId(id))
            .collect()
    }

    fn result_call_id(&self, entry: &ConversationEntry) -> Option<String> {
        let EntryBody::ToolResult(result) = &entry.body else {
            return None;
        };
        result.call_id.as_deref().map(wire_call_id)
    }

    fn item_transcript(&self, item: ItemId) -> VoiceFuture<'_, Option<ItemTranscript>> {
        Box::pin(async move {
            let reply = self
                .writer
                .maintain_conversation(
                    json!({"type": "conversation.item.retrieve", "item_id": item.0}),
                )
                .await
                .map_err(classify_api_error)?;
            let text = reply["item"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| {
                    part["transcript"]
                        .as_str()
                        .or_else(|| part["text"].as_str())
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok((!text.is_empty()).then(|| ItemTranscript {
                text,
                completed: reply["item"]["status"] == "completed",
            }))
        })
    }

    fn push_audio(&self, frame: AudioFrame) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            self.state().uncommitted_samples += frame_samples(&frame);
            self.send(json!({"type": "input_audio_buffer.append", "audio": frame.data}))
                .await
        })
    }

    fn push_video(&self, image_url: String) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let id = self.state().next_item_id("video");
            let frame = json!({
                "type": "message",
                "id": id,
                "role": "user",
                "content": [image_content(&image_url, /*detail*/ None)],
            });
            self.append_items(vec![frame], Wait::No).await
        })
    }

    fn commit_audio(&self) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut state = self.state();
                if state.uncommitted_samples <= MIN_COMMIT_SAMPLES {
                    return Ok(());
                }
                state.uncommitted_samples = 0;
            }
            self.send(json!({"type": "input_audio_buffer.commit"}))
                .await
        })
    }

    fn clear_audio(&self) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            self.state().uncommitted_samples = 0;
            self.send(json!({"type": "input_audio_buffer.clear"})).await
        })
    }

    fn generate_reply(&self, request: ReplyRequest) -> VoiceFuture<'_, ()> {
        Box::pin(self.reply(request))
    }

    fn interrupt(&self) -> VoiceFuture<'_, ()> {
        Box::pin(self.send(json!({"type": "response.cancel"})))
    }

    fn truncate(&self, position: AudioPosition, audio_end_ms: u64) -> VoiceFuture<'_, ()> {
        Box::pin(self.send(json!({
            "type": "conversation.item.truncate",
            "item_id": position.item.0,
            "content_index": position.part,
            "audio_end_ms": audio_end_ms,
        })))
    }

    /// Realtime's copy already holds what it said.
    fn playback_finished(&self, _position: AudioPosition) -> VoiceFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// JT edits Realtime's copy, so it never has to start over.
    fn input_token_limit(&self) -> Option<u64> {
        None
    }

    fn say(&self, text: String, request: RequestId) -> VoiceFuture<'_, ()> {
        // An empty input leaves out the conversation and the session's instructions; the
        // reply still joins the conversation.
        Box::pin(self.send(json!({"type": "response.create", "response": {
            "metadata": {"request_id": request.0},
            "input": [],
            "instructions": exact_speech_instructions(&text),
            "tool_choice": tool_choice_json(&ToolChoice::None),
        }})))
    }

    /// Realtime takes images itself, so it declares no description of its own.
    fn describe_image(&self, _image_url: String, _question: String) -> VoiceFuture<'_, String> {
        Box::pin(async {
            Err(VoiceError::new(
                VoiceErrorClass::Configuration,
                "OpenAI Realtime takes images itself and describes none",
            ))
        })
    }

    fn submit_tool_result(&self, result: VoiceToolResult) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let items = self
                .entry_items(std::slice::from_ref(&result.entry))
                .into_iter()
                .map(|(_, item)| item)
                .collect();
            self.append_items(items, Wait::No).await
        })
    }

    fn next_event(&self) -> VoiceFuture<'_, Option<VoiceEvent>> {
        Box::pin(self.next())
    }

    fn close(&self) -> VoiceFuture<'_, ()> {
        Box::pin(async move { self.writer.close().await.map_err(classify_api_error) })
    }
}

#[path = "voice_context.rs"]
mod context;

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "voice_conformance_tests.rs"]
mod conformance_tests;
