use crate::client::X_CODEX_TURN_METADATA_HEADER;
use crate::realtime_playback::RealtimePlayback;
use crate::realtime_prompt::prepare_realtime_backend_prompt;
use crate::responses_metadata::THREAD_SOURCE_KEY;
use crate::session::VoiceUsageCounter;
use crate::session::session::Session;
use crate::voice_adapters::VoiceAdapterKind;
use anyhow::Context;
use async_channel::Receiver;
use async_channel::RecvError;
use async_channel::Sender;
use async_channel::TrySendError;
use codex_api::OpenAiRealtimeVoice;
use codex_api::QwenRealtimeVoice;
use codex_api::build_session_headers;
use codex_api::qwen_realtime_endpoint;
use codex_config::config_toml::RealtimeWsMode;
use codex_features::Feature;
use codex_history::entry::ContextEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_login::default_client::add_originator_header;
use codex_login::default_client::default_headers;
use codex_model_provider::create_model_provider;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::config_types::Personality;
use codex_protocol::conversation::replay_context_hash;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::openai_models::InputModality;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::ConversationAudioParams;
use codex_protocol::protocol::ConversationSpeechParams;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::ErrorEvent;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::RealtimeAudioFrame;
use codex_protocol::protocol::RealtimeConversationClosedEvent;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeConversationStartedEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::RealtimeVoiceTurn;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use codex_protocol::realtime_playback::RealtimePlaybackReport;
use codex_tools::FunctionTool;
use codex_utils_string::to_ascii_json_string;
use codex_voice::AudioEncoding;
use codex_voice::AudioFormat;
use codex_voice::AudioFrame;
use codex_voice::ContextEditing;
use codex_voice::OutputModality;
use codex_voice::SessionMode;
use codex_voice::TurnDetection;
use codex_voice::VoiceAdapter;
use codex_voice::VoiceConnection;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use codex_voice::VoiceRequirements;
use codex_voice::VoiceSession;
use codex_voice::VoiceSessionConfig;
use http::HeaderMap;
use http::HeaderValue;
use hud_event::hud_event;
use hud_event::voice_failure;
pub(crate) use hud_event::voice_position;
use recovery::NotRunning;
use recovery::SharedRecovery;
use recovery::VoiceTurnWire;
pub(crate) use recovery::spoken_answer;
use response_queue::RealtimeResponseCreateOrigin;
use response_queue::RealtimeResponseCreateQueue;
use response_queue::RealtimeSpeech;
pub(crate) use response_queue::ReasoningAnswer;
use response_queue::Speech;
use response_queue::handle_speech_output;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::sync::Mutex;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tool_results::ToolResult;
use tracing::debug;
use tracing::error;
use tracing::info;
use tracing::warn;
use voice_turn::VoiceTurnHold;

mod hud_event;
mod recovery;
mod response_queue;
mod rotation;
mod screens;
pub(crate) use rotation::rotate;
mod speech_audio;
mod tool_results;
pub(crate) mod voice_calls;
pub(crate) mod voice_steps;
mod voice_turn;

const AUDIO_IN_QUEUE_CAPACITY: usize = 256;
const CONTROL_IN_QUEUE_CAPACITY: usize = 64;
const SPEECH_OUT_QUEUE_CAPACITY: usize = 64;
const OUTPUT_EVENTS_QUEUE_CAPACITY: usize = 256;
const REALTIME_THREAD_SOURCE_MAX_BYTES: usize = 256;
pub(crate) const REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET: usize = 20_000;
pub(crate) const REALTIME_USER_TEXT_PREFIX: &str = "[USER] ";
/// Silence that ends a speech turn for the voice model's turn detection.
pub(crate) const VOICE_TURN_SILENCE_MS: u32 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RealtimeConversationEnd {
    Requested,
    TransportClosed,
    Error,
}

enum RealtimeFanoutTaskStop {
    Await,
    Detach,
}

pub(crate) struct RealtimeConversationManager {
    state: Mutex<Option<ConversationState>>,
    pending_start: Mutex<Option<Arc<CancellationToken>>>,
    /// What the voice session must not lose across its connections.
    recovery: SharedRecovery,
}

enum RealtimeControl {
    Text(RealtimeText),
    /// Stops the reply in progress for text that follows once its attachments are understood.
    Interrupt,
    /// The user clicked an answer or a control: the reply in progress stops, the context gets
    /// what was clicked, and nothing replies to it.
    Click(Option<ClickedData>),
    InputMode(RealtimeInputMode),
    Playback(RealtimePlaybackReport, oneshot::Sender<()>),
    /// Whether nothing is in progress on the connection, so it can be replaced.
    Quiet(oneshot::Sender<Option<rotation::Checkpoint>>),
    /// Switches to the replacement at a quiet boundary; answers whether it switched.
    Rotate(rotation::Replacement, oneshot::Sender<bool>),
    Stop(oneshot::Sender<()>),
}

/// What the user clicked, as a result of the call it answers.
struct ClickedData {
    call: crate::executor_notices::WorkCall,
    text: String,
    /// What voice gets of the recorded click; without capabilities it is made from the text.
    items: Option<Vec<ConversationEntry>>,
}

struct RealtimeText {
    params: ConversationTextParams,
    /// What voice gets of the recorded text; without capabilities the text is sent as it came.
    items: Option<Vec<ConversationEntry>>,
    /// The input its reply request is for.
    generation: Option<u64>,
    /// Background work's news, with the call that started the work, which fast thinking
    /// answers with a report.
    report: Option<crate::executor_notices::WorkCall>,
}

/// Microphone frames and push-to-talk key actions, in the order the client sent them, so a
/// turn's end is sent to the provider after the turn's last frame.
enum RealtimeAudioInput {
    Frame(RealtimeAudioFrame),
    VoiceTurn(VoiceTurnWire),
    /// A tool result held while no connection ran, sent after the speech sent again.
    ToolResult(ToolResult),
    /// Outcomes of tool calls an earlier connection made, as labelled notes, sent first.
    Notes(Vec<ConversationEntry>),
}

struct RealtimeInputTask {
    recovery: SharedRecovery,
    origin: EntryOrigin,
    /// Counts what each reply and transcription used, and each tool call; none without a usage
    /// store.
    usage: Option<VoiceUsageCounter>,
    connection: u64,
    /// Speech and requests the lost connection left, sent before any new audio or key action.
    resend: Vec<RealtimeAudioInput>,
    /// Ids of the entries the history replay created.
    replayed: std::collections::HashSet<String>,
    voice: Arc<dyn VoiceSession>,
    /// The voice provider's key, kept out of what the provider's words are logged with.
    api_key: String,
    /// JT's id for the voice session.
    session_id: String,
    /// Baseline settings, before any step-specific overrides on this connection.
    session_settings: codex_voice::SessionUpdate,
    tool_context: Option<crate::tools::step_context::ToolStepContextSource>,
    /// The `realtime.screen_context` setting: replies to the user's turns carry the screens.
    screen_context: bool,
    running_work: Option<crate::executor_notices::RunningWork>,
    /// The conversation whose waiting requests make fast thinking's first step a confirmation.
    waiting_for_user: Option<std::sync::Weak<Session>>,
    control_rx: Receiver<RealtimeControl>,
    speech_rx: Receiver<RealtimeSpeech>,
    audio_rx: Receiver<RealtimeAudioInput>,
    events_tx: Sender<RealtimeEvent>,
    stop_token: CancellationToken,
}

struct RealtimeInputChannels {
    control_rx: Receiver<RealtimeControl>,
    speech_rx: Receiver<RealtimeSpeech>,
    audio_rx: Receiver<RealtimeAudioInput>,
}

#[allow(dead_code)]
struct ConversationState {
    reconnect: rotation::Reconnect,
    connection_id: u64,
    realtime_session_id: Option<String>,
    capabilities: Option<Arc<crate::realtime_tools::RealtimeTools>>,
    audio_tx: Sender<RealtimeAudioInput>,
    control_tx: Sender<RealtimeControl>,
    speech_tx: Sender<RealtimeSpeech>,
    input_task: JoinHandle<()>,
    fanout_task: Option<JoinHandle<()>>,
    realtime_active: Arc<AtomicBool>,
    stop_token: CancellationToken,
}

struct RealtimeStart {
    cancellation: CancellationToken,
    /// What voice records, and the entries JT makes for it, belong to.
    origin: EntryOrigin,
    /// Counts what each reply and transcription used, and each tool call; none without a usage
    /// store.
    usage: Option<VoiceUsageCounter>,
    capabilities: Option<Arc<crate::realtime_tools::RealtimeTools>>,
    /// The provider of context for steps offering its tools.
    tool_context: Option<crate::tools::step_context::ToolStepContextSource>,
    /// The `realtime.screen_context` setting: replies to the user's turns carry the screens.
    screen_context: bool,
    /// The conversation's background work, which fast thinking's replies see.
    running_work: Option<crate::executor_notices::RunningWork>,
    history: Vec<ConversationEntry>,
    adapter: Arc<dyn VoiceAdapter>,
    connection: VoiceConnection,
    session_config: VoiceSessionConfig,
    input_mode: RealtimeInputMode,
}

struct RealtimeStartOutput {
    connection: u64,
    realtime_active: Arc<AtomicBool>,
    events_rx: Receiver<RealtimeEvent>,
}

#[allow(dead_code)]
impl RealtimeConversationManager {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(None),
            pending_start: Mutex::new(None),
            recovery: SharedRecovery::new(),
        }
    }

    pub(crate) async fn session_id(&self) -> Option<String> {
        self.state
            .lock()
            .await
            .as_ref()
            .and_then(|state| state.realtime_session_id.clone())
    }

    pub(crate) async fn connection_id(&self) -> Option<u64> {
        self.state.lock().await.as_ref().and_then(|state| {
            state
                .realtime_active
                .load(Ordering::Relaxed)
                .then_some(state.connection_id)
        })
    }

    #[tracing::instrument(
        name = "realtime_conversation.running_state",
        level = "trace",
        skip_all
    )]
    pub(crate) async fn running_state(&self) -> Option<()> {
        let state = self.state.lock().await;
        state
            .as_ref()
            .and_then(|state| state.realtime_active.load(Ordering::Relaxed).then_some(()))
    }

    /// Delivers a tool's result to the connection of the epoch the call was made in, or keeps
    /// it for the next one. `reply` says whether the voice model answers it.
    pub(crate) async fn capability_output(
        &self,
        items: Vec<ConversationEntry>,
        notes: Vec<(String, ConversationEntry)>,
        tools: Vec<FunctionTool>,
        instructions: String,
        epoch: u64,
        reply: codex_voice::ToolReply,
    ) {
        let result = ToolResult {
            items,
            tools,
            instructions,
            epoch,
            reply,
            notes,
        };
        // A result of an ended epoch still closes its call; the next connection gets its
        // outcome as a note.
        let (sender, current) = {
            let state = self.state.lock().await;
            let mut recovery = self.recovery.lock();
            // Keep outcomes until delivery succeeds, including a channel or transport lost
            // before the connection's input task can send the result.
            recovery
                .unsent_notes
                .extend(result.notes.iter().map(|(_, note)| note.clone()));
            let current = recovery.tools.call_finished(&result);
            match state.as_ref() {
                Some(state) => (state.speech_tx.clone(), current),
                None if current => return recovery.tools.hold(result),
                None => return,
            }
        };
        if let Err(err) = sender.send(RealtimeSpeech::CapabilityOutput(result)).await
            && let RealtimeSpeech::CapabilityOutput(result) = err.into_inner()
            && current
        {
            // Its connection just ended.
            self.recovery.lock().tools.hold(result);
        }
    }

    pub(crate) async fn context_items(
        &self,
        items: Vec<ConversationEntry>,
        active: &Arc<AtomicBool>,
    ) {
        let sender = self
            .state
            .lock()
            .await
            .as_ref()
            .filter(|state| {
                Arc::ptr_eq(&state.realtime_active, active) && active.load(Ordering::Relaxed)
            })
            .map(|state| state.speech_tx.clone());
        if let Some(sender) = sender {
            let _ = sender.send(RealtimeSpeech::ContextItems { items }).await;
        }
    }

    /// A start replacing a connection first lets it end as a lost one does: its fanout drains
    /// and closes it, so the history is sealed before the new replay is chosen.
    async fn end_replaced(&self) {
        let state = self.state.lock().await.take();
        if let Some(mut state) = state {
            state.stop_token.cancel();
            let _ = state.input_task.await;
            if let Some(fanout_task) = state.fanout_task.take() {
                let _ = fanout_task.await;
            }
        }
    }

    async fn start(&self, start: RealtimeStart) -> CodexResult<RealtimeStartOutput> {
        let previous_state = {
            let mut guard = self.state.lock().await;
            guard.take()
        };
        if let Some(state) = previous_state {
            stop_conversation_state(state, RealtimeFanoutTaskStop::Await).await;
        }

        let output = self.start_inner(start).await?;
        Ok(output)
    }

    async fn start_inner(&self, start: RealtimeStart) -> CodexResult<RealtimeStartOutput> {
        let RealtimeStart {
            cancellation,
            origin,
            usage,
            capabilities,
            tool_context,
            screen_context,
            running_work,
            history,
            adapter,
            connection,
            session_config,
            input_mode,
        } = start;

        let (audio_tx, audio_rx) =
            async_channel::bounded::<RealtimeAudioInput>(AUDIO_IN_QUEUE_CAPACITY);
        let (control_tx, control_rx) =
            async_channel::bounded::<RealtimeControl>(CONTROL_IN_QUEUE_CAPACITY);
        let (speech_tx, speech_rx) =
            async_channel::bounded::<RealtimeSpeech>(SPEECH_OUT_QUEUE_CAPACITY);
        let (events_tx, events_rx) =
            async_channel::bounded::<RealtimeEvent>(OUTPUT_EVENTS_QUEUE_CAPACITY);

        let realtime_active = Arc::new(AtomicBool::new(true));
        // Transport exit must stop connection workers without cancelling startup
        // before it registers the fanout that drains their final events.
        let stop_token = cancellation.child_token();
        let input_channels = RealtimeInputChannels {
            control_rx,
            speech_rx,
            audio_rx,
        };

        let session_id = session_config.session_id.clone();
        let realtime_session_id = Some(session_id.clone());
        let mut session_config = session_config;
        let (connected_mode, jt_replies) = {
            let recovery = self.recovery.lock();
            (
                recovery.connection_input_mode(input_mode),
                recovery.steps.is_some(),
            )
        };
        session_config.turn_detection = turn_detection(connected_mode, jt_replies);
        let replayed = history
            .iter()
            .filter_map(|entry| entry.id.clone())
            .collect::<std::collections::HashSet<_>>();
        let reconnect = rotation::Reconnect {
            adapter: Arc::clone(&adapter),
            connection: connection.clone(),
            config: session_config.clone(),
        };
        let voice = adapter
            .connect(connection, session_config, history)
            .await
            .map_err(voice_start_error)?;
        // Registered under the lock that tool results check, so none falls between.
        let mut guard = self.state.lock().await;
        let resend = self
            .recovery
            .lock()
            .begin_connection(input_mode, connected_mode);
        let connection_id = resend.connection;
        let mut resent = Vec::new();
        if !resend.notes.is_empty() {
            resent.push(RealtimeAudioInput::Notes(resend.notes));
        }
        for frames in resend.turns {
            resent.push(RealtimeAudioInput::VoiceTurn(VoiceTurnWire::Begin));
            resent.extend(frames.into_iter().map(RealtimeAudioInput::Frame));
            resent.push(RealtimeAudioInput::VoiceTurn(VoiceTurnWire::End));
        }
        // Held results follow the speech they may answer.
        resent.extend(
            resend
                .results
                .into_iter()
                .map(RealtimeAudioInput::ToolResult),
        );
        if let Some(generation) = resend.reask {
            resent.push(RealtimeAudioInput::VoiceTurn(VoiceTurnWire::Reask(
                generation,
            )));
        }
        if let Some(input_mode) = resend.input_mode {
            resent.push(RealtimeAudioInput::VoiceTurn(VoiceTurnWire::InputMode(
                input_mode,
            )));
        }
        let task = spawn_realtime_input_task(RealtimeInputTask {
            recovery: self.recovery.clone(),
            origin,
            usage,
            connection: connection_id,
            resend: resent,
            replayed,
            voice: Arc::clone(&voice),
            api_key: reconnect.connection.api_key.clone(),
            session_id,
            session_settings: codex_voice::SessionUpdate {
                instructions: Some(reconnect.config.instructions.clone()),
                tools: Some(reconnect.config.tools.clone()),
            },
            tool_context,
            screen_context,
            // Fast thinking, which sees the running work, also confirms what waits.
            waiting_for_user: running_work
                .as_ref()
                .and(capabilities.as_ref())
                .map(|tools| tools.session()),
            running_work,
            control_rx: input_channels.control_rx,
            speech_rx: input_channels.speech_rx,
            audio_rx: input_channels.audio_rx,
            events_tx: events_tx.clone(),
            stop_token: stop_token.clone(),
        });

        if let Some(tools) = &capabilities {
            tools.start_compaction(voice, events_tx, stop_token.clone());
        }
        *guard = Some(ConversationState {
            reconnect,
            connection_id,
            realtime_session_id,
            capabilities,
            audio_tx,
            control_tx,
            speech_tx,
            input_task: task,
            fanout_task: None,
            realtime_active: Arc::clone(&realtime_active),
            stop_token,
        });
        Ok(RealtimeStartOutput {
            connection: connection_id,
            realtime_active,
            events_rx,
        })
    }

    pub(crate) async fn register_fanout_task(
        &self,
        realtime_active: &Arc<AtomicBool>,
        fanout_task: JoinHandle<()>,
    ) {
        let mut fanout_task = Some(fanout_task);
        {
            let mut guard = self.state.lock().await;
            if let Some(state) = guard.as_mut()
                && Arc::ptr_eq(&state.realtime_active, realtime_active)
            {
                state.fanout_task = fanout_task.take();
            }
        }

        if let Some(fanout_task) = fanout_task {
            fanout_task.abort();
            let _ = fanout_task.await;
        }
    }

    /// Whether voice takes its turns step by step, in fast thinking.
    pub(crate) fn voice_steps_active(&self) -> bool {
        self.recovery.lock().steps.is_some()
    }

    /// How a voice call that fast thinking's step admitted ended.
    pub(crate) fn voice_step_finished(
        &self,
        call_id: &str,
        end: crate::session::thinking_steps::ToolEnd,
    ) {
        self.recovery.lock().voice_step_finished(call_id, end);
    }

    /// When the provider ends the current voice transport, where it says.
    pub(crate) fn session_expires_at(&self) -> Option<std::time::SystemTime> {
        self.recovery.lock().expires_at
    }

    /// Slow thinking takes over the user's turn as turn `turn_id`: the screens its reply
    /// carried become that turn's, so slow thinking sees what fast thinking saw.
    pub(crate) fn hand_screens_to(&self, turn_id: &str) {
        let mut recovery = self.recovery.lock();
        if let Some(screens) = recovery.screens.take() {
            recovery.turn_screens = Some((turn_id.to_string(), screens));
        }
    }

    /// Puts the screens voice handed turn `turn_id` into a request's `input`, just before the
    /// user's words. Only the request holds them.
    pub(crate) fn add_turn_screens(&self, turn_id: &str, input: &mut Vec<ConversationEntry>) {
        let screens = self
            .recovery
            .lock()
            .turn_screens
            .as_ref()
            .filter(|(turn, _)| turn == turn_id)
            .map(|(_, screens)| screens.clone());
        if let Some(screens) = screens {
            screens::place_before_the_users_words(input, screens);
        }
    }

    /// Turn `turn_id` ended, and the screens it was handed with it.
    pub(crate) fn turn_ended(&self, turn_id: &str) {
        let mut recovery = self.recovery.lock();
        if recovery
            .turn_screens
            .as_ref()
            .is_some_and(|(turn, _)| turn == turn_id)
        {
            recovery.turn_screens = None;
        }
    }

    /// Slow thinking ended the turn voice handed it without speaking.
    pub(crate) fn thinking_ended_quietly(&self, answered: &[String]) {
        self.recovery.lock().thinking_ended_quietly(answered);
    }

    pub(crate) async fn finish_if_active(&self, realtime_active: &Arc<AtomicBool>) {
        let state = {
            let mut guard = self.state.lock().await;
            match guard.as_ref() {
                Some(state) if Arc::ptr_eq(&state.realtime_active, realtime_active) => guard.take(),
                _ => None,
            }
        };

        if let Some(state) = state {
            stop_conversation_state(state, RealtimeFanoutTaskStop::Detach).await;
        }
    }

    /// Frames while JT reconnects, or while speech sent again is judged, wait in the ledger.
    pub(crate) async fn audio_in(&self, frame: RealtimeAudioFrame) -> CodexResult<()> {
        let guard = self.state.lock().await;
        let pcm = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &frame.data)
            .unwrap_or_default();
        let mut recovery = self.recovery.lock();
        let frame = match guard.as_ref() {
            Some(state) if !recovery.holding_input() => {
                match state.audio_tx.try_send(RealtimeAudioInput::Frame(frame)) {
                    Ok(()) => {
                        recovery.accept_frame(pcm);
                        return Ok(());
                    }
                    Err(TrySendError::Full(_)) => {
                        warn!("dropping input audio frame due to full queue");
                        return Ok(());
                    }
                    // The connection is gone: as if JT were reconnecting.
                    Err(TrySendError::Closed(RealtimeAudioInput::Frame(frame))) => frame,
                    Err(TrySendError::Closed(_)) => return Ok(()),
                }
            }
            _ => frame,
        };
        recovery.hold_frame(frame, pcm).map_err(|NotRunning| {
            CodexErr::InvalidRequest("conversation is not running".to_string())
        })
    }

    async fn text_item_in(&self, mut input: RealtimeText) -> CodexResult<()> {
        let params = &mut input.params;
        let sender = {
            let guard = self.state.lock().await;
            let mut recovery = self.recovery.lock();
            let Some(state) = guard.as_ref() else {
                if let Some(call) = input.report {
                    let item = call.item.clone();
                    recovery.keep_refused_news(call, params.text.clone(), /*generation*/ None);
                    crate::executor_notices::news_unheard(item.as_slice());
                }
                return Err(CodexErr::InvalidRequest(
                    "conversation is not running".to_string(),
                ));
            };
            // The channel or transport may disappear before delivery. Text-only replay
            // cannot restore news, so retain it under the connection's registration lock.
            if let Some(call) = &input.report {
                recovery
                    .submitted_news
                    .push((call.clone(), params.text.clone()));
            }
            input.generation = params.request_response.then(|| {
                if input.report.is_some() {
                    recovery.accept_report()
                } else {
                    recovery.accept_text()
                }
            });
            state.control_tx.clone()
        };

        if params.role == ConversationTextRole::User && input.items.is_none() {
            params.text =
                prefix_realtime_text(std::mem::take(&mut params.text), REALTIME_USER_TEXT_PREFIX);
        }
        // The history and the ledger have it: a connection that just ended asks again once back.
        let _ = sender.send(RealtimeControl::Text(input)).await;
        Ok(())
    }

    /// Stops the reply in progress at once; without a running conversation there is none.
    async fn interrupt_in(&self) {
        let sender = self
            .state
            .lock()
            .await
            .as_ref()
            .map(|state| state.control_tx.clone());
        if let Some(sender) = sender {
            let _ = sender.send(RealtimeControl::Interrupt).await;
        }
    }

    pub(crate) async fn append_speech(&self, text: String) -> CodexResult<()> {
        self.speak(text, /*answer_id*/ None).await
    }

    /// Speaks an answer reasoning gave; the conversation already records it, so voice's
    /// transcript of it is not recorded again.
    pub(crate) async fn speak_answer(&self, text: String, answer_id: String) -> CodexResult<()> {
        self.speak(text, Some(answer_id)).await
    }

    async fn speak(&self, text: String, answer_id: Option<String>) -> CodexResult<()> {
        if text.trim().is_empty() {
            return Ok(());
        }

        let (sender, max_say_chars) = {
            let guard = self.state.lock().await;
            let Some(state) = guard.as_ref() else {
                return Err(CodexErr::InvalidRequest(
                    "conversation is not running".to_string(),
                ));
            };
            (
                state.speech_tx.clone(),
                state.reconnect.adapter.capabilities().max_say_chars,
            )
        };

        // The words go whole; a provider that speaks only so many at once gets them in parts.
        for text in speech_parts(&text, max_say_chars) {
            // A whitespace-only part has nothing to speak; providers may refuse it.
            if text.trim().is_empty() {
                continue;
            }
            sender
                .send(RealtimeSpeech::StandaloneSpeech(Speech {
                    text,
                    answer_id: answer_id.clone(),
                    beat: None,
                }))
                .await
                .map_err(|_| CodexErr::InvalidRequest("conversation is not running".to_string()))?;
        }
        Ok(())
    }

    /// The shapes a follow-up explanation can point at.
    pub(crate) fn sketch_board(&self) -> codex_sketch::Board {
        self.recovery.lock().sketch_board.clone()
    }

    /// Speaks an explanation's sentences, each as a reply of its own, so that playing one times
    /// its drawings. `answer_id` is the recorded answer the sentences are.
    pub(crate) async fn speak_sketch(
        &self,
        beats: Vec<codex_sketch::SpokenBeat>,
        answer_id: String,
    ) -> CodexResult<()> {
        let sender = self
            .state
            .lock()
            .await
            .as_ref()
            .map(|state| state.speech_tx.clone())
            .ok_or_else(|| CodexErr::InvalidRequest("conversation is not running".to_string()))?;
        for beat in beats {
            sender
                .send(RealtimeSpeech::StandaloneSpeech(Speech {
                    text: beat.say().to_string(),
                    answer_id: Some(answer_id.clone()),
                    beat: Some(beat),
                }))
                .await
                .map_err(|_| CodexErr::InvalidRequest("conversation is not running".to_string()))?;
        }
        Ok(())
    }

    /// Slow thinking took a request voice handed it, or its turn ended. Background news waits
    /// while it works; its end follows the answer it spoke, in the same order.
    pub(crate) async fn reasoning(&self, answer: ReasoningAnswer) {
        let sender = {
            let guard = self.state.lock().await;
            answer.apply(&mut self.recovery.lock().reasoning);
            guard.as_ref().map(|state| state.speech_tx.clone())
        };
        if let Some(sender) = sender {
            let _ = sender.send(RealtimeSpeech::Reasoning(answer)).await;
        }
    }

    pub(crate) async fn refresh_instructions(&self) {
        let target = self.state.lock().await.as_ref().and_then(|state| {
            state
                .capabilities
                .as_ref()
                .map(|tools| (Arc::clone(tools), state.speech_tx.clone()))
        });
        if let Some((tools, sender)) = target {
            match tools.instructions().await {
                Ok(instructions) => {
                    let _ = sender
                        .send(RealtimeSpeech::Instructions(instructions))
                        .await;
                }
                Err(err) => warn!(%err, "could not refresh voice instructions"),
            }
        }
    }

    async fn playback_in(&self, report: RealtimePlaybackReport) {
        // Settles its input even when its connection has ended.
        let heard = self.recovery.lock().heard(&report);
        crate::executor_notices::news_heard(&heard);
        let sender = self
            .state
            .lock()
            .await
            .as_ref()
            .filter(|state| {
                state.realtime_session_id.as_deref() == Some(report.realtime_session_id.as_str())
            })
            .map(|state| state.control_tx.clone());
        if let Some(sender) = sender {
            let (done, applied) = oneshot::channel();
            if sender
                .send(RealtimeControl::Playback(report, done))
                .await
                .is_ok()
            {
                let _ = applied.await;
            }
        }
    }

    async fn input_mode_in(&self, input_mode: RealtimeInputMode) -> CodexResult<()> {
        let sender = self
            .state
            .lock()
            .await
            .as_ref()
            .map(|state| state.control_tx.clone())
            .ok_or_else(|| CodexErr::InvalidRequest("conversation is not running".to_string()))?;
        sender
            .send(RealtimeControl::InputMode(input_mode))
            .await
            .map_err(|_| CodexErr::InvalidRequest("conversation is not running".to_string()))
    }

    /// Unlike frames, key actions are never dropped when the audio queue is full. A stop and a
    /// discard apply while JT reconnects.
    async fn voice_turn_in(&self, action: RealtimeVoiceTurnAction) -> CodexResult<()> {
        let not_running = || CodexErr::InvalidRequest("conversation is not running".to_string());
        let sender = {
            let state = self.state.lock().await;
            let sender = state.as_ref().map(|state| state.audio_tx.clone());
            let wire = self
                .recovery
                .lock()
                .accept_voice_turn(action, sender.is_some())
                .map_err(|NotRunning| not_running())?;
            sender.zip(wire)
        };
        // The ledger has the action: a connection that just ended needs nothing more.
        if let Some((sender, wire)) = sender {
            let _ = sender.send(RealtimeAudioInput::VoiceTurn(wire)).await;
        }
        Ok(())
    }

    async fn close_input(&self) {
        let sender = self.state.lock().await.as_ref().map(|state| {
            state.realtime_active.store(false, Ordering::Relaxed);
            state.control_tx.clone()
        });
        if let Some(sender) = sender {
            let (done, stopped) = oneshot::channel();
            if sender.send(RealtimeControl::Stop(done)).await.is_ok() {
                let _ = stopped.await;
            }
        }
    }

    pub(crate) async fn shutdown(&self) -> CodexResult<()> {
        if let Some(start) = self.pending_start.lock().await.take() {
            start.cancel();
        }
        let state = {
            let mut guard = self.state.lock().await;
            guard.take()
        };

        if let Some(state) = state {
            stop_conversation_state(state, RealtimeFanoutTaskStop::Await).await;
        }
        // The conversation ends or unloads: news voice was telling was not heard.
        let unheard = self.recovery.lock().unheard_news();
        crate::executor_notices::news_unheard(&unheard);
        Ok(())
    }
}

async fn stop_conversation_state(
    mut state: ConversationState,
    fanout_task_stop: RealtimeFanoutTaskStop,
) {
    state.realtime_active.store(false, Ordering::Relaxed);
    state.stop_token.cancel();
    let _ = state.input_task.await;

    if let Some(fanout_task) = state.fanout_task.take() {
        match fanout_task_stop {
            RealtimeFanoutTaskStop::Await => {
                let _ = fanout_task.await;
            }
            RealtimeFanoutTaskStop::Detach => {}
        }
    }
}

pub(crate) async fn handle_start(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationStartParams,
) -> CodexResult<()> {
    let cancellation = Arc::new(CancellationToken::new());
    if let Some(previous) = sess
        .conversation
        .pending_start
        .lock()
        .await
        .replace(Arc::clone(&cancellation))
    {
        previous.cancel();
    }
    // Startup can wait on a summary or handshake. Keep submission dispatch free to
    // accept Stop or a replacement Start during that wait.
    let sess = Arc::clone(sess);
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {}
            _ = run_start(&sess, sub_id, params, cancellation.as_ref().clone()) => {}
        }
        let mut pending = sess.conversation.pending_start.lock().await;
        if pending
            .as_ref()
            .is_some_and(|token| Arc::ptr_eq(token, &cancellation))
        {
            pending.take();
        }
    });
    Ok(())
}

async fn run_start(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationStartParams,
    cancellation: CancellationToken,
) {
    let realtime_session_id = params
        .realtime_session_id
        .clone()
        .or_else(|| Some(sess.thread_id.to_string()));
    let result = match prepare_realtime_start(sess, params).await {
        Ok(prepared_start) => handle_start_inner(sess, &sub_id, prepared_start, cancellation).await,
        Err(err) => Err(err),
    };
    if let Err(err) = result {
        error!("failed to start realtime conversation: {err}");
        let payload = realtime_failure(err);
        if matches!(payload, RealtimeEvent::PermanentError(_)) {
            let unheard = sess.conversation.recovery.lock().end_session();
            crate::executor_notices::news_unheard(&unheard);
        }
        sess.send_event_raw(Event {
            id: sub_id,
            msg: EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
                realtime_session_id,
                payload,
            }),
        })
        .await;
    }
}

fn realtime_failure(err: CodexErr) -> RealtimeEvent {
    let permanent = match err.details() {
        CodexErrorDetails::QuotaExceeded
        | CodexErrorDetails::UsageNotIncluded
        | CodexErrorDetails::RefreshTokenFailed(_)
        | CodexErrorDetails::InvalidRequest(_) => true,
        CodexErrorDetails::UnexpectedStatus(response) => matches!(
            response.status,
            http::StatusCode::UNAUTHORIZED | http::StatusCode::FORBIDDEN
        ),
        _ => false,
    };
    if permanent {
        RealtimeEvent::PermanentError(err.to_string())
    } else {
        RealtimeEvent::Error(err.to_string())
    }
}

/// Qwen's realtime endpoint: in the region of the key's endpoint, or, for a key saved with
/// none, of the provider's configured base URL, as the key's row names it; else the
/// international one.
fn qwen_voice_endpoint(key_base_url: Option<&str>, provider_base_url: Option<&str>) -> String {
    qwen_realtime_endpoint(key_base_url.or(provider_base_url))
}

struct PreparedRealtimeConversationStart {
    adapter: Arc<dyn VoiceAdapter>,
    origin: EntryOrigin,
    usage: Option<VoiceUsageCounter>,
    connection: VoiceConnection,
    requested_realtime_session_id: Option<String>,
    session_config: VoiceSessionConfig,
    input_mode: RealtimeInputMode,
}

async fn prepare_realtime_start(
    sess: &Arc<Session>,
    params: ConversationStartParams,
) -> CodexResult<PreparedRealtimeConversationStart> {
    let config = sess.get_config().await;
    // Voice has its own provider and key; the reasoning provider's never stand in.
    let voice_provider = &config.voice_provider();
    let provider = voice_provider.info.clone();
    let kind = VoiceAdapterKind::of(&provider).ok_or_else(|| {
        CodexErr::InvalidRequest(format!("`{}` has no realtime voice", voice_provider.id))
    })?;
    let auth = voice_auth(&provider, &sess.services.auth_manager).await?;
    let api_key = auth.api_key().map(str::to_string).ok_or_else(|| {
        CodexErr::InvalidRequest(format!("voice requires an API key for {}", provider.name))
    })?;
    let model = params
        .model
        .clone()
        .or_else(|| config.voice_model.clone())
        .unwrap_or_else(|| kind.default_model().to_string());
    let (adapter, endpoint): (Arc<dyn VoiceAdapter>, String) = match kind {
        VoiceAdapterKind::OpenAiRealtime => (
            Arc::new(OpenAiRealtimeVoice::new(
                provider.to_api_provider()?,
                default_headers(),
            )),
            provider.effective_base_url().to_string(),
        ),
        // Qwen's realtime endpoint is in the region of the key's endpoint.
        VoiceAdapterKind::QwenRealtime => {
            let endpoint = qwen_voice_endpoint(auth.base_url(), provider.base_url.as_deref());
            (
                Arc::new(QwenRealtimeVoice::new(&endpoint, Some(&model))),
                endpoint,
            )
        }
    };
    // Each voice's own override: OpenAI's never redirects Qwen's, nor sends it the Qwen key.
    let base_url = match kind {
        VoiceAdapterKind::OpenAiRealtime => config.experimental_realtime_ws_base_url.clone(),
        VoiceAdapterKind::QwenRealtime => config.experimental_qwen_realtime_ws_base_url.clone(),
    };
    let session_config =
        build_realtime_session_config(sess, &params, model, adapter.voices()).await?;
    let origin = EntryOrigin {
        runtime: EntryRuntime::Voice,
        provider: voice_provider.id.clone(),
        api: adapter.id().to_string(),
        model: session_config.model.clone().unwrap_or_default(),
        base_url_hash: replay_context_hash(base_url.as_deref().unwrap_or(&endpoint)),
        session_hash: replay_context_hash(&sess.session_id().to_string()),
    };
    let transcription_model = match kind {
        VoiceAdapterKind::OpenAiRealtime => session_config
            .transcription_model
            .as_deref()
            .unwrap_or(codex_api::REALTIME_V2_INPUT_TRANSCRIPTION_MODEL),
        // Qwen reports no transcription usage.
        VoiceAdapterKind::QwenRealtime => session_config
            .transcription_model
            .as_deref()
            .unwrap_or_default(),
    };
    let usage = sess.voice_usage_counter(
        &origin,
        base_url.as_deref().unwrap_or(&endpoint),
        transcription_model,
    );
    let requested_realtime_session_id = Some(session_config.session_id.clone());
    let originator = sess.originator().await;
    let mut extra_headers = HeaderMap::new();
    add_originator_header(&mut extra_headers, originator.as_str());
    extra_headers.extend(build_session_headers(
        Some(sess.session_id().to_string()),
        Some(sess.thread_id().to_string()),
    ));
    if let Some(thread_source) = sess.thread_config_snapshot().await.thread_source
        && thread_source.as_str().len() <= REALTIME_THREAD_SOURCE_MAX_BYTES
        && let Ok(metadata) = to_ascii_json_string(&json!({ THREAD_SOURCE_KEY: thread_source }))
        && let Ok(metadata) = HeaderValue::from_str(&metadata)
    {
        extra_headers.insert(X_CODEX_TURN_METADATA_HEADER, metadata);
    }
    let headers = extra_headers
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
        .collect();
    Ok(PreparedRealtimeConversationStart {
        adapter,
        origin,
        usage,
        connection: VoiceConnection {
            base_url,
            api_key,
            headers,
        },
        requested_realtime_session_id,
        session_config,
        input_mode: params.input_mode,
    })
}

/// The session's settings for `model`; `voices` are the adapter's, its default first.
pub(crate) async fn build_realtime_session_config(
    sess: &Arc<Session>,
    params: &ConversationStartParams,
    model: String,
    voices: &[String],
) -> CodexResult<VoiceSessionConfig> {
    let config = sess.get_config().await;
    // Voice takes the conversation's current personality, as its models do.
    let personality = if config.features.enabled(Feature::Personality) {
        sess.thread_config_snapshot()
            .await
            .personality
            .unwrap_or_default()
    } else {
        Personality::Default
    };
    let prompt = prepare_realtime_backend_prompt(
        params.prompt.clone(),
        config.experimental_realtime_ws_backend_prompt.clone(),
        personality,
    );
    let startup_context = if params.include_startup_context {
        config
            .experimental_realtime_ws_startup_context
            .clone()
            .unwrap_or_default()
    } else {
        String::new()
    };
    let prompt = match (prompt.is_empty(), startup_context.is_empty()) {
        (true, true) => String::new(),
        (true, false) => startup_context,
        (false, true) => prompt,
        (false, false) => format!("{prompt}\n\n{startup_context}"),
    };
    let model = Some(model);
    let mode = match config.realtime.session_type {
        RealtimeWsMode::Conversational => SessionMode::Conversation,
        RealtimeWsMode::Transcription => SessionMode::Transcription,
    };
    let voice = params
        .voice
        .clone()
        .or_else(|| config.realtime.voice.clone())
        .or_else(|| voices.first().cloned())
        .unwrap_or_default();
    if !voices.contains(&voice) {
        return Err(CodexErr::InvalidRequest(format!(
            "voice `{voice}` is not supported; supported voices: {}",
            voices.join(", ")
        )));
    }
    Ok(VoiceSessionConfig {
        session_id: params
            .realtime_session_id
            .clone()
            .unwrap_or_else(|| sess.thread_id.to_string()),
        model,
        instructions: prompt,
        tools: Vec::new(),
        voice,
        mode,
        output: match params.output_modality {
            RealtimeOutputModality::Audio => OutputModality::Audio,
            RealtimeOutputModality::Text => OutputModality::Text,
        },
        turn_detection: turn_detection(
            params.input_mode,
            !config
                .features
                .enabled(codex_features::Feature::FullToolSet),
        ),
        transcription_model: config.realtime.transcription_model.clone(),
        refused: sess.conversation.recovery.lock().refused.clone(),
    })
}

/// JT's input modes: the voice model's turn detection, which in push to talk leaves replies
/// and interruptions to JT. When `jt_replies`, JT asks for every reply itself, so each takes
/// its step's rules.
fn turn_detection(input_mode: RealtimeInputMode, jt_replies: bool) -> TurnDetection {
    let automatic = input_mode == RealtimeInputMode::AlwaysListening;
    TurnDetection::Provider {
        silence_ms: VOICE_TURN_SILENCE_MS,
        replies: automatic && !jt_replies,
        interrupts: automatic,
    }
}

/// What a session needs from its voice provider: the shell's audio both ways, transcripts for
/// the conversation record, and, to talk, spoken replies, tools and a context JT can add to.
/// Where the provider cannot remove items, taken-back turns stay in its copy and compaction
/// does not edit it.
fn voice_requirements(config: &VoiceSessionConfig) -> VoiceRequirements {
    let conversation = config.mode == SessionMode::Conversation;
    let shell_audio = AudioFormat {
        encoding: AudioEncoding::Pcm16,
        sample_rate_hz: speech_audio::INPUT_SAMPLE_RATE as u32,
        channels: 1,
    };
    VoiceRequirements {
        audio_output: conversation && config.output == OutputModality::Audio,
        tool_calls: conversation,
        user_transcription: true,
        video_frames: false,
        context_editing: conversation.then_some(ContextEditing::Append),
        input_audio_format: Some(shell_audio),
        output_audio_format: (conversation && config.output == OutputModality::Audio)
            .then_some(shell_audio),
    }
}

/// A failed connection as the start error its class calls for.
fn voice_start_error(error: VoiceError) -> CodexErr {
    match error.class {
        VoiceErrorClass::Permanent | VoiceErrorClass::Configuration => {
            CodexErr::InvalidRequest(error.message)
        }
        VoiceErrorClass::Transient
        | VoiceErrorClass::ReplyInProgress
        | VoiceErrorClass::NothingToInterrupt
        | VoiceErrorClass::Idle => CodexErr::Stream(error.message),
    }
}

/// The voices the settings' voice provider offers for their voice model, its default first.
pub fn voice_names(config: &crate::config::Config) -> Vec<String> {
    let provider = config.voice_provider();
    VoiceAdapterKind::of(&provider.info).map_or_else(Vec::new, |kind| {
        let model = config
            .voice_model
            .as_deref()
            .unwrap_or(kind.default_model());
        kind.voices(model)
    })
}

pub(crate) fn prefix_realtime_text(text: String, prefix: &str) -> String {
    if text.is_empty() || text.starts_with(prefix) {
        return text;
    }
    format!("{prefix}{text}")
}

/// Quotes that close a sentence after its end mark.
const SENTENCE_CLOSERS: [char; 2] = ['"', '\u{201d}'];

/// Text voice speaks word for word, in parts of at most `max_chars` characters when the provider
/// sets that limit: whole sentences where they fit, else words, else characters. The parts
/// together are the text.
fn speech_parts(text: &str, max_chars: Option<u32>) -> Vec<String> {
    let Some(limit) = max_chars
        .map(|max| usize::try_from(max).unwrap_or(usize::MAX))
        .filter(|limit| *limit > 0 && text.chars().count() > *limit)
    else {
        return vec![text.to_string()];
    };
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut part_chars = 0;
    for sentence in sentences(text) {
        let pieces = if sentence.chars().count() <= limit {
            vec![sentence]
        } else {
            words(sentence)
                .into_iter()
                .flat_map(|word| chunks(word, limit))
                .collect()
        };
        for piece in pieces {
            let chars = piece.chars().count();
            if part_chars + chars > limit && !part.is_empty() {
                parts.push(std::mem::take(&mut part));
                part_chars = 0;
            }
            part.push_str(piece);
            part_chars += chars;
        }
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

/// `text`'s sentences, each with its closing quotes and the space after it. A sentence ends at
/// `.`, `!` or `?` before a space or the end, at `。`, `！` or `？`, and at a line's end; not at a
/// dot between digits or in a run of dots.
fn sentences(text: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let char_at = |index: usize| chars.get(index).map(|(_, c)| *c);
    let past = |mut index: usize, skip: &dyn Fn(char) -> bool| {
        while char_at(index).is_some_and(skip) {
            index += 1;
        }
        index
    };
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while let Some(c) = char_at(index) {
        let previous = index.checked_sub(1).and_then(char_at);
        let next = char_at(index + 1);
        let ends = match c {
            '\n' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}' => true,
            '.' if previous == Some('.') || next == Some('.') => false,
            '.' if previous.is_some_and(|c| c.is_ascii_digit())
                && next.is_some_and(|c| c.is_ascii_digit()) =>
            {
                false
            }
            '.' | '!' | '?' => char_at(past(index + 1, &|c| SENTENCE_CLOSERS.contains(&c)))
                .is_none_or(char::is_whitespace),
            _ => false,
        };
        if !ends {
            index += 1;
            continue;
        }
        let after = past(index + 1, &|c| SENTENCE_CLOSERS.contains(&c));
        let after = past(after, &char::is_whitespace);
        let end = chars.get(after).map_or(text.len(), |(at, _)| *at);
        sentences.push(&text[start..end]);
        start = end;
        index = after;
    }
    if start < text.len() {
        sentences.push(&text[start..]);
    }
    sentences
}

/// `text`'s words, each with the space after it.
fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    let mut after_word = false;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            after_word |= in_word;
            in_word = false;
        } else {
            if after_word {
                words.push(&text[start..at]);
                start = at;
                after_word = false;
            }
            in_word = true;
        }
    }
    words.push(&text[start..]);
    words
}

/// `text` in runs of at most `limit` characters.
fn chunks(text: &str, limit: usize) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    for (count, (at, _)) in text.char_indices().enumerate() {
        if count > 0 && count % limit == 0 {
            chunks.push(&text[start..at]);
            start = at;
        }
    }
    chunks.push(&text[start..]);
    chunks
}

async fn handle_start_inner(
    sess: &Arc<Session>,
    sub_id: &str,
    prepared_start: PreparedRealtimeConversationStart,
    cancellation: CancellationToken,
) -> CodexResult<()> {
    let PreparedRealtimeConversationStart {
        adapter,
        origin,
        usage,
        connection,
        requested_realtime_session_id,
        mut session_config,
        input_mode,
    } = prepared_start;
    let missing = adapter
        .capabilities()
        .missing(&voice_requirements(&session_config));
    if !missing.is_empty() {
        return Err(CodexErr::InvalidRequest(format!(
            "the voice provider `{}` cannot do what this session needs: {}",
            adapter.id(),
            missing.join(", ")
        )));
    }
    let target = crate::realtime_tools::context::VoiceTarget {
        origin: origin.clone(),
        // Voice hears the user's speech; everything else reaches it as text and, where its
        // model takes them, images.
        input_modalities: std::iter::once(InputModality::Text)
            .chain(
                adapter
                    .capabilities()
                    .image_input
                    .then_some(InputModality::Image),
            )
            .collect(),
    };
    let capabilities = if session_config.mode == SessionMode::Conversation {
        let tools =
            crate::realtime_tools::RealtimeTools::prepare(sess, &session_config, target).await?;
        let instructions = tools.instructions().await?;
        session_config.instructions = instructions;
        Some(tools)
    } else {
        None
    };
    sess.conversation.end_replaced().await;
    // In JT's thinking modes voice takes the turn step by step, and JT asks for every reply.
    // Each connection starts its reply afresh and the turn goes on; dictation has no thinking
    // replies.
    {
        let fast_thinking = capabilities.is_some()
            && !sess
                .get_config()
                .await
                .features
                .enabled(codex_features::Feature::FullToolSet);
        let mut recovery = sess.conversation.recovery.lock();
        if fast_thinking {
            recovery
                .steps
                .get_or_insert_with(voice_steps::VoiceSteps::new);
        } else {
            recovery.steps = None;
        }
    }
    session_config.tools = match &capabilities {
        Some(tools) => tools.definitions().await,
        None => Vec::new(),
    };
    // Replies nobody heard stay in the saved conversation but are left out of the replay.
    let unheard = sess.conversation.recovery.lock().take_unheard_items();
    let unheard = sess.realtime_reply_segments(&unheard).await;
    let excluded = sess.conversation.recovery.lock().unheard_segments(unheard);
    let history = match &capabilities {
        Some(tools) => tools.history(&excluded).await,
        None => Vec::new(),
    };
    info!("starting realtime conversation");
    let requirements = voice_requirements(&session_config);
    let started_event = RealtimeConversationStartedEvent {
        realtime_session_id: requested_realtime_session_id.clone(),
        origin: Some(origin.clone()),
        capabilities: Some(adapter.capabilities().clone()),
        input_audio: requirements.input_audio_format,
        output_audio: requirements.output_audio_format,
    };
    let tool_context = sess
        .services
        .thread_extension_data
        .get::<crate::tools::step_context::ToolStepContextSource>()
        .map(|source| (*source).clone());
    let screen_context = sess.get_config().await.realtime.screen_context;
    // Fast thinking sees the conversation's background work in each reply.
    let running_work = if sess.conversation.recovery.lock().steps.is_some() {
        let config = sess.get_config().await;
        Some(crate::executor_notices::RunningWork {
            manager: crate::executors::manager(
                &config.codex_home,
                config.executor_adapters_dir.as_deref(),
            ),
            conversation: sess.thread_id.to_string(),
        })
    } else {
        None
    };
    let start = RealtimeStart {
        cancellation,
        origin,
        usage,
        capabilities: capabilities.clone(),
        tool_context,
        screen_context,
        running_work,
        history,
        adapter,
        connection,
        session_config,
        input_mode,
    };
    let start_output = sess.conversation.start(start).await?;
    let config = sess.get_config().await;
    let executors =
        crate::executors::manager(&config.codex_home, config.executor_adapters_dir.as_deref());
    // The inbox's feed gives voice its conversation's news from now on.
    crate::executor_notices::feed_inbox(config.codex_home.as_path(), &executors);
    crate::executor_notices::voice_started(sess);
    // News the user has not heard joins the reply to their next input.
    let unheard = crate::executor_notices::unheard_news(
        config.codex_home.as_path(),
        &executors,
        &sess.thread_id.to_string(),
    );
    sess.conversation.recovery.lock().hold_news(unheard);
    crate::executor_notices::watch(sess, &executors);

    info!("realtime conversation started");

    sess.send_event_raw(Event {
        id: sub_id.to_string(),
        msg: EventMsg::RealtimeConversationStarted(started_event),
    })
    .await;

    let RealtimeStartOutput {
        connection,
        realtime_active,
        events_rx,
    } = start_output;

    let sess_clone = Arc::clone(sess);
    let sub_id = sub_id.to_string();
    let fanout_realtime_active = Arc::clone(&realtime_active);
    let user_answers = crate::executor_notices::UserAnswers::of(sess);
    let answer_executors = executors.clone();
    let fanout_task = tokio::spawn(async move {
        let ev = |msg| Event {
            id: sub_id.clone(),
            msg,
        };
        let mut admitted = tokio::task::JoinSet::new();
        let (mut input_activity, _) = sess_clone
            .input_queue
            .subscribe_activity(/*turn_state*/ None)
            .await;
        let mut end = RealtimeConversationEnd::TransportClosed;
        let mut voice_turn_hold = VoiceTurnHold::default();
        loop {
            let event = tokio::select! {
                event = events_rx.recv() => match event { Ok(event) => event, Err(_) => break },
                changed = input_activity.changed(), if capabilities.is_some() => {
                    if changed.is_err() { break; }
                    if let Some(tools) = &capabilities {
                        tools.deliver_pending_context(&fanout_realtime_active).await;
                    }
                    continue;
                }
            };
            // A push-to-talk turn's speech waits for the turn's end; taken-back speech never
            // reaches history, memory or clients.
            for event in voice_turn_hold.admit(event) {
                user_answers.observe_voice(&event, || {
                    crate::executor_notices::waiting_requests(&answer_executors)
                });
                // The end of a turn sent again only releases its held speech.
                if matches!(
                    &event,
                    RealtimeEvent::VoiceTurn(RealtimeVoiceTurn::ResentEnded)
                ) {
                    continue;
                }
                match &event {
                    RealtimeEvent::AudioOut(_) => {}
                    _ => {
                        // Transcripts, tool calls and conversation items may contain
                        // credentials. Keep this receipt free of event payloads.
                        info!("received realtime conversation event");
                    }
                }
                if matches!(
                    &event,
                    RealtimeEvent::Error(_)
                        | RealtimeEvent::PermanentError(_)
                        | RealtimeEvent::PlaybackError(_)
                ) {
                    end = RealtimeConversationEnd::Error;
                }
                if matches!(&event, RealtimeEvent::PermanentError(_)) {
                    // Reconnecting cannot repair it, so nothing is answered once voice is back.
                    let unheard = sess_clone.conversation.recovery.lock().end_session();
                    crate::executor_notices::news_unheard(&unheard);
                }
                if matches!(&event, RealtimeEvent::InputAudioSpeechStarted(_)) {
                    sess_clone.input_queue.notify_realtime_activity();
                }
                sess_clone
                    .send_event_raw(ev(EventMsg::RealtimeConversationRealtime(
                        RealtimeConversationRealtimeEvent {
                            realtime_session_id: requested_realtime_session_id.clone(),
                            payload: event.clone(),
                        },
                    )))
                    .await;
                sess_clone.sync_realtime_context().await;
                if let RealtimeEvent::InputTranscriptDone(done) = &event
                    && let Some(item_id) = &done.item_id
                {
                    sess_clone
                        .conversation
                        .recovery
                        .lock()
                        .speech_recorded(connection, item_id);
                }
                if let Some(tools) = &capabilities {
                    tools.observe_context_event(&event);
                }
                if let RealtimeEvent::InputTranscriptDone(done) = &event
                    && let Some(tools) = &capabilities
                {
                    tools.record_voice_input(&done.text).await;
                }
                if let RealtimeEvent::FunctionCallRequested(item) = event
                    && let Some(tools) = &capabilities
                {
                    let tools = Arc::clone(tools);
                    // Keep the decision made at receipt, even if a new reply has since begun.
                    let (epoch, admission) = {
                        let mut recovery = sess_clone.conversation.recovery.lock();
                        let epoch = recovery.tools.dispatch_epoch(&item.call_id);
                        let admission = recovery.call_admissions.remove(&item.call_id);
                        (epoch, admission)
                    };
                    admitted.spawn(async move {
                        tools.dispatch(item, epoch, admission).await;
                    });
                }
            }
        }
        if let Some(tools) = capabilities {
            tokio::spawn(async move {
                while let Some(result) = admitted.join_next().await {
                    if let Err(err) = result {
                        warn!(%err, "Realtime capability task failed");
                    }
                }
                tools.finish().await;
            });
        }
        // However the transport ended, news voice was telling was not heard; a reconnect may
        // still tell it, and hearing it then counts.
        let unheard = sess_clone.conversation.recovery.lock().unheard_news();
        crate::executor_notices::news_unheard(&unheard);
        if fanout_realtime_active.swap(false, Ordering::Relaxed) {
            match end {
                RealtimeConversationEnd::TransportClosed => {
                    info!("realtime conversation transport closed");
                }
                RealtimeConversationEnd::Requested | RealtimeConversationEnd::Error => {}
            }
            sess_clone
                .conversation
                .finish_if_active(&fanout_realtime_active)
                .await;
            send_realtime_conversation_closed(
                &sess_clone,
                sub_id,
                end,
                requested_realtime_session_id,
            )
            .await;
        }
    });
    sess.conversation
        .register_fanout_task(&realtime_active, fanout_task)
        .await;

    Ok(())
}

pub(crate) async fn handle_audio(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationAudioParams,
) {
    if let Err(err) = sess.conversation.audio_in(params.frame).await {
        error!("failed to append realtime audio: {err}");
        if sess.conversation.running_state().await.is_some() {
            warn!("realtime audio input failed while the session was already ending");
        } else {
            send_conversation_error(sess, sub_id, err.to_string(), CodexErrorInfo::BadRequest)
                .await;
        }
    }
}

/// Voice's credential: the voice provider's (a profile, or a key variable the registry names
/// for it; OpenAI's for a provider that takes OpenAI's).
async fn voice_auth(
    provider: &ModelProviderInfo,
    auth_manager: &Arc<AuthManager>,
) -> CodexResult<CodexAuth> {
    create_model_provider(provider.clone(), Some(Arc::clone(auth_manager)))
        .auth()
        .await
        .ok_or_else(|| {
            CodexErr::InvalidRequest(format!("voice requires an API key for {}", provider.name))
        })
}

pub(crate) async fn handle_text(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationTextParams,
) {
    if params.role == ConversationTextRole::User {
        crate::executor_notices::user_input(sess).await;
    }
    handle_text_as(sess, sub_id, params, /*report*/ None).await;
}

/// What the user clicked, asked about in the client's words. Whatever those say, they approve and
/// answer nothing that waits for the user.
pub(crate) async fn handle_clicked_question(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationTextParams,
) {
    crate::executor_notices::UserAnswers::of(sess).user_clicked();
    handle_text_as(sess, sub_id, params, /*report*/ None).await;
}

/// Background work's news for the user, as a result of the call that started the work: fast
/// thinking tells the user in a report that calls no tools.
pub(crate) async fn handle_work_report(
    sess: &Arc<Session>,
    sub_id: String,
    call: crate::executor_notices::WorkCall,
    text: String,
) {
    let params = ConversationTextParams {
        text,
        role: ConversationTextRole::Developer,
        request_response: true,
        client_id: None,
        expected_connection_id: None,
        attachments: Vec::new(),
    };
    handle_text_as(sess, sub_id, params, Some(call)).await;
}

async fn handle_text_as(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationTextParams,
    report: Option<crate::executor_notices::WorkCall>,
) {
    if let Some(expected) = params.expected_connection_id
        && sess.conversation.connection_id().await != Some(expected)
    {
        return;
    }
    debug!(text = %params.text, "[realtime-text] appending realtime conversation text input");
    sess.input_queue.notify_realtime_activity();
    let capabilities = sess
        .conversation
        .state
        .lock()
        .await
        .as_ref()
        .and_then(|state| state.capabilities.clone());
    let items = match (&capabilities, &report) {
        (Some(tools), Some(call)) => tools.record_work_report(call, params.text.clone()).await,
        (Some(tools), None) => tools.record_text(&params).await,
        (None, _) => None,
    };
    if let Err(err) = sess
        .conversation
        .text_item_in(RealtimeText {
            params,
            items,
            generation: None,
            report,
        })
        .await
    {
        error!("failed to append realtime text: {err}");
        if sess.conversation.running_state().await.is_some() {
            warn!("realtime text input failed while the session was already ending");
        } else {
            send_conversation_error(sess, sub_id, err.to_string(), CodexErrorInfo::BadRequest)
                .await;
        }
    }
}

/// Text whose attachments take time to understand still stops the reply when it is sent.
pub(crate) async fn handle_interrupt(sess: &Arc<Session>) {
    sess.conversation.interrupt_in().await;
}

/// The user clicked an answer or a control. What voice says stops, and its context learns of
/// `told`, what was clicked with the call it answers; nothing replies to it.
pub(crate) async fn handle_click(
    sess: &Arc<Session>,
    told: Option<(crate::executor_notices::WorkCall, String)>,
) {
    let (sender, capabilities) = {
        let state = sess.conversation.state.lock().await;
        let Some(state) = state.as_ref() else {
            return;
        };
        (state.control_tx.clone(), state.capabilities.clone())
    };
    let clicked = match told {
        Some((call, text)) => {
            let items = match &capabilities {
                Some(tools) => tools.record_work_report(&call, text.clone()).await,
                None => None,
            };
            Some(ClickedData { call, text, items })
        }
        None => None,
    };
    let _ = sender.send(RealtimeControl::Click(clicked)).await;
}

pub(crate) async fn handle_speech(
    sess: &Arc<Session>,
    sub_id: String,
    params: ConversationSpeechParams,
) {
    debug!("[realtime-text] appending realtime speech");
    if let Err(err) = sess.conversation.append_speech(params.text).await {
        error!("failed to append realtime speech: {err}");
        if sess.conversation.running_state().await.is_some() {
            warn!("realtime speech append failed while the session was already ending");
        } else {
            send_conversation_error(sess, sub_id, err.to_string(), CodexErrorInfo::BadRequest)
                .await;
        }
    }
}

pub(crate) async fn handle_playback(sess: &Arc<Session>, report: RealtimePlaybackReport) {
    sess.conversation.playback_in(report).await;
}

pub(crate) async fn handle_input_mode(
    sess: &Arc<Session>,
    sub_id: String,
    input_mode: RealtimeInputMode,
) {
    if let Err(err) = sess.conversation.input_mode_in(input_mode).await {
        send_conversation_error(sess, sub_id, err.to_string(), CodexErrorInfo::BadRequest).await;
    }
}

pub(crate) async fn handle_voice_turn(
    sess: &Arc<Session>,
    sub_id: String,
    action: RealtimeVoiceTurnAction,
) {
    if let Err(err) = sess.conversation.voice_turn_in(action).await {
        send_conversation_error(sess, sub_id, err.to_string(), CodexErrorInfo::BadRequest).await;
    }
}

pub(crate) async fn handle_close(sess: &Arc<Session>, sub_id: String) {
    sess.conversation.close_input().await;
    // Voice off or a switch: nothing said is answered once voice is back, and news voice was
    // telling was not heard.
    let unheard = sess.conversation.recovery.lock().end_session();
    crate::executor_notices::news_unheard(&unheard);
    end_realtime_conversation(sess, sub_id, RealtimeConversationEnd::Requested).await;
}

fn spawn_realtime_input_task(input: RealtimeInputTask) -> JoinHandle<()> {
    let connection_stop_guard = input.stop_token.clone().drop_guard();
    tokio::spawn(async move {
        // Release maintenance's event sender on every exit, after reporting any
        // transport error, so fanout can drain the queue and close the session.
        let _connection_stop_guard = connection_stop_guard;
        let events_tx = input.events_tx.clone();
        let exit = run_realtime_input_task(input).await;
        if let RealtimeInputTaskExit::TransportLost { err, .. } = exit {
            report_realtime_transport_loss(&events_tx, err).await;
        }
    })
}

enum RealtimeInputTaskExit {
    Terminal,
    TransportLost { err: VoiceError },
}

async fn run_realtime_input_task(input: RealtimeInputTask) -> RealtimeInputTaskExit {
    let RealtimeInputTask {
        recovery,
        origin,
        usage,
        connection,
        resend,
        mut replayed,
        mut voice,
        api_key,
        session_id,
        session_settings,
        tool_context,
        screen_context,
        running_work,
        waiting_for_user,
        control_rx,
        speech_rx,
        audio_rx,
        events_tx,
        stop_token,
    } = input;

    let mut output_audio_state = RealtimePlayback::default();
    let mut response_create_queue = RealtimeResponseCreateQueue::new(recovery.clone());
    response_create_queue.origin = Some(origin.clone());
    response_create_queue.session_instructions = session_settings.instructions;
    response_create_queue.session_tools = session_settings.tools;
    response_create_queue.tool_context = tool_context;
    response_create_queue.screen_context = screen_context;
    response_create_queue.running_work = running_work;
    response_create_queue.waiting_for_user = waiting_for_user;
    let mut resend = std::collections::VecDeque::from(resend);

    let mut revision = 0u64;
    loop {
        let result = tokio::select! {
            _ = stop_token.cancelled() => Err(RealtimeInputTaskExit::Terminal),
            voice_event = voice.next_event() => {
                match voice_event {
                    Ok(Some(event)) => {
                        revision += 1;
                        handle_voice_event(
                            event,
                            &voice,
                            &origin,
                            usage.as_ref(),
                            &api_key,
                            &session_id,
                            &events_tx,
                            &mut output_audio_state,
                            &mut response_create_queue,
                            &recovery,
                            connection,
                        )
                        .await
                        .map_err(classify_realtime_input_error)
                    }
                    Ok(None) => Err(RealtimeInputTaskExit::Terminal),
                    Err(err) => Err(RealtimeInputTaskExit::TransportLost {
                        err,
                    }),
                }
            }
            control = control_rx.recv() => {
                if !matches!(&control, Ok(RealtimeControl::Quiet(_) | RealtimeControl::Rotate(..))) {
                    revision += 1;
                }
                match control {
                    Ok(RealtimeControl::Text(text)) => handle_text_input(
                        text, voice.as_ref(), &mut response_create_queue, &origin,
                    ).await.map_err(classify_realtime_input_error),
                    Ok(RealtimeControl::Interrupt) => response_create_queue
                        .cancel_active(voice.as_ref())
                        .await
                        .map_err(classify_realtime_input_error),
                    Ok(RealtimeControl::Click(clicked)) => handle_click_input(
                        clicked, voice.as_ref(), &mut response_create_queue, &origin,
                    ).await.map_err(classify_realtime_input_error),
                    Ok(RealtimeControl::InputMode(input_mode)) => {
                        let applied = recovery.lock().set_input_mode(connection, input_mode);
                        match applied {
                            Some(input_mode) => voice_turn::send_input_mode(
                                input_mode, voice.as_ref(), &mut response_create_queue,
                            ).await.map_err(classify_realtime_input_error),
                            None => Ok(()),
                        }
                    }
                    Ok(RealtimeControl::Playback(report, done)) => {
                        let result = async {
                            if output_audio_state.interrupts_active(&report.items) {
                                response_create_queue.cancel_active(voice.as_ref()).await?;
                            }
                            if output_audio_state.apply(report.items, voice.as_ref()).await? {
                                let _ = events_tx.send(RealtimeEvent::PlaybackError("Audio playback failed".to_string())).await;
                                anyhow::bail!("audio playback failed");
                            }
                            Ok(())
                        }.await;
                        let _ = done.send(());
                        result.map_err(classify_realtime_input_error)
                    }
                    Ok(RealtimeControl::Quiet(answer)) => {
                        let mode = recovery.lock().rotation_mode();
                        let ready = response_create_queue.is_quiet()
                            && output_audio_state.is_idle() && resend.is_empty()
                            && control_rx.is_empty() && speech_rx.is_empty();
                        let _ = answer.send(mode.filter(|_| ready).map(|input_mode| {
                            rotation::Checkpoint { revision, input_mode }
                        }));
                        Ok(())
                    }
                    Ok(RealtimeControl::Rotate(replacement, answer)) => {
                        let ready = {
                            let mut ledger = recovery.lock();
                            let ready = replacement.revision == revision
                                && response_create_queue.is_quiet() && output_audio_state.is_idle()
                                && resend.is_empty() && control_rx.is_empty() && speech_rx.is_empty()
                                && audio_rx.is_empty() && ledger.rotation_mode().is_some();
                            if ready {
                                ledger.rotated();
                                response_create_queue.calls.clear();
                                replacement.usage.store(0, Ordering::Relaxed);
                                let old = std::mem::replace(&mut voice, replacement.voice);
                                replayed = replacement.replayed;
                                revision += 1;
                                // Closing the old transport cannot hold up the new one.
                                tokio::spawn(async move { let _ = old.close().await; });
                            }
                            ready
                        };
                        let _ = answer.send(ready);
                        if ready {
                            handle_voice_event(
                                replacement.ready, &voice, &origin, usage.as_ref(), &api_key, &session_id, &events_tx,
                                &mut output_audio_state, &mut response_create_queue,
                                &recovery, connection,
                            ).await.map_err(classify_realtime_input_error)
                        } else {
                            Ok(())
                        }
                    }
                    Ok(RealtimeControl::Stop(done)) => {
                        let _ = done.send(());
                        Err(RealtimeInputTaskExit::Terminal)
                    }
                    Err(_) => Err(RealtimeInputTaskExit::Terminal),
                }
            }
            // Explicit speech that should be sent to voice, once what the lost connection
            // left is sent: a tool's continuation follows the speech it may answer.
            speech_output = speech_rx.recv(), if resend.is_empty() => {
                revision += 1;
                handle_speech_output(
                    speech_output,
                    voice.as_ref(),
                    &mut response_create_queue,
                    &replayed,
                )
                .await
                .map_err(classify_realtime_input_error)
            }
            // What the lost connection left, then audio frames captured from the user microphone.
            user_audio = async {
                match resend.pop_front() {
                    Some(input) => Ok(input),
                    None => audio_rx.recv().await,
                }
            } => {
                if !matches!(&user_audio, Ok(RealtimeAudioInput::Frame(_))) {
                    revision += 1;
                }
                handle_user_audio_input(
                    user_audio,
                    &voice,
                    &events_tx,
                    &mut response_create_queue,
                    &replayed,
                )
                .await
                .map_err(classify_realtime_input_error)
            }
        };
        if let Err(exit) = result {
            break exit;
        }
    }
}

fn classify_realtime_input_error(err: anyhow::Error) -> RealtimeInputTaskExit {
    match err.downcast::<VoiceError>() {
        Ok(err) => RealtimeInputTaskExit::TransportLost { err },
        Err(err) => {
            warn!("realtime input task stopped: {err}");
            RealtimeInputTaskExit::Terminal
        }
    }
}

async fn report_realtime_transport_loss(events_tx: &Sender<RealtimeEvent>, err: VoiceError) {
    error!("realtime stream closed: {err}");
    let _ = events_tx.send(voice_failure(err)).await;
}

/// A text message as an entry with an id of its own, so the voice model's copy keeps it apart
/// from any earlier message with the same words.
fn text_entry(text: String, role: ConversationTextRole, origin: &EntryOrigin) -> ConversationEntry {
    let content = vec![EntryContent::Text { text }];
    ConversationEntry {
        id: Some(format!("jttext_{}", uuid::Uuid::now_v7().simple())),
        origin: origin.clone(),
        metadata: None,
        harness: None,
        body: match role {
            ConversationTextRole::User => EntryBody::Message(MessageEntry {
                role: MessageRole::User,
                content,
                phase: None,
                signature: None,
            }),
            ConversationTextRole::Assistant => EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                content,
                phase: None,
                signature: None,
            }),
            ConversationTextRole::Developer => EntryBody::Context(ContextEntry { content }),
        },
    }
}

async fn handle_text_input(
    text: RealtimeText,
    voice: &dyn VoiceSession,
    response_create_queue: &mut RealtimeResponseCreateQueue,
    origin: &EntryOrigin,
) -> anyhow::Result<()> {
    let RealtimeText {
        params,
        items,
        generation,
        report,
    } = text;
    // Text that wants a reply interrupts like speech; text appended for context does not. News
    // interrupts nothing: its report waits for voice to be idle.
    if params.request_response && report.is_none() {
        response_create_queue.cancel_active(voice).await?;
    }
    let news = report.clone().map(|call| (call, params.text.clone()));
    let entries = match items {
        Some(items) => items,
        None => match &report {
            Some(call) => crate::executor_notices::work_entries(call, params.text)
                .into_iter()
                .map(|entry| entry.recorded(origin.clone()))
                .collect(),
            None => vec![text_entry(params.text, params.role, origin)],
        },
    };
    let items = entries
        .iter()
        .flat_map(|entry| voice.item_ids(entry))
        .collect::<Vec<_>>();
    let news_calls = entries
        .iter()
        .filter_map(|entry| voice.result_call_id(entry))
        .collect::<Vec<_>>();
    voice.append_context(entries).await?;
    if let Some((call, text)) = news
        && response_create_queue.refused(&items)
    {
        warn!("the voice provider refused background news; the user's next turn gives it");
        response_create_queue.keep_refused_news(call, text, generation);
        return Ok(());
    }
    // Whether anything follows the news in the context when its report goes decides whether
    // voice may already have told it.
    if let Some(call) = &report {
        response_create_queue.news_at_tail = true;
        response_create_queue
            .news_calls
            .extend(news_calls.into_iter().map(|id| (call.clone(), id)));
    } else {
        response_create_queue.news_at_tail = false;
    }
    if let Some(generation) = generation {
        // The user's own words: a reply to them gets the screens before them.
        if report.is_none() {
            response_create_queue.user_item = items.first().cloned();
        }
        response_create_queue
            .request_create(
                voice,
                RealtimeResponseCreateOrigin::Input(generation),
                "text input",
            )
            .await?;
    }
    Ok(())
}

async fn handle_click_input(
    clicked: Option<ClickedData>,
    voice: &dyn VoiceSession,
    response_create_queue: &mut RealtimeResponseCreateQueue,
    origin: &EntryOrigin,
) -> anyhow::Result<()> {
    response_create_queue.user_clicked(voice).await?;
    if let Some(ClickedData { call, text, items }) = clicked {
        let entries = items.unwrap_or_else(|| {
            crate::executor_notices::work_entries(&call, text)
                .into_iter()
                .map(|entry| entry.recorded(origin.clone()))
                .collect()
        });
        response_create_queue.news_at_tail = false;
        voice.append_context(entries).await?;
    }
    response_create_queue
        .send_create_if_ready(voice, "click")
        .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "the connection task's state is passed whole, as the server-event handler always took it"
)]
async fn handle_voice_event(
    event: VoiceEvent,
    voice: &Arc<dyn VoiceSession>,
    origin: &EntryOrigin,
    usage: Option<&VoiceUsageCounter>,
    api_key: &str,
    session_id: &str,
    events_tx: &Sender<RealtimeEvent>,
    output_audio_state: &mut RealtimePlayback,
    response_create_queue: &mut RealtimeResponseCreateQueue,
    recovery: &SharedRecovery,
    connection: u64,
) -> anyhow::Result<()> {
    // Counted as it arrives: the provider bills a reply that playback later drops, and a tool
    // call counts as the model made it, whether or not it runs.
    if let Some(usage) = usage {
        usage.count(&event);
    }
    if let VoiceEvent::Error(error) = &event {
        match error.class {
            VoiceErrorClass::NothingToInterrupt => {
                // The reply had already finished when the cancel arrived. Not forwarded: it is
                // no fault.
                info!("voice interrupt found nothing to cancel");
                if response_create_queue.cancel_in_flight {
                    response_create_queue
                        .mark_finished(voice.as_ref(), "cancel rejected")
                        .await?;
                }
                return Ok(());
            }
            VoiceErrorClass::ReplyInProgress => {
                // The reply request raced one in progress: it waits for that one to finish.
                warn!("voice reply request raced an active reply; deferring");
                response_create_queue.active_default_response = true;
                return Ok(());
            }
            VoiceErrorClass::Transient
            | VoiceErrorClass::Permanent
            | VoiceErrorClass::Configuration
            | VoiceErrorClass::Idle => {}
        }
    }
    if let VoiceEvent::SessionUpdated { expires_at, .. } = &event {
        recovery.lock().expires_at = *expires_at;
    }
    let Some(event) = hud_event(event, session_id) else {
        return Ok(());
    };
    // Silence is still a tool call: thinking's one-call and report guards apply to it too.
    let event = match event {
        RealtimeEvent::NoopRequested(noop) if recovery.lock().steps.is_some() => {
            RealtimeEvent::FunctionCallRequested(codex_protocol::protocol::RealtimeFunctionCall {
                call_id: noop.call_id,
                item_id: noop.item_id,
                name: codex_voice::REMAIN_SILENT_TOOL_NAME.to_string(),
                arguments: "{}".to_string(),
            })
        }
        RealtimeEvent::FunctionCallRequested(mut call) => {
            let mode = if recovery.lock().steps.is_some() {
                voice_calls::VoiceMode::FastThinking
            } else {
                voice_calls::VoiceMode::FullToolSet
            };
            voice_calls::resolve(&mut call, mode, response_create_queue.running_work.as_ref());
            RealtimeEvent::FunctionCallRequested(call)
        }
        event => event,
    };
    if !output_audio_state.observe(&event) {
        return Ok(());
    }
    if matches!(
        &event,
        RealtimeEvent::OutputTranscriptDelta(_) | RealtimeEvent::AudioOut(_)
    ) {
        response_create_queue.reply_spoke();
        if let Some(steps) = recovery.lock().steps.as_mut() {
            steps.spoke();
        }
    }
    let mut sketch_beat = None;
    let should_stop = match &event {
        RealtimeEvent::AudioOutputStarted(position) => {
            recovery.lock().reply_output(connection, position);
            false
        }
        RealtimeEvent::AudioOut(_) | RealtimeEvent::AudioOutputDone(_) => false,
        RealtimeEvent::InputAudioSpeechStarted(_) | RealtimeEvent::InputAudioSpeechStopped(_) => {
            let mut recovery = recovery.lock();
            // In push to talk the key decides when the user is speaking. The server answers an
            // utterance itself, and a held continuation follows when that response finishes.
            if !recovery.observe(connection, &event) {
                if matches!(event, RealtimeEvent::InputAudioSpeechStarted(_)) {
                    response_create_queue.user_started_speaking();
                } else {
                    response_create_queue.user_speaking = false;
                    response_create_queue.turn_ending = true;
                }
            }
            // Speech sent again is nobody speaking now: clients never see it.
            if recovery.resent_speech(connection) {
                return Ok(());
            }
            false
        }
        RealtimeEvent::InputAudioCommitted { item_id, .. } => {
            response_create_queue.user_item = Some(codex_voice::ItemId(item_id.clone()));
            response_create_queue.turn_ending = false;
            // Always listening, the speech asks for a reply; JT asks for it when the provider
            // does not reply by itself.
            let owed = {
                let mut recovery = recovery.lock();
                let push_to_talk = recovery.observe(connection, &event);
                (!push_to_talk && recovery.steps.is_some())
                    .then(|| recovery.owed_generation())
                    .flatten()
            };
            if let Some(generation) = owed {
                response_create_queue
                    .request_create(
                        voice.as_ref(),
                        RealtimeResponseCreateOrigin::Input(generation),
                        "committed speech",
                    )
                    .await?;
            }
            false
        }
        RealtimeEvent::InputAudioCleared => {
            response_create_queue.turn_ending = false;
            let resolution = recovery.lock().resolve(connection);
            if let Some(resolution) = resolution {
                voice_turn::send_voice_turn_resolution(
                    resolution,
                    voice,
                    events_tx,
                    response_create_queue,
                )
                .await?;
            }
            false
        }
        RealtimeEvent::VoiceTurn(_) => false,
        RealtimeEvent::FunctionCallRequested(call) => {
            // Received in order with a stop, so the call keeps the epoch it arrived in.
            {
                let mut recovery = recovery.lock();
                recovery.tools.call_received(&call.call_id);
                if let Some(steps) = recovery.steps.as_mut() {
                    let admission = steps.admit(&call.name, &call.call_id);
                    recovery
                        .call_admissions
                        .insert(call.call_id.clone(), admission);
                }
            }
            response_create_queue
                .pending_calls
                .insert(call.call_id.clone());
            response_create_queue.calls.insert(call.call_id.clone());
            false
        }
        RealtimeEvent::ResponseCreated(created) => {
            recovery.lock().response_created(connection, created);
            sketch_beat = response_create_queue.begin_beat(created);
            response_create_queue.mark_started();
            false
        }
        RealtimeEvent::ResponseCancelled(_) => {
            response_create_queue
                .mark_finished(voice.as_ref(), "deferred")
                .await?;
            false
        }
        RealtimeEvent::ResponseDone(response) => {
            if response.status == codex_protocol::protocol::RealtimeResponseStatus::Completed {
                response_create_queue.reply_completed();
            }
            let has_audio = output_audio_state.has_audio(response.response_id.as_deref());
            let (told, unheard) = {
                let mut recovery = recovery.lock();
                (
                    recovery.told_news_done(connection, response, has_audio),
                    recovery.response_done(connection, response, has_audio),
                )
            };
            crate::executor_notices::news_heard(&told);
            crate::executor_notices::news_unheard(&unheard);
            // A finished response can still be playing, so its audio state is kept.
            response_create_queue
                .mark_finished(voice.as_ref(), "deferred")
                .await?;
            false
        }
        RealtimeEvent::NoopRequested(noop) => {
            if let Err(err) = voice
                .submit_tool_result(silence_result(noop.call_id.clone(), origin))
                .await
            {
                warn!("failed to send the silence call's result: {err}");
                return Err(err.into());
            }
            false
        }
        RealtimeEvent::Error(_)
        | RealtimeEvent::PermanentError(_)
        | RealtimeEvent::PlaybackError(_)
        | RealtimeEvent::IdleEnded(_) => true,
        RealtimeEvent::SessionUpdated { .. } => {
            info!("realtime session updated");
            false
        }
        RealtimeEvent::InputTranscriptDelta(_)
        | RealtimeEvent::InputTranscriptDone(_)
        | RealtimeEvent::OutputTranscriptDelta(_)
        | RealtimeEvent::OutputTranscriptDone(_)
        | RealtimeEvent::ConversationItemAdded { .. }
        | RealtimeEvent::InputTranscriptFailed { .. }
        | RealtimeEvent::SketchBeat(_)
        | RealtimeEvent::ConversationItemDone { .. }
        | RealtimeEvent::HistoryItemStarted(_)
        | RealtimeEvent::HistoryTranscriptDelta { .. }
        | RealtimeEvent::HistoryItemCompleted(_) => false,
    };

    let ended = should_stop.then(|| log_voice_end(&event, api_key));
    if events_tx.send(event).await.is_err() {
        anyhow::bail!("realtime output event channel closed");
    }
    // Before any of the reply's audio, so a client knows what to draw as it plays.
    if let Some(beat) = sketch_beat
        && events_tx
            .send(RealtimeEvent::SketchBeat(beat))
            .await
            .is_err()
    {
        anyhow::bail!("realtime output event channel closed");
    }
    if let Some(ended) = ended {
        anyhow::bail!(ended);
    }
    Ok(())
}

/// Logs why the provider's event ends the connection, in the provider's words without its key
/// or control characters, and returns how the input task reports the end.
fn log_voice_end(event: &RealtimeEvent, api_key: &str) -> &'static str {
    match event {
        RealtimeEvent::IdleEnded(message) => {
            let message = codex_voice::sanitized_provider_text(message, Some(api_key));
            warn!("the voice provider ended the session for idleness: {message}");
            "the voice provider ended the session for idleness"
        }
        RealtimeEvent::Error(message)
        | RealtimeEvent::PermanentError(message)
        | RealtimeEvent::PlaybackError(message) => {
            let message = codex_voice::sanitized_provider_text(message, Some(api_key));
            error!("realtime stream error event received: {message}");
            "realtime stream error event received"
        }
        _ => "realtime stream ended",
    }
}

/// The empty result that answers a silence call, with no reply.
fn silence_result(call_id: String, origin: &EntryOrigin) -> codex_voice::VoiceToolResult {
    codex_voice::VoiceToolResult {
        entry: ConversationEntry {
            id: Some(format!("jtsilence_{call_id}")),
            origin: origin.clone(),
            metadata: None,
            harness: None,
            body: EntryBody::ToolResult(codex_history::entry::ToolResultEntry {
                kind: codex_history::entry::ToolKind::Function,
                call_id: Some(call_id),
                name: None,
                namespace: None,
                output: codex_history::entry::ToolOutput::Text(String::new()),
                success: None,
            }),
        },
        reply: codex_voice::ToolReply::None,
    }
}

/// The adapter's frame for one the shell captured.
fn audio_frame(frame: RealtimeAudioFrame) -> AudioFrame {
    AudioFrame {
        data: frame.data,
        sample_rate: frame.sample_rate,
        channels: frame.num_channels,
        samples_per_channel: frame.samples_per_channel,
    }
}

async fn handle_user_audio_input(
    input: Result<RealtimeAudioInput, RecvError>,
    voice: &Arc<dyn VoiceSession>,
    events_tx: &Sender<RealtimeEvent>,
    response_create_queue: &mut RealtimeResponseCreateQueue,
    replayed: &std::collections::HashSet<String>,
) -> anyhow::Result<()> {
    match input.context("user audio input channel closed")? {
        RealtimeAudioInput::Frame(frame) => voice
            .push_audio(audio_frame(frame))
            .await
            .map_err(anyhow::Error::from),
        RealtimeAudioInput::VoiceTurn(wire) => {
            voice_turn::send_voice_turn_wire(wire, voice, events_tx, response_create_queue).await
        }
        RealtimeAudioInput::Notes(notes) => {
            voice.append_context(notes.clone()).await?;
            response_create_queue
                .recovery
                .lock()
                .results_delivered(notes);
            Ok(())
        }
        RealtimeAudioInput::ToolResult(result) => {
            handle_speech_output(
                Ok(RealtimeSpeech::CapabilityOutput(result)),
                voice.as_ref(),
                response_create_queue,
                replayed,
            )
            .await
        }
    }
}

async fn send_conversation_error(
    sess: &Arc<Session>,
    sub_id: String,
    message: String,
    codex_error_info: CodexErrorInfo,
) {
    sess.send_event_raw(Event {
        id: sub_id,
        msg: EventMsg::Error(ErrorEvent {
            misalignment: None,
            message,
            codex_error_info: Some(codex_error_info),
        }),
    })
    .await;
}

async fn end_realtime_conversation(
    sess: &Arc<Session>,
    sub_id: String,
    end: RealtimeConversationEnd,
) {
    let realtime_session_id = sess.conversation.session_id().await;
    let _ = sess.conversation.shutdown().await;
    send_realtime_conversation_closed(sess, sub_id, end, realtime_session_id).await;
}

async fn send_realtime_conversation_closed(
    sess: &Arc<Session>,
    sub_id: String,
    end: RealtimeConversationEnd,
    realtime_session_id: Option<String>,
) {
    let reason = match end {
        RealtimeConversationEnd::Requested => Some("requested".to_string()),
        RealtimeConversationEnd::TransportClosed => Some("transport_closed".to_string()),
        RealtimeConversationEnd::Error => Some("error".to_string()),
    };

    sess.send_event_raw(Event {
        id: sub_id,
        msg: EventMsg::RealtimeConversationClosed(RealtimeConversationClosedEvent {
            realtime_session_id,
            reason,
        }),
    })
    .await;
    sess.sync_realtime_context().await;
}

#[cfg(test)]
#[path = "realtime_conversation_tests.rs"]
mod tests;
