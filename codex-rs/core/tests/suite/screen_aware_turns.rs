//! Screen-aware turns: with `realtime.screen_context` on, the reply to the user's own turn on a
//! voice that takes images carries every display's screenshot as one temporary item just before
//! the user's item, removed once the reply finishes or fails; nothing of it is recorded, and a
//! voice that cannot take images, such as Qwen, gets none.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use super::screen_history::rollout_text;
use super::thinking_modes::DISPLAYS;
use super::thinking_modes::SCREEN_CONTEXT_LINE;
use super::thinking_modes::desktop_extensions;
use anyhow::Result;
use codex_features::Feature;
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::on_request;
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

fn transcribed(item_id: &str, transcript: &str) -> Value {
    json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":item_id, "content_index":0, "transcript":transcript})
}

fn reply_calling(response_id: &str, calls: &[(&str, &str, Value)]) -> Vec<Value> {
    let mut events = vec![json!({"type":"response.created", "response":{"id":response_id}})];
    for (call_id, name, arguments) in calls {
        events.push(json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":format!("item_{call_id}"), "call_id":call_id, "name":name, "arguments":arguments.to_string()}}));
    }
    events.push(json!({"type":"response.done", "response":{"id":response_id}}));
    events
}

/// The next reply request answered with `events`, wherever it falls.
fn on_reply(events: Vec<Value>) -> Vec<Value> {
    on_request(json!({"type": "response.create"}), events)
}

/// Fast thinking on OpenAI voice with screen context on and the stand-in desktop.
async fn screen_aware(api: &wiremock::MockServer, ws: &WebSocketTestServer) -> Result<TestCodex> {
    let url = ws.uri().to_string();
    let mut builder = test_codex()
        .with_config(move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.realtime.screen_context = true;
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(desktop_extensions());
    builder.build_with_auto_env(api).await
}

/// Whether `body` creates an item holding a display screenshot.
fn creates_screens(body: &Value) -> bool {
    body["type"] == "conversation.item.create"
        && body.to_string().contains("Current display screenshot")
}

/// The `index`th screens item JT created, once it is sent.
async fn nth_screens(ws: &WebSocketTestServer, index: usize) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(screens) = ws
                .connections()
                .iter()
                .flatten()
                .map(core_test_support::responses::WebSocketRequest::body_json)
                .filter(creates_screens)
                .nth(index)
            {
                return screens;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for screens item {index}"))
}

/// The content the stand-in desktop's screens item carries: each display's label, then its
/// screenshot.
fn screens_content() -> Vec<Value> {
    DISPLAYS
        .into_iter()
        .flat_map(|(monitor, label, image_url)| {
            [
                json!({"type": "input_text", "text": format!("Current display screenshot monitor={monitor} label={label}")}),
                json!({"type": "input_image", "image_url": image_url}),
            ]
        })
        .collect()
}

/// The reply to the user's speech carries the screens, placed just before the user's item and
/// sent before the reply is asked for, with the step's context naming them; the reply to a tool's
/// result carries none; and nothing of them is recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screens_go_only_with_replies_to_the_users_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_screens"}}),
        committed("user_1"),
        transcribed("user_1", "Open Notes."),
    ]);
    connection[1] = on_reply(reply_calling(
        "r1",
        &[(
            "open_1",
            "open_app",
            json!({"bundle_id": "com.apple.Notes"}),
        )],
    ));
    connection[2] = on_reply(reply_calling("r2", &[]));
    let ws = start_websocket_server(vec![connection]).await;
    let test = screen_aware(&api, &ws).await?;
    start(&test.codex).await?;

    let first_reply =
        wait_for_matching_websocket_request(&ws, "the reply to the user", |request| {
            request.body_json()["type"] == "response.create"
        })
        .await;
    wait_for_matching_websocket_request(&ws, "the tool's result", |request| {
        let body = request.body_json();
        body["item"]["type"] == "function_call_output" && body["item"]["call_id"] == "open_1"
    })
    .await;
    // The reply to the result goes out after the result.
    let requests = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let requests = ws.single_connection();
            let replies = requests
                .iter()
                .filter(|request| request.body_json()["type"] == "response.create")
                .count();
            if replies >= 2 {
                return requests;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;

    let bodies = requests
        .iter()
        .map(core_test_support::responses::WebSocketRequest::body_json)
        .collect::<Vec<_>>();
    let screens = bodies
        .iter()
        .enumerate()
        .filter(|(_, body)| creates_screens(body))
        .collect::<Vec<_>>();
    assert_eq!(screens.len(), 1, "only the reply to the user: {bodies:#?}");
    let (screens_at, screens) = screens[0];
    // The user's speech is the conversation's first item, so the screens go at its start.
    assert_eq!(
        (
            screens["previous_item_id"].clone(),
            screens["item"]["type"].clone(),
            screens["item"]["role"].clone(),
            screens["item"]["content"].clone(),
        ),
        (
            json!("root"),
            json!("message"),
            json!("user"),
            Value::Array(screens_content()),
        )
    );
    let first_reply_at = bodies
        .iter()
        .position(|body| body["type"] == "response.create")
        .expect("the first reply request");
    assert!(screens_at < first_reply_at, "the screens go first");
    assert!(
        first_reply.body_json()["response"]["instructions"]
            .as_str()
            .is_some_and(|instructions| instructions.contains(SCREEN_CONTEXT_LINE)),
        "the step's context names the screens: {}",
        first_reply.body_json()
    );

    close(&test.codex).await?;
    let rollout = rollout_text(&test).await?;
    assert!(
        !rollout.contains("Current display screenshot"),
        "the screens are never recorded"
    );
    for (_, _, image_url) in DISPLAYS {
        let data = image_url.rsplit(',').next().unwrap_or_default();
        assert!(!rollout.contains(data), "no screenshot is saved");
    }
    ws.shutdown().await;
    Ok(())
}

/// The screens go once the reply they came with ends: after a finished reply and after a
/// failed one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screens_are_removed_after_the_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_screens"}}),
        committed("user_1"),
        transcribed("user_1", "What's on my screen?"),
    ]);
    // The user speaks again once the first reply has finished; the second reply fails.
    let mut finished = reply_calling("r1", &[]);
    finished.extend([committed("user_2"), transcribed("user_2", "And now?")]);
    let mut failed = reply_calling("r2", &[]);
    if let Some(done) = failed.last_mut() {
        done["response"]["status"] = json!("failed");
    }
    connection[1] = on_reply(finished);
    connection[2] = on_reply(failed);
    let ws = start_websocket_server(vec![connection]).await;
    let test = screen_aware(&api, &ws).await?;
    start(&test.codex).await?;

    for (index, reply) in ["finished", "failed"].into_iter().enumerate() {
        let screens = nth_screens(&ws, index).await;
        let item = screens["item"]["id"].clone();
        assert!(item.is_string(), "{screens}");
        wait_for_matching_websocket_request(&ws, "the screens removed", |request| {
            let body = request.body_json();
            body["type"] == "conversation.item.delete" && body["item_id"] == item
        })
        .await;
        eprintln!("the screens went after the {reply} reply");
    }

    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Qwen voice takes no images and cannot place an item before another: with screen context on,
/// its replies carry no screens and its steps' context names none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_qwen_no_screens_are_attached() -> Result<()> {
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
    let mut builder = test_codex()
        .with_home(home)
        .with_config({
            let realtime_base_url = realtime_server.uri().to_string();
            move |config| {
                config.service_providers.voice = Some("qwen".to_string());
                config.experimental_qwen_realtime_ws_base_url = Some(realtime_base_url);
                config.realtime.screen_context = true;
                config
                    .features
                    .disable(Feature::FullToolSet)
                    .expect("test config should allow FullToolSet override");
            }
        })
        .with_extensions(desktop_extensions());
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
    let sent = requests
        .iter()
        .map(|request| request.body_json().to_string())
        .collect::<Vec<_>>();
    assert!(
        !sent
            .iter()
            .any(|body| body.contains("Current display screenshot")
                || DISPLAYS
                    .iter()
                    .any(|(_, _, image_url)| body.contains(image_url))),
        "no screens on Qwen: {sent:#?}"
    );
    // The step's settings went with the reply, and they name no screens.
    assert!(
        sent.iter().any(|body| body.contains("session.update")),
        "{sent:#?}"
    );
    assert!(
        !sent.iter().any(|body| body.contains(SCREEN_CONTEXT_LINE)),
        "{sent:#?}"
    );
    realtime_server.shutdown().await;
    Ok(())
}

/// Slow thinking that takes the user's turn over from voice sees the screens the reply to that
/// turn carried, just before the user's words; the next turn sees none, and nothing saved them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_thinking_sees_the_screens_of_the_turn_it_took_over() -> Result<()> {
    use core_test_support::responses;
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = responses::mount_sse_sequence(
        &api,
        vec![
            responses::sse(vec![
                responses::ev_response_created("reasoning"),
                responses::ev_assistant_message("answer", "Notes is open."),
                responses::ev_completed("reasoning"),
            ]),
            responses::sse(vec![
                responses::ev_response_created("later"),
                responses::ev_assistant_message("later_answer", "It was Notes."),
                responses::ev_completed("later"),
            ]),
        ],
    )
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_screens"}}),
        committed("user_1"),
        transcribed("user_1", "What's on my screen?"),
    ]);
    let mut handover = reply_calling("r1", &[("deeper", "think_deeper", json!({}))]);
    if let Some(done) = handover.last_mut() {
        done["response"]["output"] = json!([{
            "type":"function_call", "name":"think_deeper", "call_id":"deeper"
        }]);
    }
    connection[1] = on_reply(handover);
    let ws = start_websocket_server(vec![connection]).await;
    let test = screen_aware(&api, &ws).await?;
    start(&test.codex).await?;

    core_test_support::wait_for_event(&test.codex, |event| {
        matches!(event, codex_protocol::protocol::EventMsg::TurnComplete(done) if done.last_agent_message.is_some())
    })
    .await;
    close(&test.codex).await?;
    test.submit_text_turn("What was it?").await?;

    let requests = reasoning.requests();
    assert_eq!(requests.len(), 2);
    let input = requests[0].input();
    let screens_at = input
        .iter()
        .position(|item| {
            item["role"] == "user"
                && item
                    .to_string()
                    .contains("Current display screenshot monitor=1 label=Built-in (main)")
        })
        .unwrap_or_else(|| panic!("the screens in slow thinking's request: {input:#?}"));
    let words_at = input
        .iter()
        .position(|item| {
            item["role"] == "user" && item.to_string().contains("What's on my screen?")
        })
        .unwrap_or_else(|| panic!("the user's words: {input:#?}"));
    assert!(
        screens_at < words_at,
        "the screens go before the user's words: {input:#?}"
    );
    let screens = input[screens_at].to_string();
    for (monitor, label, image_url) in DISPLAYS {
        assert!(
            screens.contains(&format!(
                "Current display screenshot monitor={monitor} label={label}"
            )) && screens.contains(image_url),
            "{screens}"
        );
    }

    let later = requests[1].body_json().to_string();
    assert!(!later.contains("Current display screenshot"), "{later}");
    let rollout = rollout_text(&test).await?;
    assert!(!rollout.contains("Current display screenshot"));
    for (_, _, image_url) in DISPLAYS {
        let data = image_url.rsplit(',').next().unwrap_or_default();
        assert!(!later.contains(data) && !rollout.contains(data));
    }
    ws.shutdown().await;
    Ok(())
}
