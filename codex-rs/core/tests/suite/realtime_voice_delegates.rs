#![allow(clippy::unwrap_used)]
//! Voice's calls for background work: what is hard to call right goes to slow thinking, whatever
//! its arguments, and what must be fast acts at once. A stand-in voice model answers each reply
//! JT asks for, reading what it needs from the context JT gave it, as a real one does.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use super::realtime_capabilities::close;
use super::realtime_capabilities::start;
use anyhow::Result;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_features::Feature;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use core_test_support::responses::ResponseMock;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_response_once_match;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message;

/// A call the voice model makes: its arguments exactly as it wrote them, if it gave any.
struct Call {
    id: &'static str,
    name: &'static str,
    arguments: Option<String>,
}

/// The calls of one of the voice model's replies, from what its connection has received.
type Reply = Box<dyn FnOnce(&[Value]) -> Vec<Call> + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    OpenAi,
    Qwen,
}

/// A realtime endpoint whose model makes the next of `replies` in each reply that may call a
/// tool, and otherwise answers with nothing.
struct VoiceModel {
    provider: Provider,
    url: String,
    /// What each connection received.
    received: Arc<Mutex<Vec<Vec<Value>>>>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    /// The latest connection's outgoing events.
    events: Arc<Mutex<Option<UnboundedSender<Value>>>>,
    /// While set, the model answers no reply request.
    silent: Arc<std::sync::atomic::AtomicBool>,
    server: tokio::task::JoinHandle<()>,
}

impl VoiceModel {
    async fn serve(provider: Provider) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::<Vec<Value>>::new()));
        let replies = Arc::new(Mutex::new(VecDeque::<Reply>::new()));
        let events = Arc::new(Mutex::new(None));
        let silent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = tokio::spawn({
            let (received, replies, events, silent) = (
                Arc::clone(&received),
                Arc::clone(&replies),
                Arc::clone(&events),
                Arc::clone(&silent),
            );
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
                        continue;
                    };
                    let (mut sink, mut source) = socket.split();
                    let (sender, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<Value>();
                    if provider == Provider::Qwen {
                        let created = json!({"type": "session.created", "session": {"id": "s"}});
                        let _ = sender.send(created);
                    }
                    let connection = {
                        let mut received = received.lock().unwrap();
                        received.push(Vec::new());
                        received.len() - 1
                    };
                    tokio::spawn(async move {
                        while let Some(event) = outgoing.recv().await {
                            if sink
                                .send(Message::Text(event.to_string().into()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    });
                    let (received, replies, events, silent) = (
                        Arc::clone(&received),
                        Arc::clone(&replies),
                        Arc::clone(&events),
                        Arc::clone(&silent),
                    );
                    tokio::spawn(async move {
                        while let Some(Ok(message)) = source.next().await {
                            let Message::Text(text) = message else {
                                continue;
                            };
                            let request: Value = serde_json::from_str(&text).unwrap();
                            let seen = {
                                let mut received = received.lock().unwrap();
                                received[connection].push(request.clone());
                                received[connection].clone()
                            };
                            // A session that only reads words out hears no user.
                            if request["session"]["tools"]
                                .as_array()
                                .is_some_and(|tools| !tools.is_empty())
                            {
                                *events.lock().unwrap() = Some(sender.clone());
                            }
                            if request["type"] == "response.create"
                                && silent.load(std::sync::atomic::Ordering::SeqCst)
                            {
                                continue;
                            }
                            for event in answer(provider, &request, &seen, &replies) {
                                let _ = sender.send(event);
                            }
                        }
                    });
                }
            }
        });
        Self {
            provider,
            url,
            received,
            replies,
            events,
            silent,
            server,
        }
    }

    /// The user says `text`, and voice's next reply that may call a tool makes `reply`'s calls.
    fn user_says(&self, text: &str, reply: Reply) {
        self.replies.lock().unwrap().push_back(reply);
        self.user_speaks(text);
    }

    /// The user says `text`, whatever voice makes of it.
    fn user_speaks(&self, text: &str) {
        let item = format!("user_{}", uuid::Uuid::now_v7().simple());
        let item = &item[..30];
        let events = self.events.lock().unwrap();
        for event in [
            json!({"type": "input_audio_buffer.speech_started", "item_id": item, "audio_start_ms": 0}),
            json!({"type": "input_audio_buffer.speech_stopped", "item_id": item, "audio_end_ms": 100}),
            json!({"type": "input_audio_buffer.committed", "item_id": item, "previous_item_id": null}),
            json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": item, "content_index": 0, "transcript": text}),
        ] {
            events.as_ref().unwrap().send(event).unwrap();
        }
    }

    /// Everything received, over all connections.
    fn requests(&self) -> Vec<Value> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .cloned()
            .collect()
    }

    fn replies_asked(&self) -> usize {
        self.requests()
            .iter()
            .filter(|request| request["type"] == "response.create")
            .count()
    }

    async fn request(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        eventually(what, || {
            self.requests().into_iter().find(|request| matches(request))
        })
        .await
    }

    /// The result voice got for its call `call_id`.
    async fn result_of(&self, call_id: &str) -> String {
        let result = self
            .request(&format!("the result of {call_id}"), |request| {
                request["item"]["type"] == "function_call_output"
                    && request["item"]["call_id"] == call_id
            })
            .await;
        result["item"]["output"].as_str().unwrap().to_string()
    }

    /// The tool `name` as the session offers it.
    async fn offered(&self, name: &str) -> Value {
        eventually(&format!("{name} offered"), || {
            self.requests().iter().find_map(|request| {
                request["session"]["tools"]
                    .as_array()?
                    .iter()
                    .map(|tool| match self.provider {
                        Provider::OpenAi => tool,
                        Provider::Qwen => &tool["function"],
                    })
                    .find(|tool| tool["name"] == name)
                    .cloned()
            })
        })
        .await
    }

    /// OpenAI refuses an item whose ids are over 32 characters.
    fn assert_ids_within_the_limit(&self) {
        let long = self
            .requests()
            .iter()
            .flat_map(|request| {
                [
                    request["item"]["id"].clone(),
                    request["item"]["call_id"].clone(),
                ]
            })
            .filter(|id| id.as_str().is_some_and(|id| id.chars().count() > 32))
            .collect::<Vec<_>>();
        assert_eq!(long, Vec::<Value>::new());
    }
}

impl Drop for VoiceModel {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// The words JT's `request` gives a Qwen session that only reads words out.
fn read_out(request: &Value) -> Option<String> {
    let input = request["item"]["content"][0]["text"].as_str()?;
    let input = serde_json::from_str::<Value>(input).ok()?;
    input["announcement"].as_str().map(str::to_string)
}

/// What the endpoint sends for `request`, given all its connection has received.
fn answer(
    provider: Provider,
    request: &Value,
    seen: &[Value],
    replies: &Mutex<VecDeque<Reply>>,
) -> Vec<Value> {
    match request["type"].as_str().unwrap_or_default() {
        "session.update" => {
            vec![
                json!({"type": "session.updated", "session": {"id": "rt_voice", "instructions": "x"}}),
            ]
        }
        "conversation.item.create" => match provider {
            Provider::OpenAi => vec![
                json!({"type": "conversation.item.added", "item": request["item"]}),
                json!({"type": "conversation.item.done", "item": request["item"]}),
            ],
            Provider::Qwen => {
                let mut item = request["item"].clone();
                item["status"] = json!("completed");
                vec![json!({"type": "conversation.item.created", "item": item})]
            }
        },
        "conversation.item.delete" => {
            vec![json!({"type": "conversation.item.deleted", "item_id": request["item_id"]})]
        }
        "response.create" if let Some(words) = seen.iter().find_map(read_out) => vec![
            json!({"type": "response.created", "response": {"id": "read"}}),
            json!({"type": "response.audio.delta", "response_id": "read", "delta": "AAA="}),
            json!({"type": "response.audio_transcript.done", "response_id": "read", "transcript": words}),
            json!({"type": "response.done", "response": {"id": "read", "status": "completed"}}),
        ],
        "response.create" => {
            let id = format!("resp_{}", seen.len());
            let metadata = &request["response"]["metadata"];
            let mut events = vec![
                json!({"type": "response.created", "response": {"id": id, "status": "in_progress", "metadata": metadata}}),
            ];
            let mut output = Vec::new();
            if request["response"]["tool_choice"] != "none"
                && let Some(reply) = replies.lock().unwrap().pop_front()
            {
                for Call {
                    id: call_id,
                    name,
                    arguments,
                } in reply(seen)
                {
                    let item_id = format!("item_{call_id}");
                    let mut call = json!({"type": "function_call", "status": "completed", "id": item_id, "call_id": call_id, "name": name});
                    let mut done = json!({"type": "response.function_call_arguments.done", "response_id": id, "item_id": item_id, "call_id": call_id, "name": name});
                    if let Some(arguments) = arguments {
                        call["arguments"] = json!(arguments);
                        done["arguments"] = json!(arguments);
                    }
                    if provider == Provider::Qwen {
                        events.push(done);
                    }
                    events.push(
                        json!({"type": "response.output_item.done", "response_id": id, "item": call}),
                    );
                    output.push(call);
                }
            }
            events.push(json!({"type": "response.done", "response": {"id": id, "status": "completed", "output": output, "metadata": metadata}}));
            events
        }
        _ => Vec::new(),
    }
}

async fn eventually<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// JT in its thinking modes with voice on `voice`, the stand-in desktop driver and the stand-in
/// coding agents.
async fn listening(
    api: &wiremock::MockServer,
    voice: &VoiceModel,
) -> Result<(TestCodex, tempfile::TempDir)> {
    let adapters = super::codex_delegation::stand_in_adapters();
    let driver =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    let (provider, url) = (voice.provider, voice.url.clone());
    let adapters_path = adapters.path().to_path_buf();
    let builder = test_codex()
        .with_home(super::realtime_qwen::qwen_home()?)
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\ntool_timeout_sec = 1\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n\
                 STAND_IN_DRIVER_GRANTS = \"all\"\nSTAND_IN_DRIVER_PIDS = {:?}\n",
                driver.display().to_string(),
                home.join("driver.log").display().to_string(),
                home.join("driver.pids").display().to_string(),
            );
            std::fs::write(home.join("config.toml"), config).expect("write config.toml");
        })
        .with_config(move |config| {
            match provider {
                Provider::OpenAi => config.experimental_realtime_ws_base_url = Some(url),
                Provider::Qwen => {
                    config.service_providers.voice = Some("qwen".to_string());
                    config.experimental_qwen_realtime_ws_base_url = Some(url);
                }
            }
            config.executor_adapters_dir = Some(adapters_path);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        });
    let mut builder = builder.with_extensions(super::thinking_modes::desktop_extensions());
    let test = builder.build_with_auto_env(api).await?;
    match provider {
        Provider::OpenAi => start(&test.codex).await?,
        Provider::Qwen => {
            test.codex
                .submit(Op::RealtimeConversationStart(ConversationStartParams {
                    model: Some("qwen3.8-omni-flash-realtime".to_string()),
                    output_modality: RealtimeOutputModality::Text,
                    include_startup_context: false,
                    prompt: None,
                    realtime_session_id: None,
                    voice: None,
                    input_mode: RealtimeInputMode::AlwaysListening,
                }))
                .await?;
            wait_for_event(&test.codex, |event| {
                matches!(event, EventMsg::RealtimeConversationStarted(_))
            })
            .await;
        }
    }
    Ok((test, adapters))
}

fn records(test: &TestCodex, adapters: &tempfile::TempDir) -> Vec<DelegationRecord> {
    codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()))
        .list()
        .unwrap()
}

/// The conversation's one delegation once `ready` holds for it.
async fn record_when(
    test: &TestCodex,
    adapters: &tempfile::TempDir,
    what: &str,
    ready: impl Fn(&DelegationRecord) -> bool,
) -> DelegationRecord {
    eventually(what, || match records(test, adapters).as_slice() {
        [record] if ready(record) => Some(record.clone()),
        _ => None,
    })
    .await
}

/// One call, whose arguments need nothing from the context.
fn calling(id: &'static str, name: &'static str, arguments: Value) -> Reply {
    written(id, name, Some(arguments.to_string()))
}

/// One call with its arguments exactly as written.
fn written(id: &'static str, name: &'static str, arguments: Option<String>) -> Reply {
    Box::new(move |_| {
        vec![Call {
            id,
            name,
            arguments,
        }]
    })
}

/// The last Running Work snapshot voice was given.
fn running_work(seen: &[Value]) -> String {
    seen.iter()
        .rev()
        .find_map(|request| {
            let output = request["item"]["output"].as_str()?;
            output
                .contains("Running Work snapshot")
                .then(|| output.to_string())
        })
        .expect("a Running Work snapshot")
}

/// The ids the snapshot gives for the request the task waits on.
fn waiting_ids(seen: &[Value]) -> Value {
    let work = running_work(seen);
    let (_, ids) = work.split_once("Its ids: ").expect("a waiting request");
    serde_json::Deserializer::from_str(ids)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap()
}

/// Requests from a `computer_use` task (true), which alone offers its result tool, or from slow
/// thinking (false).
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// Slow thinking's next request makes the call `name`.
async fn slow_thinking_calls(
    api: &wiremock::MockServer,
    id: &str,
    name: &str,
    arguments: Value,
) -> ResponseMock {
    let body = sse(vec![
        ev_response_created(id),
        ev_function_call(id, name, &arguments.to_string()),
        ev_completed(id),
    ]);
    mount_sse_once_match(api, FromTask(false), body).await
}

async fn slow_thinking_answers(api: &wiremock::MockServer, id: &str) -> ResponseMock {
    let body = sse(vec![
        ev_response_created(id),
        ev_assistant_message(id, "Done."),
        ev_completed(id),
    ]);
    mount_sse_once_match(api, FromTask(false), body).await
}

/// How many requests slow thinking made.
async fn slow_requests(api: &wiremock::MockServer) -> usize {
    api.received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path().ends_with("/responses"))
        .filter(|request| wiremock::Match::matches(&FromTask(false), request))
        .count()
}

/// Slow thinking read `words` as the user's, and nothing of voice's call `call_id` or `wrote`.
fn assert_read_the_user(slow: &ResponseMock, words: &str, call_id: &str, wrote: &str) {
    let request = slow.single_request();
    let input = request.input();
    let users = input
        .iter()
        .filter(|item| item["role"] == "user")
        .map(Value::to_string)
        .collect::<String>();
    assert!(users.contains(words), "{users}");
    let input = json!(input).to_string();
    assert!(!input.contains(call_id), "{input}");
    assert!(!input.contains(wrote), "{input}");
}

/// Codex's work for the conversation, started outside any call.
async fn codex_works(
    test: &TestCodex,
    adapters: &tempfile::TempDir,
    instruction: &str,
) -> DelegationRecord {
    let manager = codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()));
    let started = manager
        .delegate(codex_executor::DelegateRequest {
            call_id: None,
            call_arguments: None,
            executor: "codex".to_string(),
            conversation_id: Some(test.session_configured.thread_id.to_string()),
            cwd: test.cwd_path().to_path_buf(),
            instruction: instruction.to_string(),
            attachments: Vec::new(),
            strategy: codex_executor::Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::AskUser,
            env: Default::default(),
            agent: None,
        })
        .await
        .unwrap();
    eventually("the work under way", || {
        manager
            .get(&started.id)
            .ok()
            .filter(|record| record.last_message.is_some())
    })
    .await
}

fn status_of(test: &TestCodex, adapters: &tempfile::TempDir, id: &str) -> DelegationStatus {
    codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()))
        .get(id)
        .unwrap()
        .status
}

/// What voice writes in its own calls here, which slow thinking must never read.
const VOICES_WORDS: &str = "voice's own version of the task";

/// Asked to play in the browser, voice calls `delegate`, and slow thinking starts the work,
/// whatever voice wrote as arguments: two wrong forms, unreadable ones, or none. Voice is told of a hand-over and not of work, says nothing more,
/// and tells the result when it comes.
#[test_case::test_case(Provider::OpenAi, "other_fields")]
#[test_case::test_case(Provider::OpenAi, "misspelt_field")]
#[test_case::test_case(Provider::OpenAi, "cut_off")]
#[test_case::test_case(Provider::OpenAi, "none")]
#[test_case::test_case(Provider::Qwen, "other_fields")]
#[test_case::test_case(Provider::Qwen, "misspelt_field")]
#[test_case::test_case(Provider::Qwen, "cut_off")]
#[test_case::test_case(Provider::Qwen, "none")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voices_delegate_hands_over_whatever_it_wrote(
    provider: Provider,
    form: &str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    const ASKED: &str = "Go to chess.com and go play against Magnus Carlsen bot.";
    let arguments = match form {
        "other_fields" => Some(
            json!({
                "instruction": VOICES_WORDS,
                "executor": "browser_use",
                "reasoning_effort": "low",
                "speed": "fast",
            })
            .to_string(),
        ),
        "misspelt_field" => Some(
            json!({
                "instruction": VOICES_WORDS,
                "executor": "computer_use",
                " strategy": "execute",
                "contract": { "outcome": "A game is under way." },
            })
            .to_string(),
        ),
        "cut_off" => Some(format!("{{\"task\": \"{VOICES_WORDS}")),
        _ => None,
    };
    let api = start_mock_server().await;
    let slow = slow_thinking_calls(
        &api,
        "call-slow",
        "delegate",
        json!({
            "executor": "computer_use",
            "app": "Notes",
            "instruction": "Play the bot.",
        }),
    )
    .await;
    let result = json!({ "state": "completed", "message": "The game is under way." });
    for body in [
        sse(vec![
            ev_response_created("w1"),
            ev_function_call_with_namespace("call-w1", "mcp__cua_driver", "get_window_state", "{}"),
            ev_completed("w1"),
        ]),
        sse(vec![
            ev_response_created("w2"),
            ev_function_call("call-w2", "computer_use_result", &result.to_string()),
            ev_completed("w2"),
        ]),
    ] {
        mount_sse_once_match(&api, FromTask(true), body).await;
    }
    let voice = VoiceModel::serve(provider).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let delegate = voice.offered("delegate").await;
    assert_eq!(
        (
            delegate["parameters"]["properties"]
                .as_object()
                .map(|properties| properties.keys().cloned().collect::<Vec<_>>()),
            delegate["parameters"].get("required"),
        ),
        (Some(vec!["task".to_string()]), None)
    );

    const CALL: &str = "call_kcD4mTHm5oWuFf9XRUs2BWzh";
    voice.user_says(ASKED, written(CALL, "delegate", arguments));
    let told = voice.result_of(CALL).await;
    assert!(told.contains("No work has started yet"), "{told}");
    assert!(!told.contains("delegation_id"), "{told}");

    let record = record_when(&test, &adapters, "the finished task", |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        (record.executor.as_str(), record.call_id.as_deref()),
        ("computer_use", Some("call-slow"))
    );
    assert_read_the_user(&slow, ASKED, CALL, VOICES_WORDS);
    voice
        .request("the task's news", |request| {
            let item = request["item"].to_string();
            item.contains("Background work's news") && item.contains("The game is under way.")
        })
        .await;
    eventually("the report", || (voice.replies_asked() > 1).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        (voice.replies_asked(), slow_requests(&api).await),
        (2, 1),
        "the reply to the user and the report; one step of slow thinking"
    );
    voice.assert_ids_within_the_limit();
    close(&test.codex).await?;
    Ok(())
}

/// One request is handed over once: by both tools in one reply, or by another call when the
/// user has said nothing new since.
#[test_case::test_case("delegate", "both_in_one_reply")]
#[test_case::test_case("delegate", "again_without_new_words")]
#[test_case::test_case("explain_with_drawing", "both_in_one_reply")]
#[test_case::test_case("browser_action", "both_in_one_reply")]
#[test_case::test_case("browser_action", "again_without_new_words")]
#[test_case::test_case("explain_with_drawing", "again_without_new_words")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_request_is_handed_over_once(name: &'static str, how: &str) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    slow_thinking_calls(
        &api,
        "call-slow",
        "delegate",
        json!({ "instruction": "Hold the turn and sort the files" }),
    )
    .await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let first = move || Call {
        id: "call_first",
        name,
        arguments: Some("{}".to_string()),
    };
    let deeper = || Call {
        id: "call_deeper",
        name: "think_deeper",
        arguments: Some("{}".to_string()),
    };
    if how == "both_in_one_reply" {
        voice.user_says(
            "Have Codex sort my files.",
            Box::new(move |_| vec![first(), deeper()]),
        );
    } else {
        voice.user_says(
            "Have Codex sort my files.",
            Box::new(move |_| vec![first()]),
        );
        voice.result_of("call_first").await;
        record_when(&test, &adapters, "the work", |_| true).await;
        // A noise is committed as a turn with no words.
        voice.user_says("", Box::new(move |_| vec![deeper()]));
    }
    voice.result_of("call_deeper").await;
    record_when(&test, &adapters, "the work", |record| {
        record.status == DelegationStatus::Running
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(slow_requests(&api).await, 1);
    assert_eq!(records(&test, &adapters).len(), 1);
    close(&test.codex).await?;
    Ok(())
}

/// The user talks over a hand-over, and voice then reconnects: the request stays slow
/// thinking's, is worked on once, and no connection asks voice for it again.
#[test_case::test_case("delegate")]
#[test_case::test_case("explain_with_drawing")]
#[test_case::test_case("browser_action")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hand_over_survives_an_interruption_and_a_reconnect(name: &'static str) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    slow_thinking_calls(
        &api,
        "call-slow",
        "delegate",
        json!({ "instruction": "Hold the turn and sort the files" }),
    )
    .await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let events = Arc::clone(&voice.events);
    voice.user_says(
        "Have Codex sort my files.",
        Box::new(move |_| {
            let events = events.lock().unwrap().clone().unwrap();
            tokio::spawn(async move {
                let _ = events.send(json!({"type": "input_audio_buffer.speech_started", "item_id": "user_noise", "audio_start_ms": 200}));
            });
            vec![Call {
                id: "call_first",
                name,
                arguments: Some("{}".to_string()),
            }]
        }),
    );
    voice.result_of("call_first").await;
    record_when(&test, &adapters, "the work", |record| {
        record.status == DelegationStatus::Running
    })
    .await;
    let asked = voice.replies_asked();
    start(&test.codex).await?;
    eventually("the new connection", || {
        (voice.received.lock().unwrap().len() == 2).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(voice.replies_asked(), asked, "nothing is asked again");
    assert_eq!(slow_requests(&api).await, 1);
    assert_eq!(records(&test, &adapters).len(), 1);
    close(&test.codex).await?;
    Ok(())
}

/// Changing work goes to slow thinking, which picks the task and writes the instruction. While
/// the work waits for an approval, the change dismisses the request and approves nothing.
#[test_case::test_case(false; "while it works")]
#[test_case::test_case(true; "while it waits")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voices_steer_goes_to_slow_thinking(waits: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));
    const ASKED: &str = "Sort them by date instead.";
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let instruction = if waits {
        "Run sort files"
    } else {
        "Hold the turn and sort the files"
    };
    let work = codex_works(&test, &adapters, instruction).await;
    if waits {
        record_when(&test, &adapters, "the waiting request", |record| {
            record.pending.len() == 1
        })
        .await;
    }
    let slow = slow_thinking_calls(
        &api,
        "call-slow",
        "manage_delegation",
        json!({
            "action": "steer",
            "delegation_id": work.id,
            "instruction": "Hold the turn and sort by date",
        }),
    )
    .await;
    slow_thinking_answers(&api, "answer").await;
    voice.user_says(
        ASKED,
        calling(
            "call_steer",
            "manage_delegation",
            json!({ "action": "steer", "delegation_id": "some-task", "instruction": VOICES_WORDS }),
        ),
    );
    let told = voice.result_of("call_steer").await;
    assert!(told.contains("No work has started yet"), "{told}");
    eventually("slow thinking's answer", || {
        voice
            .requests()
            .iter()
            .any(|request| {
                request["type"] == "response.create" && request.to_string().contains("Done.")
            })
            .then_some(())
    })
    .await;
    assert_read_the_user(&slow, ASKED, "call_steer", VOICES_WORDS);
    let steered = record_when(&test, &adapters, "the steered work", |record| {
        record.pending.is_empty()
    })
    .await;
    assert!(
        !steered
            .last_message
            .as_deref()
            .unwrap_or_default()
            .contains("Permission: allow"),
        "{steered:?}"
    );
    close(&test.codex).await?;
    Ok(())
}

/// Voice stops the only task at once, whether it names it, names none or gets its id wrong, and
/// slow thinking is not asked.
#[test_case::test_case(Provider::OpenAi, "its_id")]
#[test_case::test_case(Provider::OpenAi, "no_id")]
#[test_case::test_case(Provider::OpenAi, "wrong_id")]
#[test_case::test_case(Provider::Qwen, "no_id")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_stops_the_only_task_at_once(provider: Provider, named: &str) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(provider).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let manage = voice.offered("manage_delegation").await;
    assert_eq!(
        manage["parameters"]["properties"]["action"]["enum"],
        json!([
            "status",
            "steer",
            "stop",
            "pause_everything",
            "resume_everything"
        ])
    );
    let work = codex_works(&test, &adapters, "Hold the turn").await;
    let arguments = match named {
        "its_id" => json!({ "action": "stop", "delegation_id": work.id, "reason": "asked" }),
        "no_id" => json!({ "action": "stop", " strategy": "execute" }),
        _ => json!({ "action": "stop", "delegation_id": "codex" }),
    };
    voice.user_says(
        "Stop it.",
        calling("call_stop", "manage_delegation", arguments),
    );
    let stopped = voice.result_of("call_stop").await;
    assert!(stopped.contains("\"status\":\"stopped\""), "{stopped}");
    assert_eq!(
        (
            status_of(&test, &adapters, &work.id),
            slow_requests(&api).await
        ),
        (DelegationStatus::Stopped, 0)
    );
    close(&test.codex).await?;
    Ok(())
}

/// With two tasks and no id, or a finished task's id, nothing is guessed: slow thinking reads
/// what the user said and asks which, and both tasks go on.
#[test_case::test_case(true; "two tasks and no id")]
#[test_case::test_case(false; "the id of a task that ended")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unclear_stop_goes_to_slow_thinking(two: bool) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let slow = slow_thinking_answers(&api, "which").await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    let first = codex_works(
        &test,
        &adapters,
        if two { "Hold the turn" } else { "Say hello" },
    )
    .await;
    if !two {
        eventually("the first task's end", || {
            (status_of(&test, &adapters, &first.id) == DelegationStatus::Idle).then_some(())
        })
        .await;
    }
    let second = codex_works(&test, &adapters, "Hold the turn").await;
    let arguments = if two {
        json!({ "action": "stop" })
    } else {
        json!({ "action": "stop", "delegation_id": first.id })
    };
    voice.user_says(
        "Stop it.",
        calling("call_stop", "manage_delegation", arguments),
    );
    voice.result_of("call_stop").await;
    eventually("slow thinking's answer", || {
        (!slow.requests().is_empty()).then_some(())
    })
    .await;
    assert_read_the_user(&slow, "Stop it.", "call_stop", VOICES_WORDS);
    assert_eq!(
        (
            status_of(&test, &adapters, &first.id),
            status_of(&test, &adapters, &second.id)
        ),
        (
            if two {
                DelegationStatus::Running
            } else {
                DelegationStatus::Idle
            },
            DelegationStatus::Running
        )
    );
    close(&test.codex).await?;
    Ok(())
}

/// Any other call of voice's `manage_delegation` that cannot run as written goes to slow
/// thinking instead of failing.
#[test_case::test_case(Provider::OpenAi, "{\"action\": \"sto")]
#[test_case::test_case(Provider::OpenAi, "{\"action\": \"cancel\"}")]
#[test_case::test_case(
    Provider::OpenAi,
    "{\"action\": \"status\", \"delegation_id\": \"d-9\"}"
)]
#[test_case::test_case(Provider::Qwen, "")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unusable_manage_call_goes_to_slow_thinking(
    provider: Provider,
    arguments: &'static str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let slow = slow_thinking_answers(&api, "answer").await;
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    voice.user_says(
        "How is my work going?",
        written(
            "call_manage",
            "manage_delegation",
            (!arguments.is_empty()).then(|| arguments.to_string()),
        ),
    );
    voice.result_of("call_manage").await;
    eventually("slow thinking", || {
        (!slow.requests().is_empty()).then_some(())
    })
    .await;
    close(&test.codex).await?;
    Ok(())
}

/// A waiting approval keeps its guarded path: an answer voice gives through
/// `manage_delegation` answers nothing itself, and `resolve_request` in the confirmation step
/// does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_keeps_its_guarded_path() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let slow = slow_thinking_answers(&api, "answer").await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    codex_works(&test, &adapters, "Run echo hello").await;
    let waits = |record: &DelegationRecord| record.pending.len() == 1;
    record_when(&test, &adapters, "the waiting request", waits).await;

    voice.user_says(
        "Yes, allow it.",
        Box::new(|seen| {
            let ids = waiting_ids(seen);
            let arguments = json!({
                "action": "respond",
                "delegation_id": ids["delegation_id"],
                "interaction_id": ids["interaction_id"],
                "option_id": ids["options"][0]["option_id"],
            });
            vec![Call {
                id: "call_respond",
                name: "manage_delegation",
                arguments: Some(arguments.to_string()),
            }]
        }),
    );
    eventually("slow thinking", || {
        (!slow.requests().is_empty()).then_some(())
    })
    .await;
    assert!(waits(&records(&test, &adapters)[0]), "it still waits");

    voice.user_says(
        "Yes, allow it once.",
        Box::new(|seen| {
            let ids = waiting_ids(seen);
            let arguments = json!({
                "decision": "approve_once",
                "delegation_id": ids["delegation_id"],
                "interaction_id": ids["interaction_id"],
            });
            vec![Call {
                id: "call_resolve",
                name: "resolve_request",
                arguments: Some(arguments.to_string()),
            }]
        }),
    );
    let record = record_when(&test, &adapters, "the approved work", |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert!(
        record
            .last_message
            .as_deref()
            .is_some_and(|message| message.contains("Permission: allow")),
        "{record:?}"
    );
    close(&test.codex).await?;
    Ok(())
}

/// JT's own words to slow thinking about a request handed over with `explain_with_drawing`.
const TO_BE_DRAWN: &str =
    "<note>Voice handed this over as something to explain with a drawing.</note>";

/// An explanation of `sentences`, each drawing one mark.
fn sketch(sentences: [&str; 2], continues: bool) -> Value {
    let beats = sentences.map(|say| {
        json!({ "say": say, "marks": [{ "kind": "orb", "x": 700, "y": 80, "w": 160, "h": 160 }] })
    });
    json!({ "title": "GPS", "beats": beats, "continues": continues })
}

/// Voice is asked to speak each of `sentences`, in order.
async fn assert_spoken(voice: &VoiceModel, sentences: &[&str]) {
    eventually("the spoken sentences", || {
        let asked = voice
            .requests()
            .iter()
            .filter_map(|request| {
                let request = match voice.provider {
                    Provider::OpenAi => {
                        (request["type"] == "response.create").then(|| request.to_string())
                    }
                    Provider::Qwen => read_out(request),
                }?;
                sentences
                    .iter()
                    .copied()
                    .find(|sentence| request.contains(sentence))
            })
            .collect::<Vec<_>>();
        (asked == sentences).then_some(())
    })
    .await;
}

/// Asked how GPS knows where the user is, voice calls `explain_with_drawing`, whatever it wrote
/// as arguments, and slow thinking, told that a drawing is expected, explains with one.
#[test_case::test_case(Provider::OpenAi, Some("{\"topic\": \"voice's own version of the task\"}"); "openai topic")]
#[test_case::test_case(Provider::OpenAi, Some("{\"subject\": \"voice's own version of the task\", \"mode\": 3}"); "openai other fields")]
#[test_case::test_case(Provider::OpenAi, Some("{\"topic\": \"voice's own version of the task"); "openai cut off")]
#[test_case::test_case(Provider::OpenAi, None; "openai none")]
#[test_case::test_case(Provider::Qwen, Some("{\"topic\": \"voice's own version of the task\"}"); "qwen topic")]
#[test_case::test_case(Provider::Qwen, Some("{\"topic\": \"voice's own version of the task"); "qwen cut off")]
#[test_case::test_case(Provider::Qwen, None; "qwen none")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_to_explain_is_handed_over_and_drawn(
    provider: Provider,
    arguments: Option<&'static str>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    const ASKED: &str = "How does GPS know where you are?";
    const SENTENCES: [&str; 2] = ["Satellites send the time.", "Your phone compares them."];
    let api = start_mock_server().await;
    let slow = slow_thinking_calls(
        &api,
        "call-slow",
        "explain_with_sketch",
        sketch(SENTENCES, /*continues*/ false),
    )
    .await;
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    let offered = voice.offered("explain_with_drawing").await;
    assert_eq!(
        (
            offered["parameters"]["properties"]
                .as_object()
                .map(|properties| properties.keys().cloned().collect::<Vec<_>>()),
            offered["parameters"].get("required"),
        ),
        (Some(vec!["topic".to_string()]), None)
    );

    voice.user_says(
        ASKED,
        written(
            "call_explain",
            "explain_with_drawing",
            arguments.map(str::to_string),
        ),
    );
    let told = voice.result_of("call_explain").await;
    assert!(
        told.contains("do not answer the request yourself"),
        "{told}"
    );
    assert_spoken(&voice, &SENTENCES).await;
    assert_read_the_user(&slow, ASKED, "call_explain", VOICES_WORDS);
    let read = json!(slow.single_request().input()).to_string();
    assert_eq!(read.matches(TO_BE_DRAWN).count(), 1, "{read}");
    assert_eq!(slow_requests(&api).await, 1);
    voice.assert_ids_within_the_limit();
    close(&test.codex).await?;
    Ok(())
}

/// A further question about the drawing is a request of its own: it is handed over too, and slow
/// thinking adds to what it drew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_about_the_drawing_is_handed_over_too() -> Result<()> {
    skip_if_no_network!(Ok(()));
    const FIRST: [&str; 2] = ["Satellites send the time.", "Your phone compares them."];
    const MORE: [&str; 2] = ["Three give the place.", "The fourth fixes the clock."];
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    slow_thinking_calls(
        &api,
        "slow-1",
        "explain_with_sketch",
        sketch(FIRST, /*continues*/ false),
    )
    .await;
    voice.user_says(
        "How does GPS know where you are?",
        calling("call_1", "explain_with_drawing", json!({})),
    );
    assert_spoken(&voice, &FIRST).await;
    wait_for_event(
        &test.codex,
        |event| matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some()),
    )
    .await;

    let more = slow_thinking_calls(
        &api,
        "slow-2",
        "explain_with_sketch",
        sketch(MORE, /*continues*/ true),
    )
    .await;
    voice.user_says(
        "Why does it need that fourth one?",
        calling("call_2", "explain_with_drawing", json!({})),
    );
    assert_spoken(&voice, &[FIRST, MORE].concat()).await;
    let read = json!(more.single_request().input()).to_string();
    assert!(
        read.contains("<input>Why does it need that fourth one?</input>"),
        "{read}"
    );
    assert_eq!(read.matches(TO_BE_DRAWN).count(), 2, "{read}");
    assert_eq!(slow_requests(&api).await, 2);
    close(&test.codex).await?;
    Ok(())
}

/// With voice gone before the drawing is ready, the request is still answered, in words. Handed
/// over by `think_deeper`, it carries no word about a drawing.
#[test_case::test_case("explain_with_drawing", 1)]
#[test_case::test_case("think_deeper", 0)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_voice_an_explanation_is_answered_in_words(
    name: &'static str,
    notes: usize,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let sentences = ["Satellites send the time.", "Your phone compares them."];
    let drawn = sse(vec![
        ev_response_created("drawn"),
        ev_function_call(
            "call-slow",
            "explain_with_sketch",
            &sketch(sentences, /*continues*/ false).to_string(),
        ),
        ev_completed("drawn"),
    ]);
    let slow = mount_response_once_match(
        &api,
        FromTask(false),
        sse_response(drawn).set_delay(Duration::from_secs(2)),
    )
    .await;
    let in_words = slow_thinking_answers(&api, "words").await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    voice.user_says(
        "How does GPS know where you are?",
        calling("call_explain", name, json!({})),
    );
    eventually("slow thinking", || {
        (!slow.requests().is_empty()).then_some(())
    })
    .await;
    close(&test.codex).await?;
    wait_for_event(
        &test.codex,
        |event| matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.as_deref() == Some("Done.")),
    )
    .await;
    let read = json!(in_words.single_request().input()).to_string();
    assert!(read.contains("Explain in words."), "{read}");
    assert_eq!(read.matches(TO_BE_DRAWN).count(), notes, "{read}");
    Ok(())
}

/// How often slow thinking ran the stand-in tool `name`, from what it read of the results.
async fn ran(api: &wiremock::MockServer, name: &str) -> usize {
    let requests = api.received_requests().await.unwrap_or_default();
    let last = requests
        .iter()
        .rfind(|request| request.url.path().ends_with("/responses"))
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .unwrap_or_default();
    last.matches(&format!("{name} ran")).count()
}

/// Calls a voice model made up for a 2048 game and for chess.com: nothing is opened, and slow thinking starts the work from the user's words.
#[test_case::test_case(
    Provider::OpenAi,
    "In Chrome, find a 2048 game and play a few moves.",
    "open_web_search"
)]
#[test_case::test_case(
    Provider::OpenAi,
    "In Chrome, find a 2048 game and play a few moves.",
    "open_tab"
)]
#[test_case::test_case(
    Provider::OpenAi,
    "Go to chess.com and play the Magnus Carlsen bot.",
    "open_web_search"
)]
#[test_case::test_case(
    Provider::Qwen,
    "In Chrome, find a 2048 game and play a few moves.",
    "open_web_search"
)]
#[test_case::test_case(
    Provider::Qwen,
    "In Chrome, find a 2048 game and play a few moves.",
    "open_tab"
)]
#[test_case::test_case(
    Provider::Qwen,
    "Go to chess.com and play the Magnus Carlsen bot.",
    "open_web_search"
)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_call_for_more_than_a_page_becomes_background_work(
    provider: Provider,
    asked: &str,
    action: &str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let work = json!({ "instruction": "Hold the turn and play" });
    let slow = slow_thinking_calls(&api, "call-slow", "delegate", work).await;
    let voice = VoiceModel::serve(provider).await;
    let (test, adapters) = listening(&api, &voice).await?;
    voice.user_says(
        asked,
        calling(
            "call_browser",
            "browser_action",
            json!({ "action": action, "query": VOICES_WORDS, "open_in": "open_tab" }),
        ),
    );
    let told = voice.result_of("call_browser").await;
    assert!(told.contains("No work has started yet"), "{told}");
    record_when(&test, &adapters, "the work", |record| {
        record.status == DelegationStatus::Running
    })
    .await;
    assert_read_the_user(&slow, asked, "call_browser", VOICES_WORDS);
    let read = json!(slow.single_request().input()).to_string();
    assert!(
        read.contains("<note>Voice reached for browser_action. Nothing has been done yet.</note>"),
        "{read}"
    );
    assert_eq!(
        (slow_requests(&api).await, ran(&api, "browser_action").await),
        (1, 0)
    );
    close(&test.codex).await?;
    Ok(())
}

/// A web page is slow thinking's to open: one call does it, and its next reply ends the turn,
/// in a few words or silently. Voice is asked once for the request, and once more only to speak.
#[test_case::test_case(Provider::OpenAi, "Open YouTube.", "browser_action", true)]
#[test_case::test_case(Provider::Qwen, "Open YouTube.", "browser_action", true)]
#[test_case::test_case(Provider::OpenAi, "Open YouTube.", "browser_action", false)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_page_takes_slow_thinking_one_call(
    provider: Provider,
    asked: &str,
    name: &'static str,
    speaks: bool,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let slow = slow_thinking_calls(&api, "call-slow", name, json!({})).await;
    if speaks {
        slow_thinking_answers(&api, "answer").await;
    } else {
        slow_thinking_calls(&api, "quiet", "remain_silent", json!({})).await;
    }
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    voice.user_says(asked, calling("call_quick", name, json!({})));
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert_read_the_user(&slow, asked, "call_quick", VOICES_WORDS);
    if speaks {
        assert_spoken(&voice, &["Done."]).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let replies = voice
        .received
        .lock()
        .unwrap()
        .first()
        .map(|main| {
            main.iter()
                .filter(|request| request["type"] == "response.create")
                .count()
        })
        .unwrap_or_default();
    // Qwen reads the words out in a session of their own.
    let spoken = usize::from(speaks && provider == Provider::OpenAi);
    assert_eq!(
        (slow_requests(&api).await, ran(&api, name).await, replies),
        (2, 1, 1 + spoken)
    );
    close(&test.codex).await?;
    Ok(())
}

/// Every tool of voice's that is hard to call right, and one it made up, is the one hand-over,
/// with arguments or without, and so is an easy one whose arguments cannot be used: nothing runs.
#[test_case::test_case(Provider::OpenAi)]
#[test_case::test_case(Provider::Qwen)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hard_or_unusable_call_hands_over_and_runs_nothing(provider: Provider) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    let calls = [
        ("call_0", "open_app", None),
        ("call_1", "close_window", Some("{\"bundle_id\": ")),
        ("call_2", "browser_action", Some("{\"action\": \"fly\"}")),
        ("call_3", "open_file", None),
        ("call_4", "media_control", Some("{\"action\": 3}")),
        ("call_5", "look_at_screen", Some("{}")),
        ("call_6", "schedule", Some("{\"action\": \"create\"}")),
        ("call_7", "play_game", Some("{}")),
    ];
    for (index, (id, name, arguments)) in calls.into_iter().enumerate() {
        if matches!(
            name,
            "browser_action" | "open_file" | "look_at_screen" | "schedule"
        ) {
            let offered = voice.offered(name).await;
            let fields = offered["parameters"]["properties"].as_object().unwrap();
            assert_eq!(fields.keys().collect::<Vec<_>>(), vec!["request"], "{name}");
        }
        let slow = slow_thinking_answers(&api, id).await;
        let asked = format!("Please do thing number {index}.");
        voice.user_says(&asked, written(id, name, arguments.map(str::to_string)));
        let told = voice.result_of(id).await;
        assert!(told.contains("No work has started yet"), "{name}: {told}");
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some())
        })
        .await;
        let read = json!(slow.single_request().input()).to_string();
        assert!(read.contains(&format!("<input>{asked}</input>")), "{read}");
        assert_eq!(
            read.contains(&format!("Voice reached for {name}.")),
            name != "play_game",
            "{read}"
        );
        assert!(!read.contains(" ran"), "{read}");
        assert_eq!(slow_requests(&api).await, index + 1);
    }
    close(&test.codex).await?;
    Ok(())
}

/// Pausing the music, opening an app and closing a window run at once, without slow thinking, and
/// voice is told to use them only for a request that asks for nothing more.
#[test_case::test_case(Provider::OpenAi, "Pause the music.", "media_control")]
#[test_case::test_case(Provider::Qwen, "Pause the music.", "media_control")]
#[test_case::test_case(Provider::OpenAi, "Open Notes.", "open_app")]
#[test_case::test_case(Provider::Qwen, "Open Notes.", "open_app")]
#[test_case::test_case(Provider::OpenAi, "Close this window.", "close_window")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_easy_action_runs_at_once(
    provider: Provider,
    asked: &str,
    name: &'static str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    let description = voice.offered(name).await["description"].to_string();
    assert!(description.contains("entire request"), "{description}");
    let arguments = if name == "media_control" {
        json!({ "action": "pause" })
    } else {
        json!({ "bundle_id": "com.apple.Notes" })
    };
    voice.user_says(asked, calling("call_easy", name, arguments));
    let result = voice.result_of("call_easy").await;
    assert!(result.contains(&format!("{name} ran")), "{result}");
    assert_eq!(slow_requests(&api).await, 0);
    close(&test.codex).await?;
    Ok(())
}

/// The time and the state of background work are voice's to say at once.
#[test_case::test_case(Provider::OpenAi, "clock__curr_time", "Current time")]
#[test_case::test_case(Provider::Qwen, "clock__curr_time", "Current time")]
#[test_case::test_case(Provider::OpenAi, "manage_delegation", "Hold the turn")]
#[test_case::test_case(Provider::Qwen, "manage_delegation", "Hold the turn")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_time_and_status_stay_with_voice(
    provider: Provider,
    name: &'static str,
    says: &str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(provider).await;
    let (test, adapters) = listening(&api, &voice).await?;
    codex_works(&test, &adapters, "Hold the turn").await;
    let arguments = if name == "manage_delegation" {
        json!({ "action": "status" })
    } else {
        json!({})
    };
    voice.user_says("How is it going?", calling("call_direct", name, arguments));
    let told = voice.result_of("call_direct").await;
    assert!(told.contains(says), "{told}");
    assert_eq!(slow_requests(&api).await, 0);
    close(&test.codex).await?;
    Ok(())
}

/// A reminder asked for by voice: slow thinking proposes it, nothing is kept, and the user's yes
/// keeps it, whichever tool voice answers the yes with.
#[test_case::test_case(Provider::OpenAi, "schedule")]
#[test_case::test_case(Provider::OpenAi, "resolve_request")]
#[test_case::test_case(Provider::OpenAi, "think_deeper")]
#[test_case::test_case(Provider::Qwen, "schedule")]
#[test_case::test_case(Provider::Qwen, "resolve_request")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_yes_keeps_a_proposed_reminder(
    provider: Provider,
    answers_with: &'static str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(provider).await;
    let (test, _adapters) = listening(&api, &voice).await?;
    let kept = || {
        codex_scheduler::JobStore::new(test.codex_home_path().join("schedules"))
            .list()
            .unwrap()
            .into_iter()
            .map(|job| job.name)
            .collect::<Vec<_>>()
    };
    let turn_over = || async {
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(done) if done.last_agent_message.is_some())
        })
        .await;
    };
    let reminder = json!({
        "action": "create",
        "name": "Stretch",
        "when": { "kind": "in", "duration": "1h" },
        "reminder": "Stretch",
    });
    slow_thinking_calls(&api, "remind", "schedule", reminder).await;
    slow_thinking_answers(&api, "asks").await;
    voice.user_says(
        "Remind me to stretch in an hour.",
        calling("call_remind", "schedule", json!({ "action": "create" })),
    );
    turn_over().await;
    assert_spoken(&voice, &["Done."]).await;
    assert_eq!(kept(), Vec::<String>::new());

    let confirm = json!({ "action": "confirm", "proposal_id": "remind" });
    slow_thinking_calls(&api, "confirm", "schedule", confirm).await;
    slow_thinking_answers(&api, "kept").await;
    voice.user_says(
        "Yes, please.",
        calling(
            "call_yes",
            answers_with,
            json!({ "decision": "approve_once", "proposal_id": "remind" }),
        ),
    );
    turn_over().await;
    assert_eq!(kept(), vec!["Stretch".to_string()]);
    assert_eq!(slow_requests(&api).await, 4);
    close(&test.codex).await?;
    Ok(())
}

/// A tool of voice's own that fails leads to a report that calls no tools, and a connection
/// that replaces this one before the report asks for it just so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnecting_keeps_the_pending_report_tool_free() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let voice = VoiceModel::serve(Provider::OpenAi).await;
    let (test, adapters) = listening(&api, &voice).await?;
    codex_works(&test, &adapters, "Run echo hello").await;
    record_when(&test, &adapters, "the waiting request", |record| {
        record.pending.len() == 1
    })
    .await;
    let silent = Arc::clone(&voice.silent);
    voice.user_says(
        "Yes, allow it.",
        Box::new(move |_| {
            silent.store(true, std::sync::atomic::Ordering::SeqCst);
            vec![Call {
                id: "call_resolve",
                name: "resolve_request",
                arguments: Some(
                    json!({ "decision": "approve_once", "delegation_id": "none", "interaction_id": "none" })
                        .to_string(),
                ),
            }]
        }),
    );
    let report = |request: &Value| {
        request["type"] == "response.create"
            && request["response"]["tool_choice"] == "none"
            && request["response"]["tools"] == json!([])
    };
    voice.request("the report", report).await;
    start(&test.codex).await?;
    let again = eventually("the report on the new connection", || {
        voice
            .received
            .lock()
            .unwrap()
            .get(1)?
            .iter()
            .find(|request| request["type"] == "response.create")
            .cloned()
    })
    .await;
    assert!(report(&again), "{again}");
    close(&test.codex).await?;
    Ok(())
}
