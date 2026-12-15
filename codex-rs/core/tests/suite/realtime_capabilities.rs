use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_core::CodexThread;
use codex_core::StartThreadOptions;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_login::CodexAuth;
use codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolResponse;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::realtime::RealtimeItemContent;
use codex_protocol::realtime::RealtimeTranscriptRole;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

/// The shared tools these voice tests call.
const VOICE_TOOLS: &[&str] = &[
    "lookup",
    "quasar_ping",
    "request_permissions",
    "request_user_input",
    "refreshing_tool",
];

struct RefreshingTool {
    refreshed: bool,
    catalog_changed: Arc<AtomicBool>,
}

impl codex_extension_api::ToolContributor for RefreshingTool {
    fn tools(
        &self,
        _: &codex_extension_api::ExtensionData,
        _: &codex_extension_api::ExtensionData,
    ) -> Vec<Arc<dyn for<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>>>> {
        vec![Arc::new(Self {
            refreshed: self.catalog_changed.load(Ordering::SeqCst),
            catalog_changed: Arc::clone(&self.catalog_changed),
        })]
    }
}

impl<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>> for RefreshingTool {
    fn tool_name(&self) -> codex_tools::ToolName {
        codex_tools::ToolName::plain("refreshing_tool")
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        codex_tools::ToolSpec::Function(codex_tools::FunctionTool {
            name: "refreshing_tool".to_string(),
            description: if self.refreshed {
                "Updated catalog."
            } else {
                "Initial catalog."
            }
            .to_string(),
            strict: true,
            deferred: false,
            output_schema: None,
            parameters: codex_tools::JsonSchema::object(
                Default::default(),
                Some(Vec::new()),
                Some(false.into()),
            ),
        })
    }

    fn handle<'a>(&'a self, _: codex_tools::ToolCall<'call>) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async move {
            self.catalog_changed.store(true, Ordering::SeqCst);
            Ok(Box::new(codex_tools::JsonToolOutput::new(
                json!({"refreshed": self.refreshed}),
            )) as Box<dyn codex_tools::ToolOutput>)
        })
    }
}

pub(super) fn script(events: Vec<Value>) -> Vec<Vec<Value>> {
    let mut script = vec![events];
    script.extend(vec![Vec::new(); 64]);
    script
}

pub(super) fn call(name: &str, call_id: &str, arguments: Value) -> Vec<Value> {
    vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":format!("item_{call_id}"), "call_id":call_id, "name":name, "arguments":arguments.to_string()}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ]
}

pub(super) async fn start(thread: &CodexThread) -> Result<()> {
    thread
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
            realtime_session_id: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: Some(Some("You are JT.".to_string())),
        }))
        .await?;
    wait_for_event(thread, |event| {
        matches!(event, EventMsg::RealtimeConversationStarted(_))
    })
    .await;
    Ok(())
}

pub(super) async fn close(thread: &CodexThread) -> Result<()> {
    thread.submit(Op::RealtimeConversationClose).await?;
    wait_for_event(thread, |event| {
        matches!(event, EventMsg::RealtimeConversationClosed(_))
    })
    .await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_calls_refresh_the_advertised_and_executed_capabilities() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(call("refreshing_tool", "refresh_1", json!({})));
    connection[3] = call("refreshing_tool", "refresh_2", json!({}));
    let ws = start_websocket_server(vec![connection]).await;
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.tool_contributor(Arc::new(RefreshingTool {
        refreshed: false,
        catalog_changed: Arc::new(AtomicBool::new(false)),
    }));
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_extensions(Arc::new(extensions.build()))
        .with_config({
            let url = ws.uri().to_string();
            move |config| config.experimental_realtime_ws_base_url = Some(url)
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let result = wait_for_matching_websocket_request(&ws, "refreshed tool result", |request| {
        request.body_json()["item"]["call_id"] == "refresh_2"
    })
    .await;
    let output: Value =
        serde_json::from_str(result.body_json()["item"]["output"].as_str().unwrap())?;
    assert_eq!(output, json!({"refreshed": true}));
    let requests = ws.connections();
    let advertised = requests[0][1].body_json();
    let tool = advertised["session"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "refreshing_tool")
        .expect("refreshed tool advertised");
    assert_eq!(tool["description"], "Updated catalog.");
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_removes_replayed_history_after_installing_its_summary() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let summary = core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_assistant_message(
                "summary",
                "The old fact is violet.",
            ),
            core_test_support::responses::ev_completed("summary_response"),
        ]),
    )
    .await;
    let mut replay = script(vec![]);
    // The session update and four replayed items precede this usage report.
    replay[4] = vec![json!({"type":"response.done", "response":{
        "id":"reply", "status":"completed", "usage":{"total_tokens":20_001}
    }})];
    let ws = start_websocket_server(vec![script(vec![]), replay]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| config.experimental_realtime_ws_base_url = Some(url)
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    for text in [
        "Remember violet.",
        "Remember copper.",
        "Keep this recent.",
        "Keep this too.",
    ] {
        test.codex
            .submit(Op::RealtimeConversationText(ConversationTextParams {
                text: text.to_string(),
                role: ConversationTextRole::User,
                request_response: false,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            }))
            .await?;
        wait_for_matching_websocket_request(&ws, "recorded text", |request| {
            request.body_json()["item"]["content"][0]["text"] == format!("[USER] {text}")
        })
        .await;
    }
    close(&test.codex).await?;
    start(&test.codex).await?;
    ws.wait_for_request(/*connection_index*/ 1, /*request_index*/ 4)
        .await;
    let old_id = ws.connections()[1][1].body_json()["item"]["id"].clone();
    wait_for_matching_websocket_request(&ws, "compacted replay deletion", |request| {
        let body = request.body_json();
        body["type"] == "conversation.item.delete" && body["item_id"] == old_id
    })
    .await;
    let requests = ws.connections()[1]
        .iter()
        .map(core_test_support::responses::WebSocketRequest::body_json)
        .collect::<Vec<_>>();
    let summary_index = requests
        .iter()
        .position(|body| {
            body["type"] == "conversation.item.create"
                && body["previous_item_id"] == "root"
                && body["item"]["role"] == "system"
        })
        .expect("summary installed");
    let delete_index = requests
        .iter()
        .position(|body| body["type"] == "conversation.item.delete")
        .expect("prefix removed");
    assert!(summary_index < delete_index);
    for retained in &requests[3..5] {
        assert!(
            !requests
                .iter()
                .any(|body| body["type"] == "conversation.item.delete"
                    && body["item_id"] == retained["item"]["id"])
        );
    }
    summary.single_request();
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// With Claude as the reasoning brain, voice summaries still go to their own provider.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_summaries_use_their_own_provider_beside_claude() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let claude = start_mock_server().await;
    let summary = core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_assistant_message(
                "summary",
                "The old fact is violet.",
            ),
            core_test_support::responses::ev_completed("summary_response"),
        ]),
    )
    .await;
    let mut replay = script(vec![]);
    replay[4] = vec![json!({"type":"response.done", "response":{
        "id":"reply", "status":"completed", "usage":{"total_tokens":20_001}
    }})];
    let ws = start_websocket_server(vec![
        script(call("refreshing_tool", "summary_tool", json!({}))),
        replay,
    ])
    .await;
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.tool_contributor(Arc::new(RefreshingTool {
        refreshed: false,
        catalog_changed: Arc::new(AtomicBool::new(false)),
    }));
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_extensions(Arc::new(extensions.build()))
        .with_config({
            let url = ws.uri().to_string();
            let claude_url = claude.uri();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                // The summary provider is this test's stand-in OpenAI server, never the real API.
                config
                    .model_providers
                    .insert("summary".to_string(), config.model_provider.clone());
                config.service_providers.voice_summary = Some("summary".to_string());
                config.model_provider_id = "anthropic".to_string();
                config.model_provider = codex_model_provider_info::ModelProviderInfo {
                    base_url: Some(claude_url),
                    ..codex_model_provider_info::ModelProviderInfo::create_anthropic_provider()
                };
                config.model = Some("claude-sonnet-5-5".to_string());
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    wait_for_matching_websocket_request(&ws, "tool result before summary", |request| {
        request.body_json()["item"]["call_id"] == "summary_tool"
    })
    .await;
    for text in [
        "Remember violet.",
        "Remember copper.",
        "Keep this recent.",
        "Keep this too.",
    ] {
        test.codex
            .submit(Op::RealtimeConversationText(ConversationTextParams {
                text: text.to_string(),
                role: ConversationTextRole::User,
                request_response: false,
                client_id: None,
                expected_connection_id: None,
                attachments: Vec::new(),
            }))
            .await?;
        wait_for_matching_websocket_request(&ws, "recorded text", |request| {
            request.body_json()["item"]["content"][0]["text"] == format!("[USER] {text}")
        })
        .await;
    }
    close(&test.codex).await?;
    start(&test.codex).await?;
    wait_for_matching_websocket_request(&ws, "summary installed", |request| {
        let body = request.body_json();
        body["type"] == "conversation.item.create"
            && body["previous_item_id"] == "root"
            && body["item"]["role"] == "system"
    })
    .await;
    let request = summary.single_request();
    assert_eq!(request.body_json()["model"], json!("gpt-6-luna"));
    // Summarizing for voice preserves its own conversation and tool results, even though
    // the summary is written by a text model with a reasoning origin.
    assert_eq!(
        request
            .function_call_output_text("summary_tool")
            .map(|text| serde_json::from_str::<Value>(&text).unwrap()),
        Some(json!({"refreshed": false}))
    );
    assert!(
        claude
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty()
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_knows_what_a_conversation_compaction_summarised() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let responses = core_test_support::responses::mount_sse_sequence(
        &api,
        vec![
            core_test_support::responses::sse(vec![
                core_test_support::responses::ev_assistant_message("reply", "Noted."),
                core_test_support::responses::ev_completed("reply_response"),
            ]),
            core_test_support::responses::sse(vec![
                json!({"type":"response.output_item.done", "item":{
                    "type":"compaction", "encrypted_content":"ENCRYPTED_COMPACTION"
                }}),
                core_test_support::responses::ev_completed("compaction_response"),
            ]),
        ],
    )
    .await;
    let ws = start_websocket_server(vec![script(vec![])]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_auth(CodexAuth::from_api_key("test-access-token"))
        .with_config({
            let url = ws.uri().to_string();
            move |config| config.experimental_realtime_ws_base_url = Some(url)
        });
    let test = builder.build_with_auto_env(&api).await?;
    test.submit_text_turn("Remember aubergine.").await?;
    test.codex.submit(Op::Compact).await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert_eq!(responses.requests().len(), 2);

    start(&test.codex).await?;

    // The compaction reaches voice as its plain summary, as any other model reads it.
    let summary = format!(
        "{}\n{}",
        codex_prompts::SUMMARY_PREFIX,
        core_test_support::responses::DEFAULT_COMPACTION_SUMMARY
    );
    wait_for_matching_websocket_request(&ws, "replayed compaction summary", |request| {
        let body = request.body_json();
        body["type"] == "conversation.item.create" && body["item"]["content"][0]["text"] == summary
    })
    .await;
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn executes_directly_and_restores_recorded_context_after_restart() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut events = call("lookup", "lookup_1", json!({"value":"violet"}));
    events.insert(1, json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"voice_1", "transcript":"Use the violet project."}));
    let ws = start_websocket_server(vec![script(events), script(vec![])]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    test.session_configured = started.session_configured;
    start(&test.codex).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, "lookup_1");
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "RT_CAPABILITY_OK".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    let output = wait_for_matching_websocket_request(&ws, "command result", |request| {
        request.body_json()["item"]["call_id"] == "lookup_1"
    })
    .await;
    assert!(
        output.body_json()["item"]["output"]
            .as_str()
            .unwrap()
            .contains("RT_CAPABILITY_OK")
    );
    wait_for_matching_websocket_request(&ws, "result continuation", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Remember the blue notebook.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let typed = wait_for_matching_websocket_request(&ws, "typed input", |request| {
        request.body_json()["item"]["content"][0]["text"] == "[USER] Remember the blue notebook."
    })
    .await
    .body_json()["item"]
        .clone();
    close(&test.codex).await?;
    let mut resumed_builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let resumed = resumed_builder.restart(&api, &test).await?;
    start(&resumed.codex).await?;
    ws.wait_for_request(/*connection_index*/ 1, /*request_index*/ 2)
        .await;
    let items = ws.connections()[1]
        .iter()
        .filter_map(|request| {
            let body = request.body_json();
            (body["type"] == "conversation.item.create").then(|| body["item"].clone())
        })
        .collect::<Vec<_>>();
    // A new session gets what was said and typed, never the call and its result.
    assert_eq!(
        items
            .iter()
            .map(|item| item["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["message", "message"]
    );
    assert_eq!(
        items[0]["content"][0]["text"],
        "[USER] Use the violet project."
    );
    // The typed message replays exactly as it was sent live.
    assert_eq!(items[1], typed);
    assert!(
        api.received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| !request.url.path().ends_with("/responses"))
    );
    close(&resumed.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dynamic_call_finishes_after_close_and_returns_through_retained_waiter() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![
        script(call("lookup", "dynamic_1", json!({"value":"violet"}))),
        script(vec![]),
    ])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    start(&thread).await?;
    let request = wait_for_event_match(&thread, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, "dynamic_1");
    close(&thread).await?;
    thread
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "Violet result.".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    wait_for_event(&thread, |event| {
        matches!(event, EventMsg::DynamicToolCallResponse(_))
    })
    .await;
    // The retained waiter records the result asynchronously; wait until history holds it.
    core_test_support::wait_for_recorded_entry(&thread, |entry| {
        matches!(
            &entry.body,
            codex_history::entry::EntryBody::ToolResult(result)
                if result.call_id.as_deref() == Some("dynamic_1")
        )
    })
    .await;
    // Voice on again replays what was said and typed, never the call and its result.
    start(&thread).await?;
    thread
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Back again.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    wait_for_matching_websocket_request(&ws, "typed input", |request| {
        request.body_json()["item"]["content"][0]["text"] == "[USER] Back again."
    })
    .await;
    // The result the closed session never got reaches the next one as its outcome note: first,
    // or as soon as it reaches the conversation when that is after voice came back.
    wait_for_matching_websocket_request(&ws, "the outcome note", |request| {
        let body = request.body_json();
        body["item"]["role"] == "system"
            && body["item"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| {
                    text.contains("[done] lookup") && text.contains("Violet result.")
                })
    })
    .await;
    assert!(!ws.connections()[1].iter().any(|request| {
        matches!(
            request.body_json()["item"]["type"].as_str(),
            Some("function_call" | "function_call_output")
        )
    }));
    close(&thread).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_input_gets_a_response_while_the_user_input_waiter_is_preserved() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut events = call(
        "request_user_input",
        "question_1",
        json!({"questions":[{
            "id":"color", "header":"Color", "question":"Which color?", "options":[
                {"label":"Blue", "description":"Use blue."}, {"label":"Green", "description":"Use green."}
            ]
        }]}),
    );
    events.push(json!({"type":"input_audio_buffer.speech_started", "item_id":"voice_interrupt"}));
    events.push(json!({"type":"response.cancelled", "response":{"id":"r1"}}));
    events.push(json!({"type":"input_audio_buffer.speech_stopped", "item_id":"voice_interrupt"}));
    let mut requests = script(events);
    // Requests: session.update, the typed input, then its response.create.
    requests[2] = vec![
        json!({"type":"response.created", "response":{"id":"r2"}}),
        json!({"type":"response.done", "response":{"id":"r2"}}),
    ];
    let ws = start_websocket_server(vec![requests]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                config.experimental_request_user_input_enabled = true;
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Use my answer when it arrives.".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    wait_for_matching_websocket_request(&ws, "response to typed input", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: serde_json::from_value(json!({"answers":{"color":{"answers":["Blue"]}}}))?,
        })
        .await?;
    let result = wait_for_matching_websocket_request(&ws, "answer result", |request| {
        request.body_json()["item"]["call_id"] == "question_1"
    })
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(result.body_json()["item"]["output"].as_str().unwrap())?,
        json!({"answers":{"color":{"answers":["Blue"]}}})
    );
    let continuation = ws
        .wait_for_request(/*connection_index*/ 0, /*request_index*/ 5)
        .await;
    assert_eq!(continuation.body_json()["type"], "response.create");
    assert_eq!(
        ws.connections()[0]
            .iter()
            .filter_map(|request| {
                let body = request.body_json();
                match body["type"].as_str()? {
                    "response.create" => Some("response.create".to_string()),
                    "conversation.item.create" => Some(
                        body["item"]["role"]
                            .as_str()
                            .or(body["item"]["type"].as_str())?
                            .to_string(),
                    ),
                    _ => None,
                }
            })
            .collect::<Vec<_>>(),
        vec![
            "user",
            "response.create",
            "function_call_output",
            "response.create"
        ]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_from_one_response_continue_once_with_every_result() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut events = call("lookup", "lookup_1", json!({"value":"violet"}));
    events.insert(3, json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_lookup_2", "call_id":"lookup_2", "name":"lookup", "arguments":json!({"value":"amber"}).to_string()}}));
    let ws = start_websocket_server(vec![script(events)]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    start(&thread).await?;
    for _ in 0..2 {
        let request = wait_for_event_match(&thread, |event| match event {
            EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
            _ => None,
        })
        .await;
        thread
            .submit(Op::DynamicToolResponse {
                id: request.call_id,
                response: DynamicToolResponse {
                    content_items: vec![DynamicToolCallOutputContentItem::InputText {
                        text: "Lookup result.".to_string(),
                    }],
                    success: true,
                },
            })
            .await?;
    }
    wait_for_matching_websocket_request(&ws, "single continuation", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let mut sent = ws.connections()[0]
        .iter()
        .filter_map(|request| {
            let body = request.body_json();
            match body["type"].as_str()? {
                "response.create" => Some("response.create".to_string()),
                "conversation.item.create" => Some(body["item"]["call_id"].as_str()?.to_string()),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    // The two results may be sent in either order; the continuation must follow both.
    let results = sent.len().saturating_sub(1);
    sent[..results].sort();
    assert_eq!(sent, vec!["lookup_1", "lookup_2", "response.create"]);
    close(&thread).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn result_arriving_mid_speech_is_reported_after_the_servers_response() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut events = call("lookup", "lookup_1", json!({"value":"violet"}));
    events.push(json!({"type":"input_audio_buffer.speech_started", "item_id":"voice_1"}));
    let mut requests = script(events);
    // Requests: session.update, the result's session.update, the result, then a typed note
    // that marks the request log. Only then does the user stop speaking, and the server
    // answers the utterance on its own.
    requests[3] = vec![
        json!({"type":"input_audio_buffer.speech_stopped", "item_id":"voice_1"}),
        json!({"type":"response.created", "response":{"id":"r2"}}),
        json!({"type":"response.done", "response":{"id":"r2"}}),
    ];
    let ws = start_websocket_server(vec![requests]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    start(&thread).await?;
    let request = wait_for_event_match(&thread, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    thread
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "Lookup result.".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    wait_for_matching_websocket_request(&ws, "lookup result", |request| {
        request.body_json()["item"]["call_id"] == "lookup_1"
    })
    .await;
    thread
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "A note while the user is still speaking.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    wait_for_matching_websocket_request(&ws, "held continuation", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    // Without the hold, the continuation would directly follow the result.
    assert_eq!(
        ws.connections()[0]
            .iter()
            .filter_map(|request| {
                let body = request.body_json();
                match body["type"].as_str()? {
                    "response.create" => Some("response.create".to_string()),
                    "conversation.item.create" => Some(
                        body["item"]["role"]
                            .as_str()
                            .or(body["item"]["type"].as_str())?
                            .to_string(),
                    ),
                    _ => None,
                }
            })
            .collect::<Vec<_>>(),
        vec!["function_call_output", "user", "response.create"]
    );
    close(&thread).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spoken_input_finishing_mid_reply_keeps_the_assistant_transcript_whole() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
        json!({"type":"response.output_text.delta", "delta":"The notebook "}),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"voice_1", "transcript":"Where is the notebook?"}),
        json!({"type":"response.output_text.delta", "delta":"is on the desk."}),
        json!({"type":"response.output_text.done", "text":"The notebook is on the desk."}),
    ])])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let mut segments = Vec::new();
    while segments.len() < 2 {
        let segment = wait_for_event_match(&test.codex, |event| match event {
            EventMsg::RealtimeConversationRealtime(event) => match &event.payload {
                RealtimeEvent::HistoryItemCompleted(item) => match &item.content {
                    RealtimeItemContent::TranscriptSegment { role, text, .. } => {
                        Some((*role, text.clone()))
                    }
                    RealtimeItemContent::RealtimeSessionStarted
                    | RealtimeItemContent::BemItemPromoted { .. }
                    | RealtimeItemContent::RealtimeSessionClosed { .. } => None,
                },
                _ => None,
            },
            _ => None,
        })
        .await;
        segments.push(segment);
    }
    assert_eq!(
        segments,
        vec![
            (
                RealtimeTranscriptRole::User,
                "Where is the notebook?".to_string()
            ),
            (
                RealtimeTranscriptRole::Assistant,
                "The notebook is on the desk.".to_string()
            ),
        ]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discovers_and_executes_a_deferred_namespaced_capability() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(call(
        "tool_search",
        "search_1",
        json!({"query":"quasar_ping", "limit":1}),
    ));
    connection[3] = call(
        "orbit__quasar_ping",
        "deferred_1",
        json!({"value":"violet"}),
    );
    let ws = start_websocket_server(vec![connection, script(vec![])]).await;
    let mut builder = test_codex()
        .with_config(|config| {
            super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS);
            super::realtime_conversation::expose_to_voice(config, &["tool_search"]);
        })
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    let thread = test.thread_manager.start_thread(StartThreadOptions {
        dynamic_tools:vec![DynamicToolSpec::Namespace(codex_protocol::dynamic_tools::DynamicToolNamespaceSpec {
            name:"orbit".to_string(), description:"Orbit tools.".to_string(), tools:vec![codex_protocol::dynamic_tools::DynamicToolNamespaceTool::Function(DynamicToolFunctionSpec {
                name:"quasar_ping".to_string(), description:"Look up a quasar.".to_string(),
                input_schema:json!({"type":"object", "properties":{"value":{"type":"string"}}}), defer_loading:true,
            })],
        })], ..StartThreadOptions::new(test.config.clone())
    }).await?.thread;
    start(&thread).await?;
    let request = wait_for_event_match(&thread, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, "deferred_1");
    let initial = ws.connections()[0][0].body_json();
    assert!(
        initial["session"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != "orbit__quasar_ping")
    );
    let updated = ws.connections()[0][1].body_json();
    assert!(
        updated["session"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "orbit__quasar_ping")
    );
    thread.submit(Op::DynamicToolResponse {
        id:request.call_id,
        response:DynamicToolResponse {content_items:vec![
            DynamicToolCallOutputContentItem::InputText {text:"QUASAR_OK".to_string()},
            DynamicToolCallOutputContentItem::InputImage {image_url:"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==".to_string()},
        ], success:true},
    }).await?;
    let result = wait_for_matching_websocket_request(&ws, "discovered tool result", |request| {
        request.body_json()["item"]["call_id"] == "deferred_1"
    })
    .await;
    assert_eq!(result.body_json()["item"]["output"], "QUASAR_OK");
    // Each result image goes as a user message named as that call's image.
    let image = wait_for_matching_websocket_request(&ws, "rich tool image", |request| {
        request.body_json()["item"]["content"][1]["type"] == "input_image"
    })
    .await;
    assert_eq!(
        image.body_json()["item"]["content"][0],
        json!({"type": "input_text", "text": "Tool result image call_id=deferred_1"})
    );
    assert!(
        image.body_json()["item"]["content"][1]["image_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/")
    );
    close(&thread).await?;
    start(&thread).await?;
    let restored = ws
        .wait_for_request(/*connection_index*/ 1, /*request_index*/ 0)
        .await;
    assert!(
        restored.body_json()["session"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "orbit__quasar_ping")
    );
    close(&thread).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_permission_waiter_accepts_a_realtime_grant() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let directory = tempfile::tempdir()?;
    let permissions = codex_protocol::request_permissions::RequestPermissionProfile {
        file_system: Some(
            codex_protocol::models::FileSystemPermissions::from_read_write_roots(
                Some(vec![]),
                Some(vec![codex_utils_absolute_path::AbsolutePathBuf::try_from(
                    directory.path(),
                )?]),
            ),
        ),
        ..Default::default()
    };
    let ws = start_websocket_server(vec![script(call(
        "request_permissions",
        "grant_1",
        json!({"reason":"Use the selected test folder", "permissions":permissions}),
    ))])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                config.permissions.approval_policy = codex_core::config::Constrained::allow_any(
                    codex_protocol::protocol::AskForApproval::OnRequest,
                );
                config
                    .features
                    .enable(Feature::RequestPermissionsTool)
                    .unwrap();
                config
                    .features
                    .enable(Feature::ExecPermissionApprovals)
                    .unwrap();
            }
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestPermissions(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    test.codex
        .submit(Op::RequestPermissionsResponse {
            id: request.call_id,
            response: codex_protocol::request_permissions::RequestPermissionsResponse {
                permissions: request.permissions,
                scope: codex_protocol::request_permissions::PermissionGrantScope::Session,
            },
        })
        .await?;
    let result = wait_for_matching_websocket_request(&ws, "permission result", |request| {
        request.body_json()["item"]["call_id"] == "grant_1"
    })
    .await;
    let result: Value =
        serde_json::from_str(result.body_json()["item"]["output"].as_str().unwrap())?;
    assert_eq!(result["scope"], "session");
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_execution_continues_beside_a_reasoning_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let normal = core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_assistant_message(
                "normal_message",
                "Normal turn finished.",
            ),
            core_test_support::responses::ev_completed("normal_response"),
        ]),
    )
    .await;
    let mut connection = script(call("lookup", "pending_1", json!({"value":"pending"})));
    // The first call's update, result, and continuation precede this explicit text append.
    connection[4] = call(
        "lookup",
        "lookup_after_normal",
        json!({"value":"after normal"}),
    );
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    test.session_configured = started.session_configured;
    start(&test.codex).await?;
    let pending = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) if request.call_id == "pending_1" => {
            Some(request.clone())
        }
        _ => None,
    })
    .await;
    // A reasoning turn runs to completion while voice's call waits; it does not cancel it.
    // One turn runs at a time: the typed turn runs in the turn voice's call started.
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Run a reasoning turn beside voice.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let completed = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnStarted(started) => panic!("a second turn started: {started:?}"),
        EventMsg::TurnComplete(done) => Some(done.turn_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(completed, pending.turn_id);
    test.codex
        .submit(Op::DynamicToolResponse {
            id: pending.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "PENDING_OK".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    let pending_result =
        wait_for_matching_websocket_request(&ws, "voice's own result", |request| {
            request.body_json()["item"]["call_id"] == "pending_1"
        })
        .await;
    assert!(
        pending_result.body_json()["item"]["output"]
            .as_str()
            .unwrap()
            .contains("PENDING_OK")
    );
    wait_for_matching_websocket_request(&ws, "continuation after the result", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Continue in Realtime.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) if request.call_id == "lookup_after_normal" => {
            Some(request.clone())
        }
        _ => None,
    })
    .await;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "AFTER_NORMAL_OK".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    let result = wait_for_matching_websocket_request(&ws, "new Realtime execution", |request| {
        request.body_json()["item"]["call_id"] == "lookup_after_normal"
    })
    .await;
    assert!(
        result.body_json()["item"]["output"]
            .as_str()
            .unwrap()
            .contains("AFTER_NORMAL_OK")
    );
    assert_eq!(normal.requests().len(), 1);
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_tool_call_does_not_abort_a_running_reasoning_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = core_test_support::responses::mount_sse_sequence(
        &api,
        vec![
            core_test_support::responses::sse(vec![
                core_test_support::responses::ev_response_created("reasoning_response"),
                core_test_support::responses::ev_function_call(
                    "reasoning_call",
                    "lookup",
                    &json!({"value":"reasoning"}).to_string(),
                ),
                core_test_support::responses::ev_completed("reasoning_response"),
            ]),
            core_test_support::responses::sse(vec![
                core_test_support::responses::ev_assistant_message(
                    "reasoning_message",
                    "Reasoning finished.",
                ),
                core_test_support::responses::ev_completed("reasoning_done"),
            ]),
        ],
    )
    .await;
    let ws = start_websocket_server(vec![script(call(
        "lookup",
        "voice_call",
        json!({"value":"voice"}),
    ))])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    test.session_configured = started.session_configured;
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Think it through.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let reasoning_call = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) if request.call_id == "reasoning_call" => {
            Some(request.clone())
        }
        _ => None,
    })
    .await;

    // Voice calls a tool while reasoning waits on its own.
    start(&test.codex).await?;
    let voice_call = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) if request.call_id == "voice_call" => {
            Some(request.clone())
        }
        EventMsg::TurnAborted(aborted) => panic!("reasoning was aborted: {aborted:?}"),
        EventMsg::TurnStarted(started) => panic!("voice started a second turn: {started:?}"),
        _ => None,
    })
    .await;
    // The call joins the running turn, as realtime work steers into it.
    assert_eq!(voice_call.turn_id, reasoning_call.turn_id);
    let answer = |text: &str| DynamicToolResponse {
        content_items: vec![DynamicToolCallOutputContentItem::InputText {
            text: text.to_string(),
        }],
        success: true,
    };
    test.codex
        .submit(Op::DynamicToolResponse {
            id: voice_call.call_id,
            response: answer("VOICE_OK"),
        })
        .await?;
    wait_for_matching_websocket_request(&ws, "voice's result", |request| {
        request.body_json()["item"]["call_id"] == "voice_call"
    })
    .await;
    // Voice closing leaves the reasoning turn running.
    close(&test.codex).await?;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: reasoning_call.call_id,
            response: answer("REASONING_OK"),
        })
        .await?;
    wait_for_event(&test.codex, |event| match event {
        EventMsg::TurnAborted(aborted) => panic!("reasoning was aborted: {aborted:?}"),
        EventMsg::TurnComplete(_) => true,
        _ => false,
    })
    .await;

    let requests = reasoning.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .function_call_output_text("reasoning_call")
            .is_some_and(|output| output.contains("REASONING_OK"))
    );
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_tool_call_does_not_reach_reasoning() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let normal = core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_assistant_message("normal_message", "Violet."),
            core_test_support::responses::ev_completed("normal_response"),
        ]),
    )
    .await;
    let ws = start_websocket_server(vec![script(call(
        "lookup",
        "lookup_1",
        json!({"value":"violet"}),
    ))])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    test.session_configured = started.session_configured;
    start(&test.codex).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) if request.call_id == "lookup_1" => {
            Some(request.clone())
        }
        _ => None,
    })
    .await;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "VIOLET".to_string(),
                }],
                success: true,
            },
        })
        .await?;
    wait_for_matching_websocket_request(&ws, "tool result", |request| {
        request.body_json()["item"]["call_id"] == "lookup_1"
    })
    .await;

    // Voice's tool call is its own: the next reasoning turn sees neither it nor its result.
    test.submit_turn("What did the lookup find?").await?;
    let body = normal.single_request().body_json();
    let voice_items: Vec<&Value> = body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["call_id"] == "lookup_1")
        .collect();
    assert_eq!(voice_items, Vec::<&Value>::new());

    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_tool_calls_run_in_the_proper_turn_they_start_or_join() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    // One voice response calls the tool twice.
    let mut events = call("lookup", "lookup_1", json!({"value":"violet"}));
    events.insert(
        3,
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_lookup_2", "call_id":"lookup_2", "name":"lookup", "arguments":json!({"value":"indigo"}).to_string()}}),
    );
    let ws = start_websocket_server(vec![script(events)]).await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    start(&test.codex).await?;

    // The first call starts a proper turn; the second joins it, as realtime work steers into
    // the running turn.
    let mut turns = Vec::new();
    let mut requests = Vec::new();
    while requests.is_empty() {
        match wait_for_event_match(&test.codex, |event| match event {
            EventMsg::TurnStarted(started) => Some(Ok(started.turn_id.clone())),
            EventMsg::DynamicToolCallRequest(request) => Some(Err(request.clone())),
            _ => None,
        })
        .await
        {
            Ok(turn_id) => turns.push(turn_id),
            Err(request) => requests.push(request),
        }
    }
    assert_eq!(turns.len(), 1);
    assert!(!turns[0].starts_with("auto-compact"));
    // Dynamic tools do not opt into parallel execution. The second call joins the turn,
    // but must wait for the first handler to finish before asking the client to run it.
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            wait_for_event_match(&test.codex, |event| match event {
                EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
                _ => None,
            }),
        )
        .await
        .is_err(),
        "nonparallel voice calls overlapped"
    );

    // The turn ends with its last call, including calls waiting at the execution gate.
    for index in 0..2 {
        let request = &requests[index];
        test.codex
            .submit(Op::DynamicToolResponse {
                id: request.call_id.clone(),
                response: DynamicToolResponse {
                    content_items: vec![DynamicToolCallOutputContentItem::InputText {
                        text: "found".to_string(),
                    }],
                    success: true,
                },
            })
            .await?;
        if index == 0 {
            requests.push(
                wait_for_event_match(&test.codex, |event| match event {
                    EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
                    EventMsg::TurnComplete(done) => {
                        panic!("turn ended before its last call: {done:?}")
                    }
                    EventMsg::TurnStarted(started) => panic!("a second turn started: {started:?}"),
                    _ => None,
                })
                .await,
            );
        }
    }
    assert!(requests.iter().all(|request| request.turn_id == turns[0]));
    let completed = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnComplete(completed) => Some(completed.turn_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(completed, turns[0]);
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupting_a_voice_turn_aborts_it() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(call(
        "lookup",
        "lookup_1",
        json!({"value":"violet"}),
    ))])
    .await;
    let mut builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let mut test = builder.build_with_auto_env(&api).await?;
    let started = test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![DynamicToolSpec::Function(DynamicToolFunctionSpec {
                name: "lookup".to_string(),
                description: "Look up a value.".to_string(),
                input_schema: json!({"type":"object", "properties":{"value":{"type":"string"}}}),
                defer_loading: false,
            })],
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?;
    test.codex.shutdown_and_wait().await?;
    test.codex = started.thread;
    start(&test.codex).await?;
    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::DynamicToolCallRequest(request) => Some(request.clone()),
        _ => None,
    })
    .await;

    assert!(
        test.codex
            .interrupt_realtime_execution(&request.turn_id)
            .await
    );
    let aborted = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::TurnAborted(aborted) => Some(aborted.clone()),
        _ => None,
    })
    .await;
    assert_eq!(aborted.turn_id.as_deref(), Some(request.turn_id.as_str()));
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
