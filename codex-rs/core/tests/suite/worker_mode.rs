//! The background agents' tasks (`computer_use`, `browser_use`) think in a worker mode: each
//! profile offers its fixed tools, called directly, and takes the steps its caller gives, with a
//! budget note from three quarters of them and a last step that can only finish.

use anyhow::Result;
use codex_core::StartThreadOptions;
use codex_core::TurnInputRequest;
use codex_core::TurnInputSubmission;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ResponseMock;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::streaming_sse::StreamingSseChunk;
use core_test_support::streaming_sse::start_streaming_sse_server;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::timeout;

/// The function tools a request offers, wherever the request carries them.
fn function_names(body: &Value) -> Vec<String> {
    match body {
        Value::Object(object) => {
            let own = (object.get("type") == Some(&json!("function")))
                .then(|| {
                    object
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .flatten();
            own.into_iter()
                .chain(object.values().flat_map(function_names))
                .collect()
        }
        Value::Array(items) => items.iter().flat_map(function_names).collect(),
        _ => Vec::new(),
    }
}

fn developer_texts(body: &Value) -> Vec<String> {
    body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["role"] == "developer")
        .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
        .filter_map(|content| content["text"].as_str().map(str::to_string))
        .collect()
}

/// Runs a task of `source` whose model answers with `responses`; returns what it was asked.
async fn run_task(
    source: InternalSessionSource,
    max_steps: Option<u16>,
    responses: Vec<String>,
) -> Result<ResponseMock> {
    let server = start_mock_server().await;
    let mock = mount_sse_sequence(&server, responses).await;
    let test = test_codex().build(&server).await?;
    let mut config = test.config.clone();
    config.worker_max_steps = max_steps;
    let task = test
        .thread_manager
        .start_thread(StartThreadOptions {
            session_source: Some(SessionSource::Internal(source)),
            ..StartThreadOptions::new(config)
        })
        .await?
        .thread;
    task.start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
        text: "Open the newest note.".to_string(),
        text_elements: Vec::new(),
    }]))
    .await?;
    wait_for_event(&task, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    Ok(mock)
}

fn finish(tool: &str, n: usize) -> String {
    sse(vec![
        ev_response_created(&format!("resp-{n}")),
        ev_function_call(
            &format!("result-{n}"),
            tool,
            &json!({"state": "completed", "message": "Done."}).to_string(),
        ),
        ev_completed(&format!("resp-{n}")),
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_agent_offers_its_own_tools_directly() -> Result<()> {
    skip_if_no_network!(Ok(()));
    for (source, result, absent) in [
        (
            InternalSessionSource::ComputerUse,
            "computer_use_result",
            "browser_use_result",
        ),
        (
            InternalSessionSource::BrowserUse,
            "browser_use_result",
            "computer_use_result",
        ),
    ] {
        let mock = run_task(source, None, vec![finish(result, 1)]).await?;
        let requests = mock.requests();
        assert_eq!(requests.len(), 1, "the result ends the task");
        let offered = function_names(&requests[0].body_json());
        assert!(offered.iter().any(|name| name == result), "{offered:?}");
        for never in [
            absent,
            "delegate",
            "manage_delegation",
            "think_deeper",
            "exec_command",
            "exec",
            "web_search",
            "read_file",
            "curr_time",
            "remain_silent",
        ] {
            assert!(
                !offered.iter().any(|name| name == never),
                "{never}: {offered:?}"
            );
        }
    }
    Ok(())
}

/// Failed actions go back to the model; after five in a row the last step offers only the
/// result and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_return_to_the_model_until_a_last_step_that_only_finishes() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let mut responses = (1..=5)
        .map(|n| {
            sse(vec![
                ev_response_created(&format!("resp-{n}")),
                ev_function_call(&format!("call-{n}"), "no_such_action", "{}"),
                ev_completed(&format!("resp-{n}")),
            ])
        })
        .collect::<Vec<_>>();
    responses.push(finish("computer_use_result", 6));
    let mock = run_task(InternalSessionSource::ComputerUse, None, responses).await?;
    let requests = mock.requests();
    assert_eq!(requests.len(), 6);
    for request in &requests[..5] {
        assert!(
            function_names(&request.body_json()).len() > 1
                || !developer_texts(&request.body_json())
                    .iter()
                    .any(|text| text.contains("last step"))
        );
    }
    let last = requests[5].body_json();
    assert_eq!(
        function_names(&last),
        vec!["computer_use_result".to_string()]
    );
    assert!(
        developer_texts(&last)
            .iter()
            .any(|text| text.contains("This is the task's last step"))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_warns_at_three_quarters_and_reserves_the_last_step() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let mut responses = (1..=3)
        .map(|n| {
            sse(vec![
                ev_response_created(&format!("resp-{n}")),
                ev_function_call(&format!("call-{n}"), "no_such_action", "{}"),
                ev_completed(&format!("resp-{n}")),
            ])
        })
        .collect::<Vec<_>>();
    responses.push(finish("browser_use_result", 4));
    let mock = run_task(InternalSessionSource::BrowserUse, Some(4), responses).await?;
    let requests = mock.requests();
    assert_eq!(requests.len(), 4);
    for (index, request) in requests[..3].iter().enumerate() {
        let has_warning = developer_texts(&request.body_json())
            .iter()
            .any(|text| text.contains("Budget:"));
        assert_eq!(has_warning, index == 2, "step {}", index + 1);
    }
    assert_eq!(
        function_names(&requests[3].body_json()),
        vec!["browser_use_result".to_string()]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_after_a_result_keeps_the_final_step_and_the_cap() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let mut observed = Vec::new();
    for max_steps in [2, 1] {
        let (release_response, response_gate) = oneshot::channel();
        let (server, _completions) = start_streaming_sse_server(vec![
            vec![StreamingSseChunk {
                gate: Some(response_gate),
                body: finish("computer_use_result", 1),
            }],
            vec![StreamingSseChunk {
                gate: None,
                body: finish("computer_use_result", 2),
            }],
        ])
        .await;
        let test = test_codex().build_with_streaming_server(&server).await?;
        let mut config = test.config.clone();
        config.worker_max_steps = Some(max_steps);
        let task = test
            .thread_manager
            .start_thread(StartThreadOptions {
                session_source: Some(SessionSource::Internal(InternalSessionSource::ComputerUse)),
                ..StartThreadOptions::new(config)
            })
            .await?
            .thread;
        let input = |text: &str| {
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }])
        };
        let started = task
            .start_or_steer_turn(input("Open the newest note."))
            .await?;
        let TurnInputSubmission::Started { turn_id } = started else {
            panic!("expected a new worker turn");
        };
        timeout(Duration::from_secs(10), server.wait_for_request_count(1)).await?;
        assert_eq!(
            task.start_or_steer_turn(input("Use the second newest note instead."))
                .await?,
            TurnInputSubmission::Steered { turn_id }
        );
        release_response.send(()).expect("release model response");
        wait_for_event(&task, |event| matches!(event, EventMsg::TurnComplete(_))).await;
        let requests = server.requests().await;
        server.shutdown().await;
        let last: Value = serde_json::from_slice(requests.last().expect("final request"))?;
        assert_eq!(
            function_names(&last),
            vec!["computer_use_result".to_string()]
        );
        observed.push((
            max_steps,
            requests.len(),
            developer_texts(&last)
                .iter()
                .any(|text| text.contains("This is the task's last step")),
        ));
    }
    assert_eq!(observed, vec![(2, 2, true), (1, 1, true)]);
    Ok(())
}

/// Screens belong to the conversation's voice turns: with screen context on and a screen-aware
/// turn in flight, a worker is never offered the look and its request carries no screenshot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_never_sees_the_screen() -> Result<()> {
    use super::thinking_modes::DISPLAYS;
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let mock = mount_sse_sequence(&server, vec![finish("computer_use_result", 1)]).await;
    // The user's turn gets its screens; its reply never comes, so the turn stays in flight.
    let ws = core_test_support::responses::start_websocket_server(vec![
        super::realtime_capabilities::script(vec![
            json!({"type":"session.updated", "session":{"id":"rt_screens"}}),
            json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
            json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"What's on my screen?"}),
        ]),
    ])
    .await;
    let url = ws.uri().to_string();
    let test = test_codex()
        .with_config(move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.realtime.screen_context = true;
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(super::thinking_modes::desktop_extensions())
        .build_with_auto_env(&server)
        .await?;
    super::realtime_capabilities::start(&test.codex).await?;
    super::realtime_conversation::wait_for_matching_websocket_request(
        &ws,
        "the user's turn's screens",
        |request| {
            let body = request.body_json();
            body["type"] == "conversation.item.create"
                && body.to_string().contains("Current display screenshot")
        },
    )
    .await;

    let task = test
        .thread_manager
        .start_thread(StartThreadOptions {
            session_source: Some(SessionSource::Internal(InternalSessionSource::ComputerUse)),
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    task.start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
        text: "Open the newest note.".to_string(),
        text_elements: Vec::new(),
    }]))
    .await?;
    wait_for_event(&task, |event| matches!(event, EventMsg::TurnComplete(_))).await;

    let requests = mock.requests();
    assert_eq!(requests.len(), 1, "the worker's one step");
    let body = requests[0].body_json();
    let offered = function_names(&body);
    assert!(
        !offered.iter().any(|name| name == "look_at_screen"),
        "{offered:?}"
    );
    let sent = body.to_string();
    assert!(!sent.contains("input_image"), "{sent}");
    assert!(!sent.contains("Current display screenshot"), "{sent}");
    for (_, _, image_url) in DISPLAYS {
        assert!(!sent.contains(image_url), "{sent}");
    }
    super::realtime_capabilities::close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
