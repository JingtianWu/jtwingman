//! The Qwen-Omni-Realtime voice adapter: JT's voice contract over Qwen's realtime websocket.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use codex_history::entry::ContextEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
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
use codex_voice::ReplyId;
use codex_voice::ReplyRequest;
use codex_voice::ReplyStatus;
use codex_voice::RequestId;
use codex_voice::SessionMode;
use codex_voice::SessionUpdate;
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
use http::HeaderValue;
use http::header::AUTHORIZATION;
use serde_json::Value;
use serde_json::json;
use url::Url;

use super::keepalive::REALTIME_KEEPALIVE;
use super::maintenance::RefusalTracking;
use super::methods::RealtimeFrame;
use super::methods::RealtimeWebsocketFrames;
use super::methods::RealtimeWebsocketWriter;
use super::methods::open_realtime_websocket;
use super::qwen_events::QWEN_OUTPUT_SAMPLE_RATE;
use super::qwen_events::QwenEvents;
use super::qwen_readout::Readout;
use super::qwen_readout::validate_text;
use super::qwen_visual::Visual;
use super::qwen_visual::describe_data_url;
use super::voice_items::item_id;
use super::voice_items::wire_call_id;
use crate::error::ApiError;

const ADAPTER_ID: &str = "qwen-realtime";
/// The default model.
pub const QWEN_DEFAULT_REALTIME_MODEL: &str = "qwen3.8-omni-flash-realtime";
/// The realtime models offered for choosing: the families whose voices are known.
pub const QWEN_REALTIME_MODELS: [&str; 5] = [
    QWEN_DEFAULT_REALTIME_MODEL,
    "qwen3.5-omni-plus-realtime",
    "qwen3.5-omni-flash-realtime",
    "qwen3-omni-flash-realtime",
    "qwen-omni-turbo-realtime",
];
/// The realtime endpoints of Qwen's two regions.
const CHINA_ENDPOINT: &str = "wss://dashscope.aliyuncs.com/api-ws/v1/realtime";
const INTERNATIONAL_ENDPOINT: &str = "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime";
const REALTIME_PATH: &str = "/api-ws/v1/realtime";
/// Qwen hears 16 kHz mono PCM16.
const INPUT_SAMPLE_RATE: u32 = 16_000;
/// Qwen refuses to commit an empty buffer; JT commits nothing under 100 ms.
const MIN_COMMIT_SAMPLES: u64 = INPUT_SAMPLE_RATE as u64 / 10;
const TRANSCRIPTION_MODEL: &str = "qwen3-asr-flash-realtime";
/// Qwen 3.8's total input limit, in tokens.
const QWEN_38_INPUT_TOKEN_LIMIT: u64 = 196_608;
/// Context JT adds that is not the user's words, marked as such.
const BACKEND_TEXT_PREFIX: &str = "[BACKEND] ";

fn pcm(sample_rate_hz: u32) -> AudioFormat {
    AudioFormat {
        encoding: AudioEncoding::Pcm16,
        sample_rate_hz,
        channels: 1,
    }
}

fn capabilities() -> VoiceCapabilities {
    VoiceCapabilities {
        message_truncation: false,
        turn_detection: true,
        can_disable_turn_detection: true,
        user_transcription: true,
        auto_tool_reply_generation: false,
        audio_output: true,
        manual_function_calls: true,
        supports_overlapping_speech: false,
        // Items can be added, never removed or placed before others.
        context_editing: ContextEditing::Append,
        mutable_instructions: true,
        mutable_tools: true,
        per_response_tool_choice: false,
        // Through a readout session of its own (`qwen_readout`).
        supports_say: true,
        max_say_chars: Some(16_000),
        // JT's 24 kHz audio is resampled to what Qwen hears.
        input_audio_formats: vec![pcm(INPUT_SAMPLE_RATE), pcm(24_000)],
        output_audio_formats: vec![pcm(QWEN_OUTPUT_SAMPLE_RATE)],
        handles_input_audio_barge_in: true,
        supports_tool_calls: true,
        image_input: false,
        // Through a visual session of its own (`qwen_visual`).
        supports_image_description: true,
        supports_video_frames: false,
        supports_session_resumption: false,
        provider_native_delegation: false,
    }
}

/// Qwen's preset voices for `model`, its default first (from Qwen's voice list).
pub fn qwen_voice_names(model: &str) -> Vec<String> {
    const OMNI_38: &[&str] = &[
        "Tina",
        "Cindy",
        "Liora Mira",
        "Raymond",
        "Zane",
        "Katerina",
        "Ryan",
        "Mia",
        "Cici",
        "Theo Calm",
        "Serena",
        "Maia",
        "Evan",
        "Qiao",
        "Momo",
        "Wil",
        "Angel",
        "Li Cassian",
        "Joyner",
        "Gold",
        "Jennifer",
        "Aiden",
        "Mione",
        "Sunny",
        "Dylan",
        "Eric",
        "Peter",
        "Joseph Chen",
        "Marcus",
        "Li",
        "Rocky",
        "Kiki",
        "Sohee",
        "Eliška",
        "Alek",
        "Arda",
        "Dolce",
        "Lenn",
        "Ono Anna",
        "Sonrisa",
        "Bodega",
        "Andre",
        "Radio Gol",
        "Rizky",
        "Roya",
        "Hana",
        "Jakub",
        "Griet",
        "Marina",
        "Siiri",
        "Ingrid",
        "Sigga",
        "Bea",
        "Chloe",
        "Emilien",
        "longanlingxin",
    ];
    const OMNI_35: &[&str] = &[
        "Tina",
        "Cindy",
        "Liora Mira",
        "Sunnybobi",
        "Raymond",
        "Ethan",
        "Theo Calm",
        "Serena",
        "Harvey",
        "Maia",
        "Evan",
        "Qiao",
        "Momo",
        "Wil",
        "Angel",
        "Li Cassian",
        "Mia",
        "Joyner",
        "Gold",
        "Katerina",
        "Ryan",
        "Jennifer",
        "Aiden",
        "Mione",
        "Sunny",
        "Dylan",
        "Eric",
        "Peter",
        "Joseph Chen",
        "Marcus",
        "Li",
        "Rocky",
        "Sohee",
        "Lenn",
        "Ono Anna",
        "Sonrisa",
        "Bodega",
        "Emilien",
        "Andre",
        "Radio Gol",
        "Alek",
        "Rizky",
        "Roya",
        "Arda",
        "Hana",
        "Dolce",
        "Jakub",
        "Griet",
        "Eliska",
        "Marina",
        "Siiri",
        "Ingrid",
        "Sigga",
        "Bea",
        "Chloe",
        "Cherry",
        "Chelsie",
        "Kiki",
    ];
    const OMNI_3: &[&str] = &[
        "Cherry",
        "Serena",
        "Ethan",
        "Chelsie",
        "Momo",
        "Vivian",
        "Moon",
        "Maia",
        "Kai",
        "Nofish",
        "Bella",
        "Jennifer",
        "Ryan",
        "Katerina",
        "Aiden",
        "Eldric Sage",
        "Mia",
        "Mochi",
        "Bellona",
        "Vincent",
        "Bunny",
        "Neil",
        "Elias",
        "Arthur",
        "Nini",
        "Ebona",
        "Seren",
        "Pip",
        "Stella",
        "Bodega",
        "Sonrisa",
        "Alek",
        "Dolce",
        "Sohee",
        "Ono Anna",
        "Lenn",
        "Emilien",
        "Andre",
        "Radio Gol",
        "Jada",
        "Dylan",
        "Li",
        "Marcus",
        "Roy",
        "Peter",
        "Sunny",
        "Eric",
        "Rocky",
        "Kiki",
    ];
    const OMNI_3_ORIGINAL: &[&str] = &[
        "Cherry", "Ethan", "Nofish", "Jennifer", "Ryan", "Katerina", "Elias", "Jada", "Dylan",
        "Sunny", "Li", "Marcus", "Roy", "Peter", "Rocky", "Kiki", "Eric",
    ];
    const OMNI_TURBO: &[&str] = &["Chelsie", "Cherry", "Serena", "Ethan"];
    let dated = |prefix: &str| {
        model == prefix
            || model.strip_prefix(prefix).is_some_and(|date| {
                date.len() == 11
                    && date.starts_with('-')
                    && date[1..]
                        .chars()
                        .enumerate()
                        .all(|(index, c)| matches!(index, 4 | 7) == (c == '-'))
            })
    };
    let presets: &[&str] = if dated("qwen3.8-omni-flash-realtime") {
        OMNI_38
    } else if dated("qwen3.5-omni-plus-realtime") || dated("qwen3.5-omni-flash-realtime") {
        OMNI_35
    } else if model == "qwen3-omni-flash-realtime"
        || model == "qwen3-omni-flash-realtime-2025-09-15"
    {
        OMNI_3_ORIGINAL
    } else if model == "qwen3-omni-flash-realtime-2025-12-01" {
        OMNI_3
    } else if dated("qwen-omni-turbo-realtime") {
        OMNI_TURBO
    } else {
        // An unknown deployment keeps the fallback voice.
        &["Tina"]
    };
    presets.iter().map(ToString::to_string).collect()
}

/// The realtime endpoint of the region a Qwen key's endpoint is in: the international one
/// unless the key is for a mainland China endpoint.
pub fn qwen_realtime_endpoint(key_base_url: Option<&str>) -> String {
    let host = key_base_url
        .and_then(|url| Url::parse(url).ok())
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
    if let Some(host) = &host
        && (host.ends_with(".cn-beijing.maas.aliyuncs.com")
            || host.ends_with(".ap-southeast-1.maas.aliyuncs.com"))
        && !host.starts_with("token-plan.")
    {
        return format!("wss://{host}{REALTIME_PATH}");
    }
    match host.as_deref() {
        Some(host)
            if host.ends_with(".aliyuncs.com")
                && !(host.contains("-intl.") || host.contains("ap-southeast-1")) =>
        {
            CHINA_ENDPOINT.to_string()
        }
        _ => INTERNATIONAL_ENDPOINT.to_string(),
    }
}

/// The websocket URL of `endpoint` for `model`.
fn realtime_url(endpoint: &str, model: &str) -> Result<Url, VoiceError> {
    let configuration = |message: String| VoiceError::new(VoiceErrorClass::Configuration, message);
    let mut url = Url::parse(endpoint)
        .map_err(|err| configuration(format!("invalid Qwen realtime endpoint: {err}")))?;
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        scheme => {
            return Err(configuration(format!(
                "unsupported endpoint scheme `{scheme}`"
            )));
        }
    };
    let _ = url.set_scheme(scheme);
    let path = url.path().trim_end_matches('/').to_string();
    if path.ends_with(REALTIME_PATH) {
        url.set_path(&path);
    } else {
        url.set_path(&format!("{path}{REALTIME_PATH}"));
    }
    let query: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "model")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(query)
        .append_pair("model", model);
    Ok(url)
}

/// Qwen-Omni-Realtime in one region, for one model.
pub struct QwenRealtimeVoice {
    endpoint: String,
    model: String,
    capabilities: VoiceCapabilities,
    voices: Vec<String>,
}

impl QwenRealtimeVoice {
    /// The adapter for `model` (Qwen's default when absent) at `endpoint`.
    pub fn new(endpoint: &str, model: Option<&str>) -> Self {
        let model = model.unwrap_or(QWEN_DEFAULT_REALTIME_MODEL).to_string();
        Self {
            endpoint: endpoint.to_string(),
            voices: qwen_voice_names(&model),
            model,
            capabilities: capabilities(),
        }
    }

    async fn connect_session(
        &self,
        connection: VoiceConnection,
        config: VoiceSessionConfig,
        context: Vec<ConversationEntry>,
    ) -> Result<Arc<dyn VoiceSession>, VoiceError> {
        if config.mode == SessionMode::Transcription {
            return Err(VoiceError::new(
                VoiceErrorClass::Configuration,
                "Qwen's realtime models have no transcription-only session",
            ));
        }
        let model = config.model.clone().unwrap_or_else(|| self.model.clone());
        let voices = qwen_voice_names(&model);
        if !voices.contains(&config.voice) {
            return Err(VoiceError::new(
                VoiceErrorClass::Configuration,
                format!(
                    "voice `{}` is not supported; supported voices: {}",
                    config.voice,
                    voices.join(", ")
                ),
            ));
        }
        let url = realtime_url(
            connection.base_url.as_deref().unwrap_or(&self.endpoint),
            &model,
        )?;
        // Qwen takes only its key: the connection's other headers name JT's session and thread
        // for OpenAI's service, and are no business of Alibaba's.
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            header_value(&format!("Bearer {}", connection.api_key))?,
        );
        let readout = Readout {
            url: url.clone(),
            headers: headers.clone(),
            model: model.clone(),
            voice: config.voice.clone(),
        };
        let visual = Visual {
            url: url.clone(),
            headers: headers.clone(),
        };
        let (writer, frames) = open_realtime_websocket(&url, headers, REALTIME_KEEPALIVE)
            .await
            .map_err(classify_api_error)?;
        let text_output = config.output == OutputModality::Text;
        let state = Arc::new(Mutex::new(SessionState {
            translation: QwenEvents::new(text_output),
            refused: config.refused.clone(),
            ..SessionState::default()
        }));
        let (sender, events) = async_channel::unbounded();
        tokio::spawn(read_events(
            frames,
            Arc::clone(&state),
            Arc::clone(&writer.maintenance),
            sender.clone(),
        ));
        let session = Arc::new(QwenVoiceSession {
            writer,
            events,
            capabilities: self.capabilities.clone(),
            state,
            text_output,
            context_lock: tokio::sync::Mutex::new(Vec::new()),
            model: model.clone(),
            sender,
            readout,
            visual,
        });
        session
            .send(session_update(&config, &model, text_output))
            .await?;
        session.append_entries(&context).await?;
        Ok(session)
    }
}

impl VoiceAdapter for QwenRealtimeVoice {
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

/// The session's settings; Qwen 3.8 takes the voice under its audio output.
fn session_update(config: &VoiceSessionConfig, model: &str, text_output: bool) -> Value {
    let modalities = if text_output {
        json!(["text"])
    } else {
        json!(["text", "audio"])
    };
    let voice_under_output = model.starts_with("qwen3.8-omni-flash-realtime");
    let mut output = json!({"format": {"type": "pcm", "sample_rate": QWEN_OUTPUT_SAMPLE_RATE}});
    let mut session = json!({
        "modalities": modalities,
        "smooth_output": false,
        "audio": {
            "input": {"format": {"type": "pcm", "sample_rate": INPUT_SAMPLE_RATE}},
        },
        "input_audio_transcription": {"model": TRANSCRIPTION_MODEL},
        "instructions": config.instructions,
        "turn_detection": turn_detection_json(config.turn_detection, model),
        "tools": config.tools.iter().map(tool_definition).collect::<Vec<_>>(),
        "tool_choice": "auto",
    });
    if voice_under_output {
        output["voice"] = json!(config.voice);
    } else {
        session["voice"] = json!(config.voice);
    }
    session["audio"]["output"] = output;
    json!({"type": "session.update", "session": session})
}

/// A function tool in Qwen's tool shape.
fn tool_definition(tool: &FunctionTool) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        },
    })
}

/// JT's turn detection as Qwen's semantic detection.
fn turn_detection_json(turn_detection: TurnDetection, model: &str) -> Value {
    match turn_detection {
        TurnDetection::Provider {
            replies,
            interrupts,
            silence_ms,
        } => {
            let semantic = model.starts_with("qwen3.8-") || model.starts_with("qwen3.5-");
            let mut detection = json!({
                "type": if semantic { "semantic_vad" } else { "server_vad" },
                "create_response": replies,
                "interrupt_response": interrupts,
            });
            if !semantic {
                detection["silence_duration_ms"] = json!(silence_ms);
            }
            detection
        }
        TurnDetection::Off => Value::Null,
    }
}

fn header_value(value: &str) -> Result<HeaderValue, VoiceError> {
    HeaderValue::from_str(value)
        .map_err(|err| VoiceError::new(VoiceErrorClass::Configuration, err.to_string()))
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

/// Linear resampling of a continuous mono stream, keeping its position across frames.
#[derive(Default)]
struct Resampler {
    /// The rate the stream arrives at; a new rate restarts the resampling.
    from: u32,
    /// The next output sample's position, in input samples after `last`.
    position: f64,
    last: Option<i16>,
}

impl Resampler {
    fn process(&mut self, from: u32, input: &[i16]) -> Vec<i16> {
        if from == INPUT_SAMPLE_RATE {
            return input.to_vec();
        }
        if from != self.from {
            *self = Self {
                from,
                ..Self::default()
            };
        }
        let samples: Vec<i16> = self.last.into_iter().chain(input.iter().copied()).collect();
        let Some(&last) = samples.last() else {
            return Vec::new();
        };
        let step = f64::from(from) / f64::from(INPUT_SAMPLE_RATE);
        let end = (samples.len() - 1) as f64;
        let mut output = Vec::new();
        let mut position = self.position;
        while position <= end {
            let index = position.floor() as usize;
            let fraction = position - index as f64;
            let next = samples.get(index + 1).copied().unwrap_or(samples[index]);
            let value = f64::from(samples[index])
                + (f64::from(next) - f64::from(samples[index])) * fraction;
            output.push(value.round() as i16);
            position += step;
        }
        self.position = position - end;
        self.last = Some(last);
        output
    }
}

/// A frame's samples, mixed to mono.
fn frame_samples(frame: &AudioFrame) -> Result<Vec<i16>, VoiceError> {
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &frame.data)
        .map_err(|err| VoiceError::new(VoiceErrorClass::Configuration, err.to_string()))?;
    let channels = usize::from(frame.channels.max(1));
    let samples: Vec<i16> = bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    Ok(samples
        .chunks(channels)
        .map(|frame| {
            let sum: i32 = frame.iter().map(|sample| i32::from(*sample)).sum();
            (sum / frame.len() as i32) as i16
        })
        .collect())
}

#[derive(Default)]
struct SessionState {
    translation: QwenEvents,
    /// The provider's copy of the conversation, in order.
    remote: Vec<String>,
    /// Items JT sent and Qwen has not yet echoed, by their text: Qwen may give an item an id of its
    /// own.
    sent: Vec<(Value, String)>,
    /// The text represented by each acknowledged local entry.
    created: HashMap<String, String>,
    /// Ids Qwen gave items JT sent, with JT's.
    aliases: HashMap<String, String>,
    /// Audio sent since the last commit or clear, in samples Qwen heard.
    uncommitted_samples: u64,
    resampler: Resampler,
    /// The readout in progress: its reply and its task.
    speaking: Option<(String, tokio::task::AbortHandle)>,
    /// Readouts released and not yet heard to their end, with what they said.
    unheard: HashMap<String, String>,
    readouts: u64,
    user_speaking: bool,
    /// The conversation's items the provider refused for good; none is sent again.
    refused: codex_voice::RefusedItems,
    /// The call ids Qwen's model gave its calls on this connection: only their results go as
    /// function outputs.
    issued: HashSet<String>,
}

impl SessionState {
    fn abort_readout(&mut self) -> Option<String> {
        self.speaking.take().map(|(reply, task)| {
            task.abort();
            reply
        })
    }
}

type SharedState = Arc<Mutex<SessionState>>;

fn lock(state: &SharedState) -> std::sync::MutexGuard<'_, SessionState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads the connection's frames until it ends, translating each before JT sees it.
async fn read_events(
    frames: RealtimeWebsocketFrames,
    state: SharedState,
    maintenance: Arc<super::maintenance::Maintenance>,
    sender: async_channel::Sender<Result<VoiceEvent, VoiceError>>,
) {
    'read: loop {
        let events = match frames.next_frame().await {
            Ok(Some(RealtimeFrame::Text(text))) => {
                let Ok(mut message) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let mut state = lock(&state);
                state.observe(&mut message);
                match message["type"].as_str() {
                    Some("input_audio_buffer.speech_started") => state.user_speaking = true,
                    Some("input_audio_buffer.speech_stopped") => state.user_speaking = false,
                    _ => {}
                }
                if matches!(
                    message["type"].as_str(),
                    Some("input_audio_buffer.speech_started" | "response.created")
                ) && let Some(reply) = state.abort_readout()
                {
                    let _ = sender.try_send(Ok(VoiceEvent::ReplyDone {
                        reply: Some(ReplyId(reply)),
                        status: ReplyStatus::Cancelled,
                        awaits_tool_result: false,
                        usage: None,
                    }));
                }
                let completed = message["type"] != "conversation.item.created"
                    || message["item"]["status"] == "completed";
                if completed && maintenance.receive(&message) && message["type"] == "error" {
                    continue;
                }
                let events = state.translation.translate(&message);
                for event in &events {
                    if let VoiceEvent::ToolCall { call_id, .. }
                    | VoiceEvent::Silence { call_id, .. } = event
                    {
                        state.issued.insert(call_id.clone());
                    }
                }
                events.into_iter().map(Ok).collect()
            }
            Ok(Some(RealtimeFrame::Binary)) => vec![Ok(VoiceEvent::Error(VoiceError::transient(
                "unexpected binary realtime websocket event",
            )))],
            Ok(None) => {
                // The provider's close may say why it ended the session.
                let closed = frames
                    .close_reason()
                    .and_then(|reason| lock(&state).translation.closed(&reason));
                if let Some(event) = closed {
                    let _ = sender.send(Ok(event)).await;
                }
                break;
            }
            Err(err) => vec![Err(classify_api_error(err))],
        };
        for event in events {
            let failed = event.is_err();
            if sender.send(event).await.is_err() || failed {
                break 'read;
            }
        }
    }
    let mut state = lock(&state);
    state.abort_readout();
    sender.close();
}

struct QwenVoiceSession {
    writer: RealtimeWebsocketWriter,
    events: async_channel::Receiver<Result<VoiceEvent, VoiceError>>,
    capabilities: VoiceCapabilities,
    state: SharedState,
    text_output: bool,
    model: String,
    /// Serializes context operations and retains unacknowledged requests across retries.
    context_lock:
        tokio::sync::Mutex<Vec<(String, super::maintenance::RealtimeConversationRequest)>>,
    /// Where JT's events go, for the replies a readout session speaks.
    sender: async_channel::Sender<Result<VoiceEvent, VoiceError>>,
    readout: Readout,
    /// Where images are described: the session's own endpoint, model and key.
    visual: Visual,
}

impl Drop for QwenVoiceSession {
    fn drop(&mut self) {
        self.state().abort_readout();
        self.sender.close();
    }
}

impl QwenVoiceSession {
    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        lock(&self.state)
    }

    async fn send(&self, payload: Value) -> Result<(), VoiceError> {
        self.writer
            .send_payload(payload.to_string())
            .await
            .map_err(classify_api_error)
    }

    async fn next(&self) -> Result<Option<VoiceEvent>, VoiceError> {
        match self.events.recv().await {
            Ok(event) => event.map(Some),
            Err(_) => Ok(None),
        }
    }
}

impl VoiceSession for QwenVoiceSession {
    fn capabilities(&self) -> &VoiceCapabilities {
        &self.capabilities
    }

    fn update_session(&self, update: SessionUpdate) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let mut session = json!({});
            if let Some(instructions) = update.instructions {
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
            "session": {"turn_detection": turn_detection_json(turn_detection, &self.model)},
        })))
    }

    fn update_context(&self, context: Vec<ContextItem>) -> VoiceFuture<'_, ContextUpdate> {
        Box::pin(self.sync_context(ContextChange::Replace(context)))
    }

    fn edit_context(&self, mut edit: ContextEdit) -> VoiceFuture<'_, ContextUpdate> {
        Box::pin(async move {
            // Qwen adds items only after its last one, so nothing can go before an item.
            let refused: Vec<ItemId> = edit
                .insert_before
                .take()
                .map(|(_, entries)| {
                    entries
                        .iter()
                        .flat_map(|entry| self.item_ids(entry))
                        .collect()
                })
                .unwrap_or_default();
            let mut outcome = self.sync_context(ContextChange::Edit(edit)).await?;
            for id in refused {
                if !outcome.rejected.contains(&id) {
                    outcome.rejected.push(id);
                }
            }
            Ok(outcome)
        })
    }

    fn append_context(&self, entries: Vec<ConversationEntry>) -> VoiceFuture<'_, ()> {
        Box::pin(async move { self.append_and_wait(&entries).await })
    }

    fn context_items(&self) -> Vec<ItemId> {
        self.state().remote.iter().cloned().map(ItemId).collect()
    }

    fn item_ids(&self, entry: &ConversationEntry) -> Vec<ItemId> {
        if let Some(id) = &entry.id
            && self.state().remote.contains(id)
        {
            return vec![ItemId(id.clone())];
        }
        entry_text(entry)
            .map(|_| ItemId(entry_item_id(entry)))
            .into_iter()
            .collect()
    }

    /// Only a result of a call Qwen's model made goes as a result; any other is a labelled
    /// message, which names no call.
    fn result_call_id(&self, entry: &ConversationEntry) -> Option<String> {
        let EntryBody::ToolResult(result) = &entry.body else {
            return None;
        };
        result
            .call_id
            .as_deref()
            .filter(|call_id| self.state().issued.contains(*call_id))
            .map(wire_call_id)
    }

    /// Qwen keeps no transcript JT can fetch; JT has the one the events carried.
    fn item_transcript(&self, _item: ItemId) -> VoiceFuture<'_, Option<ItemTranscript>> {
        Box::pin(async { Ok(None) })
    }

    fn push_audio(&self, frame: AudioFrame) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let samples = frame_samples(&frame)?;
            let resampled = {
                let mut state = self.state();
                let resampled = state.resampler.process(frame.sample_rate, &samples);
                state.uncommitted_samples += resampled.len() as u64;
                resampled
            };
            if resampled.is_empty() {
                return Ok(());
            }
            let bytes: Vec<u8> = resampled
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            let audio = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
            self.send(json!({"type": "input_audio_buffer.append", "audio": audio}))
                .await
        })
    }

    fn push_video(&self, _image_url: String) -> VoiceFuture<'_, ()> {
        Box::pin(async {
            Err(VoiceError::new(
                VoiceErrorClass::Configuration,
                "Qwen voice takes no video frames from JT",
            ))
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

    /// Qwen's reply request has no instructions or tool choice of its own, and no tag to echo: the
    /// next reply that starts answers it.
    fn generate_reply(&self, request: ReplyRequest) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            if request.instructions.is_some()
                || request.tool_choice.is_some()
                || request.tools.is_some()
                || request.parallel_tool_calls.is_some()
            {
                return Err(VoiceError::new(
                    VoiceErrorClass::Configuration,
                    "Qwen takes no instructions or tool choice for one reply",
                ));
            }
            let event_id = uuid::Uuid::new_v4().to_string();
            self.state()
                .translation
                .pending_requests
                .push_back((event_id.clone(), request.id.clone()));
            let modalities = if self.text_output {
                json!(["text"])
            } else {
                json!(["text", "audio"])
            };
            let sent = self
                .send(json!({"event_id": event_id, "type": "response.create", "response": {"modalities": modalities}}))
                .await;
            if sent.is_err() {
                self.state()
                    .translation
                    .pending_requests
                    .retain(|(id, _)| *id != event_id);
            }
            sent
        })
    }

    /// A readout in progress is dropped before any of it is heard; otherwise Qwen's reply stops.
    fn interrupt(&self) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut state = self.state();
                if let Some(reply) = state.abort_readout() {
                    let _ = self.sender.try_send(Ok(VoiceEvent::ReplyDone {
                        reply: Some(ReplyId(reply)),
                        status: ReplyStatus::Cancelled,
                        awaits_tool_result: false,
                        usage: None,
                    }));
                    return Ok(());
                }
            }
            self.send(json!({"type": "response.cancel"})).await
        })
    }

    /// Qwen cannot cut a reply to what was heard; its copy keeps the whole reply.
    fn truncate(&self, position: AudioPosition, _audio_end_ms: u64) -> VoiceFuture<'_, ()> {
        // A readout cut short is not reported to the voice model as delivered.
        self.state().unheard.remove(&position.reply.0);
        Box::pin(async { Ok(()) })
    }

    /// A readout heard to its end is reported to the voice model with what it said.
    fn playback_finished(&self, position: AudioPosition) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let Some(spoken_text) = self.state().unheard.remove(&position.reply.0) else {
                return Ok(());
            };
            let refused = self.state().refused.clone();
            add_note(
                &self.writer,
                refused,
                format!(
                    "{BACKEND_TEXT_PREFIX}[RESULT_DELIVERY] {}",
                    json!({"kind": "task_result", "status": "played", "spoken_text": spoken_text})
                ),
            )
            .await;
            Ok(())
        })
    }

    /// Reads the words in an isolated session and correlates its output to this request.
    fn say(&self, text: String, request: RequestId) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.state();
            validate_text(&text)?;
            if self.sender.is_closed()
                || state.speaking.is_some()
                || state.user_speaking
                || state.translation.active_reply.is_some()
                || !state.translation.pending_requests.is_empty()
            {
                return Err(VoiceError::transient("Qwen voice is closed or busy"));
            }
            state.readouts += 1;
            let reply = format!("jtsay_{}", state.readouts);
            self.sender
                .try_send(Ok(VoiceEvent::ReplyStarted {
                    reply: ReplyId(reply.clone()),
                    request: Some(request),
                }))
                .map_err(|_| VoiceError::transient("Qwen voice is closed"))?;
            let task = tokio::spawn(speak(
                self.readout.clone(),
                text,
                reply.clone(),
                Arc::clone(&self.state),
                self.writer.clone(),
                self.sender.clone(),
            ));
            state.speaking = Some((reply, task.abort_handle()));
            Ok(())
        })
    }

    /// Describes the image in a visual session of its own, leaving this conversation as it is.
    fn describe_image(&self, image_url: String, question: String) -> VoiceFuture<'_, String> {
        Box::pin(async move { describe_data_url(&self.visual, &image_url, &question).await })
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "context mutations are serialized and retain their pending acknowledgements"
    )]
    fn submit_tool_result(&self, result: VoiceToolResult) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            let EntryBody::ToolResult(tool_result) = &result.entry.body else {
                return self
                    .append_entries(std::slice::from_ref(&result.entry))
                    .await;
            };
            // A result for a call Qwen's model did not make goes as a labelled message.
            let Some(call_id) = tool_result
                .call_id
                .as_deref()
                .filter(|id| self.state().issued.contains(*id))
            else {
                return self
                    .append_entries(std::slice::from_ref(&result.entry))
                    .await;
            };
            let output = tool_output_text(&tool_result.output).unwrap_or_default();
            let mut requests = self.context_lock.lock().await;
            self.append_item(
                json!({"id": entry_item_id(&result.entry), "type": "function_call_output", "call_id": wire_call_id(call_id), "output": output}),
                entry_text(&result.entry).unwrap_or_default(),
                &mut requests,
            ).await
        })
    }

    /// Qwen 3.8's input limit: other models keep the provider's own truncation.
    fn input_token_limit(&self) -> Option<u64> {
        self.model
            .starts_with("qwen3.8-omni-flash-realtime")
            .then_some(QWEN_38_INPUT_TOKEN_LIMIT)
    }

    fn next_event(&self) -> VoiceFuture<'_, Option<VoiceEvent>> {
        Box::pin(self.next())
    }

    fn close(&self) -> VoiceFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut state = self.state();
                state.abort_readout();
                self.sender.close();
            }
            self.writer.close().await.map_err(classify_api_error)
        })
    }
}

/// Adds `text` to Qwen's conversation as a note from JT: best-effort history, tracked like every
/// item JT adds, so Qwen refusing it is logged and dropped and never ends voice.
pub(super) async fn add_note(
    writer: &RealtimeWebsocketWriter,
    refused: codex_voice::RefusedItems,
    text: String,
) {
    let item = json!({
        "id": item_id(&format!("note:{}", uuid::Uuid::new_v4().simple()), 0),
        "type": "message", "role": "user",
        "content": [{"type": "input_text", "text": text}],
    });
    match writer
        .start_conversation_maintenance(
            json!({"type": "conversation.item.create", "item": item}),
            RefusalTracking::Final(refused),
        )
        .await
    {
        Ok(mut request) => {
            tokio::spawn(async move {
                if let Ok(Some(Err(refusal))) = request.wait().await {
                    tracing::warn!("Qwen voice refused a note: {}", refusal.message);
                }
            });
        }
        Err(err) => tracing::warn!("Qwen voice could not add a note: {err}"),
    }
}

#[cfg(test)]
#[path = "voice_qwen_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "voice_qwen_conformance_tests.rs"]
mod conformance_tests;

#[path = "voice_qwen_context.rs"]
mod context;
use context::ContextChange;
use context::entry_item_id;
use context::entry_text;
use context::tool_output_text;

#[path = "voice_qwen_speech.rs"]
mod speech;
use speech::speak;
