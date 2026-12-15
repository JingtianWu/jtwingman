//! The voice conformance suite: what every adapter must do, checked through the contract
//! against a stand-in for its provider. Each adapter's tests supply a [`ProviderDouble`] that
//! speaks its provider's wire and run every check here.

use std::sync::Arc;
use std::time::Duration;

use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::EntryRuntime;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolResultEntry;
use codex_protocol::json_schema::JsonSchema;
use codex_protocol::tool_spec::FunctionTool;

use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::ItemId;
use codex_voice::OutputModality;
use codex_voice::ReplyRequest;
use codex_voice::RequestId;
use codex_voice::SessionMode;
use codex_voice::SessionUpdate;
use codex_voice::ToolReply;
use codex_voice::TurnDetection;
use codex_voice::VoiceAdapter;
use codex_voice::VoiceConnection;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use codex_voice::VoiceFuture;
use codex_voice::VoiceSession;
use codex_voice::VoiceSessionConfig;
use codex_voice::VoiceToolResult;

/// How long a check waits for one request or event.
const WAIT: Duration = Duration::from_secs(5);

/// What the adapter asked of its provider, in JT's terms.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderRequest {
    /// The session's settings, at the start or changed later.
    Configure {
        instructions: Option<String>,
        tools: Option<Vec<String>>,
    },
    /// A message added to the provider's copy of the conversation.
    AddMessage {
        id: String,
        /// Follows nothing: it goes first.
        first: bool,
        text: String,
    },
    RemoveItem {
        id: String,
    },
    ToolResult {
        call_id: String,
        output: String,
    },
    Audio,
    ClearAudio,
    /// A reply request; `request` is JT's, where the provider's wire carries one.
    Reply {
        request: Option<String>,
    },
    /// A reply to `request` that speaks `text` word for word; `request` is JT's, where the
    /// provider's wire carries one.
    SpeakExactly {
        text: String,
        request: Option<String>,
    },
    Interrupt,
    /// Anything the suite does not check.
    Other,
}

/// What the suite makes the provider do.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderAction {
    /// The user said `text`; the provider detects, commits and transcribes it.
    UserSpoke { text: String },
    /// The provider starts a reply to `request` and finishes it.
    Reply { request: String },
    /// The model calls a tool.
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    /// The model calls JT's silence tool.
    Silence { call_id: String },
    /// The provider reports an error.
    Fail { permanent: bool },
    /// The provider refuses the next change to its conversation.
    RefuseNextChange,
}

/// A stand-in for an adapter's provider, speaking its wire.
pub trait ProviderDouble: Send + Sync {
    /// Where the adapter connects to reach the double.
    fn connection(&self) -> VoiceConnection;
    /// The next thing the adapter asked of the provider.
    fn next_request(&self) -> VoiceFuture<'_, ProviderRequest>;
    /// Makes the provider act.
    fn act(&self, action: ProviderAction) -> VoiceFuture<'_, ()>;
}

/// The settings every check connects with.
pub fn session_config(turn_detection: TurnDetection, voice: &str) -> VoiceSessionConfig {
    VoiceSessionConfig {
        refused: Default::default(),
        session_id: "conformance".to_string(),
        model: None,
        instructions: "Be JT.".to_string(),
        tools: vec![codex_voice::remain_silent_tool(), clock_tool()],
        voice: voice.to_string(),
        mode: SessionMode::Conversation,
        output: OutputModality::Audio,
        turn_detection,
        transcription_model: None,
    }
}

fn clock_tool() -> FunctionTool {
    FunctionTool {
        name: "clock".to_string(),
        description: "Tells the time.".to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            Default::default(),
            /*required*/ None,
            /*additional_properties*/ None,
        ),
        output_schema: None,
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

/// A text message JT recorded.
pub fn message(id: &str, role: MessageRole, text: &str) -> ConversationEntry {
    ConversationEntry {
        id: Some(id.to_string()),
        origin: origin(),
        metadata: None,
        harness: None,
        body: EntryBody::Message(MessageEntry {
            role,
            content: vec![EntryContent::Text {
                text: text.to_string(),
            }],
            phase: None,
            signature: None,
        }),
    }
}

fn tool_result(id: &str, call_id: &str, output: &str) -> ConversationEntry {
    ConversationEntry {
        id: Some(id.to_string()),
        origin: origin(),
        metadata: None,
        harness: None,
        body: EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some(call_id.to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Text(output.to_string()),
            success: Some(true),
        }),
    }
}

async fn timed<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    match tokio::time::timeout(WAIT, future).await {
        Ok(value) => value,
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

/// The next request the check cares about, skipping audio and anything unchecked.
async fn request(double: &dyn ProviderDouble) -> ProviderRequest {
    loop {
        let request = timed("a provider request", double.next_request())
            .await
            .unwrap_or_else(|err| panic!("the double failed: {err}"));
        if !matches!(request, ProviderRequest::Audio | ProviderRequest::Other) {
            return request;
        }
    }
}

/// The next request after the session's setup, which other checks cover.
async fn command(double: &dyn ProviderDouble) -> ProviderRequest {
    loop {
        let request = request(double).await;
        if !matches!(request, ProviderRequest::Configure { .. }) {
            return request;
        }
    }
}

/// The next event matching `wanted`, skipping the others.
async fn event(session: &dyn VoiceSession, wanted: impl Fn(&VoiceEvent) -> bool) -> VoiceEvent {
    loop {
        let event = timed("a voice event", session.next_event())
            .await
            .unwrap_or_else(|err| panic!("the session failed: {err}"))
            .unwrap_or_else(|| panic!("the session ended"));
        if wanted(&event) {
            return event;
        }
    }
}

async fn connect(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
    context: Vec<ConversationEntry>,
) -> Arc<dyn VoiceSession> {
    timed(
        "the connection",
        adapter.connect(double.connection(), config, context),
    )
    .await
    .unwrap_or_else(|err| panic!("connecting failed: {err}"))
}

/// A session starts with JT's instructions and tools, then the conversation in order.
pub async fn connecting_configures_the_session_and_its_context(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let _session = connect(
        adapter,
        double,
        config,
        vec![
            message("conformance_a", MessageRole::User, "hello"),
            message("conformance_b", MessageRole::Assistant, "hi"),
        ],
    )
    .await;

    let ProviderRequest::Configure {
        instructions,
        tools,
    } = request(double).await
    else {
        panic!("the session was not configured first");
    };
    assert_eq!(instructions.as_deref(), Some("Be JT."));
    let tools = tools.unwrap_or_default();
    assert!(
        tools.contains(&codex_voice::REMAIN_SILENT_TOOL_NAME.to_string()),
        "{tools:?}"
    );
    assert!(tools.contains(&"clock".to_string()), "{tools:?}");
    let ProviderRequest::AddMessage {
        id: first_id,
        first,
        text,
    } = request(double).await
    else {
        panic!("the conversation was not sent");
    };
    assert!(first, "the first message goes first");
    assert_eq!(text, "hello");
    let ProviderRequest::AddMessage { first, text, .. } = request(double).await else {
        panic!("the second message was not sent");
    };
    assert!(!first, "the second message follows the first");
    assert_eq!(text, "hi");
    assert!(!first_id.is_empty());
}

/// A reply JT asks for names JT's request when it starts.
pub async fn a_reply_names_the_request_it_answers(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    session
        .generate_reply(ReplyRequest {
            id: RequestId("jt-7".to_string()),
            instructions: None,
            tool_choice: None,
            tools: None,
            parallel_tool_calls: None,
        })
        .await
        .unwrap_or_else(|err| panic!("asking for a reply failed: {err}"));

    let request_id = loop {
        if let ProviderRequest::Reply { request } = request(double).await {
            break request;
        }
    };
    if let Some(request_id) = &request_id {
        assert_eq!(request_id, "jt-7");
    }
    double
        .act(ProviderAction::Reply {
            request: request_id.unwrap_or_default(),
        })
        .await
        .unwrap_or_else(|err| panic!("the double failed: {err}"));
    let VoiceEvent::ReplyStarted { request, .. } = event(session.as_ref(), |event| {
        matches!(event, VoiceEvent::ReplyStarted { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(request, Some(RequestId("jt-7".to_string())));
    event(session.as_ref(), |event| {
        matches!(event, VoiceEvent::ReplyDone { .. })
    })
    .await;
}

/// What the user says arrives as one utterance: started, committed and transcribed under one id.
pub async fn speech_is_followed_under_one_id(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    double
        .act(ProviderAction::UserSpoke {
            text: "what time is it".to_string(),
        })
        .await
        .unwrap_or_else(|err| panic!("the double failed: {err}"));

    let VoiceEvent::SpeechStarted {
        speech: started, ..
    } = event(session.as_ref(), |event| {
        matches!(event, VoiceEvent::SpeechStarted { .. })
    })
    .await
    else {
        unreachable!()
    };
    let VoiceEvent::InputTranscriptDone { speech, text, .. } = event(session.as_ref(), |event| {
        matches!(event, VoiceEvent::InputTranscriptDone { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(text, "what time is it");
    assert!(speech.is_some(), "a transcript names its speech");
    if started.is_some() {
        assert_eq!(speech, started, "speech keeps one id");
    }
}

/// A tool call arrives whole; its result reaches the provider without a reply of its own.
pub async fn a_tool_call_is_answered_by_its_result(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    if !adapter.capabilities().supports_tool_calls {
        return;
    }
    let session = connect(adapter, double, config, Vec::new()).await;
    double
        .act(ProviderAction::ToolCall {
            call_id: "call_clock".to_string(),
            name: "clock".to_string(),
            arguments: "{}".to_string(),
        })
        .await
        .unwrap_or_else(|err| panic!("the double failed: {err}"));
    let VoiceEvent::ToolCall {
        call_id,
        name,
        arguments,
        ..
    } = event(session.as_ref(), |event| {
        matches!(event, VoiceEvent::ToolCall { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (call_id.as_str(), name.as_str(), arguments.as_str()),
        ("call_clock", "clock", "{}")
    );

    session
        .submit_tool_result(VoiceToolResult {
            entry: tool_result("conformance_result", "call_clock", "12:00"),
            reply: ToolReply::Later,
        })
        .await
        .unwrap_or_else(|err| panic!("submitting the result failed: {err}"));
    assert_eq!(
        command(double).await,
        ProviderRequest::ToolResult {
            call_id: "call_clock".to_string(),
            output: "12:00".to_string(),
        }
    );
}

/// JT's silence tool arrives as silence, not as a tool call.
pub async fn the_silence_tool_is_silence(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    double
        .act(ProviderAction::Silence {
            call_id: "call_quiet".to_string(),
        })
        .await
        .unwrap_or_else(|err| panic!("the double failed: {err}"));

    let silent = event(session.as_ref(), |event| {
        matches!(
            event,
            VoiceEvent::Silence { .. } | VoiceEvent::ToolCall { .. }
        )
    })
    .await;
    assert!(
        matches!(&silent, VoiceEvent::Silence { call_id, .. } if call_id == "call_quiet"),
        "{silent:?}"
    );
}

/// Text JT supplies is spoken word for word as the reply to JT's request.
pub async fn say_speaks_the_exact_words(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    session
        .say(
            "It is \"four\" o'clock.".to_string(),
            RequestId("jt-say".to_string()),
        )
        .await
        .unwrap_or_else(|err| panic!("saying failed: {err}"));

    let ProviderRequest::SpeakExactly { text, request } = command(double).await else {
        panic!("the words were not spoken exactly");
    };
    assert_eq!(text, "It is \"four\" o'clock.");
    if let Some(request) = request {
        assert_eq!(request, "jt-say");
    }
}

/// An interrupt stops the reply in progress.
pub async fn an_interrupt_reaches_the_provider(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    session
        .interrupt()
        .await
        .unwrap_or_else(|err| panic!("interrupting failed: {err}"));

    assert_eq!(command(double).await, ProviderRequest::Interrupt);
}

/// The provider's errors come classed: one reconnecting cannot repair is permanent.
pub async fn errors_are_classed(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let session = connect(adapter, double, config, Vec::new()).await;
    // A permanent error may end the session, so it comes last.
    for (permanent, class) in [
        (false, VoiceErrorClass::Transient),
        (true, VoiceErrorClass::Permanent),
    ] {
        double
            .act(ProviderAction::Fail { permanent })
            .await
            .unwrap_or_else(|err| panic!("the double failed: {err}"));
        let VoiceEvent::Error(error) = event(session.as_ref(), |event| {
            matches!(event, VoiceEvent::Error(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!(error.class, class, "{error:?}");
    }
}

/// Edits change only what they name; a refused change is reported, not hidden.
pub async fn edits_change_only_what_they_name(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    if adapter.capabilities().context_editing < ContextEditing::Edit {
        return;
    }
    let session = connect(
        adapter,
        double,
        config,
        vec![
            message("conformance_a", MessageRole::User, "hello"),
            message("conformance_b", MessageRole::Assistant, "hi"),
        ],
    )
    .await;
    let mut ids = Vec::new();
    while ids.len() < 2 {
        if let ProviderRequest::AddMessage { id, .. } = request(double).await {
            ids.push(id);
        }
    }
    assert_eq!(
        session.context_items(),
        ids.iter().cloned().map(ItemId).collect::<Vec<_>>()
    );

    let outcome = session
        .edit_context(ContextEdit {
            prepend: vec![message("conformance_summary", MessageRole::User, "summary")],
            remove: vec![ItemId(ids[0].clone())],
            ..ContextEdit::default()
        })
        .await
        .unwrap_or_else(|err| panic!("editing failed: {err}"));
    assert_eq!(outcome.rejected, Vec::new());
    let mut removed = None;
    let mut added = None;
    while removed.is_none() || added.is_none() {
        match request(double).await {
            ProviderRequest::RemoveItem { id } => removed = Some(id),
            ProviderRequest::AddMessage { first, text, .. } => added = Some((first, text)),
            other => panic!("unexpected request while editing: {other:?}"),
        }
    }
    assert_eq!(removed, Some(ids[0].clone()));
    assert_eq!(added, Some((true, "summary".to_string())));
    let items = session.context_items();
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[1], ItemId(ids[1].clone()));

    double
        .act(ProviderAction::RefuseNextChange)
        .await
        .unwrap_or_else(|err| panic!("the double failed: {err}"));
    let outcome = session
        .edit_context(ContextEdit {
            prepend: Vec::new(),
            remove: vec![ItemId(ids[1].clone())],
            ..ContextEdit::default()
        })
        .await
        .unwrap_or_else(|err| panic!("editing failed: {err}"));
    assert_eq!(outcome.rejected, vec![ItemId(ids[1].clone())]);
}

/// A session update changes the instructions and tools it names.
pub async fn a_session_update_reaches_the_provider(
    adapter: &dyn VoiceAdapter,
    double: &dyn ProviderDouble,
    config: VoiceSessionConfig,
) {
    let capabilities = adapter.capabilities();
    if !(capabilities.mutable_instructions && capabilities.mutable_tools) {
        return;
    }
    let session = connect(adapter, double, config, Vec::new()).await;
    request(double).await;
    session
        .update_session(SessionUpdate {
            instructions: Some("Be brief.".to_string()),
            tools: Some(vec![codex_voice::remain_silent_tool()]),
        })
        .await
        .unwrap_or_else(|err| panic!("updating failed: {err}"));

    assert_eq!(
        request(double).await,
        ProviderRequest::Configure {
            instructions: Some("Be brief.".to_string()),
            tools: Some(vec![codex_voice::REMAIN_SILENT_TOOL_NAME.to_string()]),
        }
    );
}
