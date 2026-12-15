//! Fast thinking's steps: JT asks for every voice reply itself, each reply is one answer or
//! one call, and a report calls no tools.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_features::Feature;
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

fn committed(item_id: &str) -> Value {
    json!({"type":"input_audio_buffer.committed", "item_id":item_id, "previous_item_id":null})
}

fn reply_calling(response_id: &str, calls: &[(&str, &str, Value)]) -> Vec<Value> {
    let mut events = vec![json!({"type":"response.created", "response":{"id":response_id}})];
    for (call_id, name, arguments) in calls {
        events.push(json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":format!("item_{call_id}"), "call_id":call_id, "name":name, "arguments":arguments.to_string()}}));
    }
    events.push(json!({"type":"response.done", "response":{"id":response_id}}));
    events
}

async fn fast_thinking(api: &wiremock::MockServer, ws: &WebSocketTestServer) -> Result<TestCodex> {
    let url = ws.uri().to_string();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("test config should allow FullToolSet override");
    });
    builder.build_with_auto_env(api).await
}

fn output_of(request: &core_test_support::responses::WebSocketRequest) -> String {
    request.body_json()["item"]["output"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_during_speech_stays_merged_after_a_tool_call() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_news"}}),
        json!({"type":"input_audio_buffer.speech_started", "item_id":"user", "audio_start_ms":0}),
    ]);
    // The background result's call and output arrive while the user speaks. Only then
    // does the provider finish the user's turn.
    connection[3] = vec![
        json!({"type":"input_audio_buffer.speech_stopped", "item_id":"user", "audio_end_ms":100}),
        committed("user"),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user", "content_index":0, "transcript":"Check the missing task."}),
    ];
    let mut calling = reply_calling(
        "checking",
        &[("check", "manage_delegation", json!({"action":"status"}))],
    );
    calling.last_mut().unwrap()["response"]["output"] = json!([{
        "type":"function_call", "name":"manage_delegation", "call_id":"check"
    }]);
    connection[4] = calling;
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let url = ws.uri().to_string();
    let adapters_path = adapters.path().to_path_buf();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config.executor_adapters_dir = Some(adapters_path);
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("fast thinking");
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    core_test_support::wait_for_event(&test.codex, |event| matches!(event,
        codex_protocol::protocol::EventMsg::RealtimeConversationRealtime(event)
        if matches!(event.payload, codex_protocol::protocol::RealtimeEvent::InputAudioSpeechStarted(_))
    )).await;
    let manager = codex_core::executor_manager(test.home.path(), Some(adapters.path()));
    std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    manager
        .delegate(codex_executor::DelegateRequest {
            call_id: None,
            call_arguments: None,
            executor: "codex".to_string(),
            conversation_id: Some(test.session_configured.thread_id.to_string()),
            cwd: test.cwd_path().to_path_buf(),
            instruction: "Wait for signal".to_string(),
            attachments: Vec::new(),
            strategy: codex_executor::Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::RefuseAll,
            env: Default::default(),
            agent: None,
        })
        .await?;
    wait_for_matching_websocket_request(&ws, "the check's result", |request| {
        request.body_json()["item"]["call_id"] == "check"
    })
    .await;
    let asked = std::cell::Cell::new(0);
    let after = wait_for_matching_websocket_request(&ws, "the answer after the check", |request| {
        if request.body_json()["type"] == "response.create" {
            asked.set(asked.get() + 1);
        }
        asked.get() == 2
    })
    .await;
    let requests = ws.single_connection();
    let first = requests
        .iter()
        .find(|request| request.body_json()["type"] == "response.create")
        .expect("the user's reply");
    assert_eq!(first.body_json()["response"]["tool_choice"], json!("auto"));
    for request in [first, &after] {
        assert!(
            request.body_json()["response"]["instructions"]
                .as_str()
                .is_some_and(|text| text.contains(codex_prompts::steps::merge_with_user()))
        );
    }
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// The provider does not reply by itself: JT asks for the reply to the user's speech, with the
/// step's rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jt_asks_for_the_reply_to_the_users_speech() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ])])
    .await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;

    // Listening, the provider stops its reply when the user speaks but never replies itself.
    let session = wait_for_matching_websocket_request(&ws, "session settings", |request| {
        request.body_json()["type"] == "session.update"
            && request.body_json()["session"]["audio"]["input"]["turn_detection"]
                ["interrupt_response"]
                == json!(true)
    })
    .await;
    let turn_detection = session.body_json()["session"]["audio"]["input"]["turn_detection"].clone();
    assert_eq!(turn_detection["create_response"], json!(false));

    let reply = wait_for_matching_websocket_request(&ws, "JT's reply request", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let response = reply.body_json()["response"].clone();
    assert_eq!(
        (
            response["tool_choice"].clone(),
            response["parallel_tool_calls"].clone()
        ),
        (json!("auto"), json!(false))
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// A second call in one reply gets an error result and never runs; the next reply follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_reply_runs_one_call() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let status = json!({"action":"status"});
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ]);
    connection[REPLY_REQUEST] = reply_calling(
        "r1",
        &[
            ("call_1", "manage_delegation", status.clone()),
            ("call_2", "manage_delegation", status),
        ],
    );
    let ws = start_websocket_server(vec![connection]).await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;

    let refused = wait_for_matching_websocket_request(&ws, "the refused call", |request| {
        request.body_json()["item"]["call_id"] == "call_2"
    })
    .await;
    assert!(
        output_of(&refused).contains("not run"),
        "{}",
        output_of(&refused)
    );
    let ran = wait_for_matching_websocket_request(&ws, "the call that ran", |request| {
        request.body_json()["item"]["call_id"] == "call_1"
    })
    .await;
    assert_eq!(output_of(&ran), "[]");
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn silence_is_also_subject_to_the_one_call_rule() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ]);
    connection[REPLY_REQUEST] = reply_calling(
        "r1",
        &[
            ("call_1", "manage_delegation", json!({"action":"status"})),
            ("silent_2", "remain_silent", json!({})),
        ],
    );
    connection[REPLY_REQUEST][2]["type"] = json!("conversation.item.done");
    let ws = start_websocket_server(vec![connection]).await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;
    let refused = wait_for_matching_websocket_request(&ws, "refused silence", |request| {
        request.body_json()["item"]["call_id"] == "silent_2"
    })
    .await;
    assert!(
        output_of(&refused).contains("not run"),
        "{}",
        output_of(&refused)
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcription_only_does_not_request_a_thinking_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_transcription"}}),
        committed("user_1"),
    ])])
    .await;
    let url = ws.uri().to_string();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config.realtime.session_type = codex_config::config_toml::RealtimeWsMode::Transcription;
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("test config");
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    core_test_support::wait_for_event(&test.codex, |event| matches!(event,
        codex_protocol::protocol::EventMsg::RealtimeConversationRealtime(event)
            if matches!(event.payload, codex_protocol::protocol::RealtimeEvent::InputAudioCommitted { .. })
    )).await;
    // Observe the connection for a bounded interval: no reply may follow committed dictation.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !ws.connections()
            .iter()
            .flatten()
            .any(|request| request.body_json()["type"] == "response.create")
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// `wait_for_user` ends the turn: its result asks for no reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_user_ends_the_turn_silently() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ]);
    connection[REPLY_REQUEST] = reply_calling("r1", &[("wait_1", "wait_for_user", json!({}))]);
    let ws = start_websocket_server(vec![connection]).await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;

    wait_for_matching_websocket_request(&ws, "wait_for_user's result", |request| {
        request.body_json()["item"]["call_id"] == "wait_1"
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let replies = ws
        .connections()
        .iter()
        .flat_map(|connection| connection.iter())
        .filter(|request| request.body_json()["type"] == "response.create")
        .count();
    assert_eq!(replies, 1, "only the reply to the user's speech");
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_for_the_user_stays_silent_after_reconnecting() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ]);
    let mut response = reply_calling("r1", &[("wait_1", "wait_for_user", json!({}))]);
    response.last_mut().unwrap()["response"]["output"] = json!([{
        "type":"function_call", "name":"wait_for_user", "call_id":"wait_1"
    }]);
    connection[REPLY_REQUEST] = response;
    let ws = start_websocket_server(vec![
        connection,
        script(vec![
            json!({"type":"session.updated", "session":{"id":"rt_reconnected"}}),
        ]),
    ])
    .await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;
    wait_for_matching_websocket_request(&ws, "wait_for_user's result", |request| {
        request.body_json()["item"]["call_id"] == "wait_1"
    })
    .await;
    start(&test.codex).await?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !ws.connections()[1]
            .iter()
            .any(|request| request.body_json()["type"] == "response.create")
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// The index of JT's first message after its reply request, whose batch the server answers
/// with the reply; found from the server's log.
const REPLY_REQUEST: usize = 2;

/// On Qwen, which takes no per-reply settings, the provider does not reply by itself and JT
/// sets the step's instructions and tools by a session update before it asks for the reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_qwen_each_reply_follows_a_session_update_with_its_step() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![script(vec![
        json!({"type": "session.updated", "session": {"id": "sess_qwen", "instructions": "x"}}),
        json!({"type": "input_audio_buffer.speech_started", "item_id": "item_u"}),
        json!({"type": "input_audio_buffer.speech_stopped", "item_id": "item_u"}),
        json!({"type": "input_audio_buffer.committed", "item_id": "item_u"}),
    ])])
    .await;
    let home = super::realtime_qwen::qwen_home()?;
    let mut builder = test_codex().with_home(home).with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_qwen_realtime_ws_base_url = Some(realtime_base_url);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    test.codex
        .submit(codex_protocol::protocol::Op::RealtimeConversationStart(
            codex_protocol::protocol::ConversationStartParams {
                model: Some("qwen3.8-omni-flash-realtime".to_string()),
                output_modality: codex_protocol::protocol::RealtimeOutputModality::Audio,
                include_startup_context: false,
                prompt: None,
                realtime_session_id: None,
                voice: None,
                input_mode: codex_protocol::protocol::RealtimeInputMode::AlwaysListening,
            },
        ))
        .await?;

    wait_for_matching_websocket_request(&realtime_server, "JT's reply request", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let requests = realtime_server.connections()[0].clone();
    let first = requests[0].body_json();
    assert_eq!(
        first["session"]["turn_detection"]["create_response"],
        json!(false)
    );
    let reply = requests
        .iter()
        .position(|request| request.body_json()["type"] == "response.create")
        .expect("a reply request");
    assert_eq!(
        requests[reply - 1].body_json()["type"],
        json!("session.update"),
        "the step's settings go just before the reply"
    );
    realtime_server.shutdown().await;
    Ok(())
}

/// Fast thinking says one short sentence and hands over in the same reply: the sentence is not
/// cut, and slow thinking starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preamble_and_think_deeper_in_one_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_response_created("reasoning"),
            core_test_support::responses::ev_assistant_message("answer", "It is noon."),
            core_test_support::responses::ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"What time is it in Tokyo?"}),
    ]);
    connection[REPLY_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_audio_transcript.done", "response_id":"r1", "item_id":"preamble", "transcript":"Let me check."}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_think", "call_id":"think_1", "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ];
    let ws = start_websocket_server(vec![connection]).await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;

    core_test_support::wait_for_event(&test.codex, |event| {
        matches!(event, codex_protocol::protocol::EventMsg::TurnComplete(done) if done.last_agent_message.is_some())
    })
    .await;
    assert_eq!(reasoning.requests().len(), 1, "slow thinking started");
    let cancels = ws
        .connections()
        .iter()
        .flat_map(|connection| connection.iter())
        .filter(|request| request.body_json()["type"] == "response.cancel")
        .count();
    assert_eq!(cancels, 0, "the preamble was not cut");
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[test_case::test_case("remain_silent")]
#[test_case::test_case("wait_for_user")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_thinkings_quiet_end_leaves_nothing_to_reask(tool: &str) -> Result<()> {
    use core_test_support::responses;
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = responses::mount_sse_once(
        &api,
        responses::sse(vec![
            responses::ev_response_created("reasoning"),
            responses::ev_function_call("quiet", tool, "{}"),
            responses::ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"Think about this silently."}),
    ]);
    let mut handover = reply_calling("r1", &[("deeper", "think_deeper", json!({}))]);
    handover.last_mut().expect("a scripted reply")["response"]["output"] = json!([{
        "type":"function_call", "name":"think_deeper", "call_id":"deeper"
    }]);
    connection[REPLY_REQUEST] = handover;
    let ws = start_websocket_server(vec![
        connection,
        script(vec![
            json!({"type":"session.updated", "session":{"id":"reconnected"}}),
        ]),
    ])
    .await;
    let test = fast_thinking(&api, &ws).await?;
    start(&test.codex).await?;
    core_test_support::wait_for_event(&test.codex, |event| {
        matches!(event, codex_protocol::protocol::EventMsg::TurnComplete(_))
    })
    .await;
    assert_eq!(reasoning.requests().len(), 1);
    wait_for_matching_websocket_request(&ws, "hand-over acknowledgement", |request| {
        request.body_json()["item"]["call_id"] == "deeper"
    })
    .await;
    start(&test.codex).await?;
    // As in the unanswered-input tests, observe the connection after it has gone quiet.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let connections = ws.connections();
    assert_eq!(connections.len(), 2);
    assert!(
        connections[1]
            .iter()
            .all(|request| request.body_json()["type"] != "response.create"),
        "a request answered silently must not be asked again: {:?}",
        connections[1]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Talking over JT's reply never stops background work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn barging_in_leaves_background_work_running() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let delegate = json!({ "instruction": "Wait for signal", "strategy": "execute" }).to_string();
    core_test_support::responses::mount_sse_once(
        &api,
        core_test_support::responses::sse(vec![
            core_test_support::responses::ev_response_created("reasoning"),
            core_test_support::responses::ev_function_call("delegated", "delegate", &delegate),
            core_test_support::responses::ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ]);
    // JT's reply starts speaking, and the user talks over it.
    connection[REPLY_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_audio_transcript.delta", "response_id":"r1", "item_id":"spoken", "delta":"The weather today"}),
        json!({"type":"input_audio_buffer.speech_started", "item_id":"user_2", "audio_start_ms":100}),
        json!({"type":"response.done", "response":{"id":"r1", "status":"cancelled"}}),
    ];
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let url = ws.uri().to_string();
    let adapters_path = adapters.path().to_path_buf();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config.executor_adapters_dir = Some(adapters_path);
        config
            .features
            .disable(Feature::FullToolSet)
            .expect("test config should allow FullToolSet override");
    });
    let test = builder.build_with_auto_env(&api).await?;
    // Slow thinking starts the work and its turn ends.
    test.submit_turn("Start the long job.").await?;
    start(&test.codex).await?;
    wait_for_matching_websocket_request(&ws, "the reply the user talks over", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let delegations = test.home.path().join("delegations");
    let record: Value = std::fs::read_dir(&delegations)?
        .filter_map(Result::ok)
        .find_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .expect("the delegation is recorded");
    assert_eq!(record["status"], json!("running"));
    std::fs::write(test.cwd_path().join("release-codex"), "go")?;
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Fast thinking offers the desktop tools, and each reply that offers them carries their
/// context and guidance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fast_thinking_offers_the_desktop_tools_with_their_context() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_steps"}}),
        committed("user_1"),
    ])])
    .await;
    let url = ws.uri().to_string();
    let mut builder = test_codex()
        .with_config(move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(super::thinking_modes::desktop_extensions());
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;

    let session = wait_for_matching_websocket_request(&ws, "session tools", |request| {
        request.body_json()["type"] == "session.update"
            && request.body_json()["session"]["tools"].is_array()
    })
    .await;
    let offered = session.body_json()["session"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect::<Vec<_>>();
    for tool in ["open_app", "close_window", "browser_action", "open_file"] {
        assert!(
            offered.iter().any(|name| name == tool),
            "{tool} offered: {offered:?}"
        );
    }
    // Finding files is slow thinking's alone.
    assert!(
        !offered.iter().any(|name| name == "find_files"),
        "find_files not offered: {offered:?}"
    );
    let reply = wait_for_matching_websocket_request(&ws, "JT's reply request", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let instructions = reply.body_json()["response"]["instructions"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        instructions.contains(super::thinking_modes::DESKTOP_CONTEXT),
        "{instructions}"
    );
    assert!(
        instructions.contains("## open_app(bundle_id)"),
        "{instructions}"
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
