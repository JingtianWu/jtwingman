//! A quick tool cut short leaves a trace in the conversation, so a later step can check before
//! repeating it.

use std::sync::Arc;
use std::time::Duration;

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_features::Feature;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use serde_json::Value;
use serde_json::json;

/// The index of JT's first message after its reply request (as in `realtime_steps`).
const REPLY_REQUEST: usize = 2;

/// A quick tool that takes `delay` to open an app.
fn slow_open_app(
    delay: Duration,
) -> Arc<codex_extension_api::ExtensionRegistry<codex_core::config::Config>> {
    struct SlowOpenApp(Duration);

    impl codex_extension_api::ToolContributor for SlowOpenApp {
        fn tools(
            &self,
            _: &codex_extension_api::ExtensionData,
            _: &codex_extension_api::ExtensionData,
        ) -> Vec<Arc<dyn for<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>>>>
        {
            vec![Arc::new(Self(self.0))]
        }
    }

    impl<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>> for SlowOpenApp {
        fn tool_name(&self) -> codex_tools::ToolName {
            codex_tools::ToolName::plain("open_app")
        }

        fn spec(&self) -> codex_tools::ToolSpec {
            codex_tools::ToolSpec::Function(codex_tools::FunctionTool {
                name: "open_app".to_string(),
                description: "Stand-in open_app.".to_string(),
                strict: false,
                deferred: false,
                output_schema: None,
                parameters: codex_tools::JsonSchema::object(Default::default(), None, None),
            })
        }

        fn handle<'a>(
            &'a self,
            _: codex_tools::ToolCall<'call>,
        ) -> codex_tools::ToolExecutorFuture<'a>
        where
            'call: 'a,
        {
            Box::pin(async move {
                tokio::time::sleep(self.0).await;
                Ok(Box::new(codex_tools::JsonToolOutput::new(
                    json!({"state": "completed", "message": "Opened TextEdit."}),
                )) as Box<dyn codex_tools::ToolOutput>)
            })
        }
    }

    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.tool_contributor(Arc::new(SlowOpenApp(delay)));
    Arc::new(extensions.build())
}

fn opening(connection: &mut [Vec<Value>], after: Vec<Value>) {
    connection[REPLY_REQUEST] = [
        vec![
            json!({"type":"response.created", "response":{"id":"r1"}}),
            json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_open", "call_id":"open", "name":"open_app", "arguments":"{\"bundle_id\":\"com.apple.TextEdit\"}"}}),
            json!({"type":"response.done", "response":{"id":"r1"}}),
        ],
        after,
    ]
    .concat();
}

fn first_turn() -> Vec<Vec<Value>> {
    script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_interrupted"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"Open TextEdit."}),
    ])
}

fn output_of(body: &Value) -> String {
    let output = &body["item"]["output"];
    output
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| output.to_string())
}

/// The user talks over a quick tool: it finishes, and what it did reaches voice and the
/// conversation, so the next step knows the app is open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_the_user_talks_over_still_records_what_it_did() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = first_turn();
    opening(
        &mut connection,
        vec![
            json!({"type":"input_audio_buffer.speech_started", "item_id":"user_2", "audio_start_ms":0}),
        ],
    );
    let ws = start_websocket_server(vec![connection]).await;
    let mut builder = test_codex()
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                config
                    .features
                    .disable(Feature::FullToolSet)
                    .expect("test config should allow FullToolSet override");
            }
        })
        .with_extensions(slow_open_app(Duration::from_millis(800)));
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;

    let result = wait_for_matching_websocket_request(&ws, "the tool's result", |request| {
        let body = request.body_json();
        body["item"]["type"] == "function_call_output" && body["item"]["call_id"] == "open"
    })
    .await;
    assert!(
        output_of(&result.body_json()).contains("Opened TextEdit."),
        "{}",
        result.body_json()
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// Voice closes while a quick tool runs: the call still finishes, and what it did reaches the
/// conversation and, as a labelled note, the next voice connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_running_when_voice_closes_still_records_what_it_did() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = first_turn();
    opening(&mut connection, Vec::new());
    let resumed = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_interrupted_2"}}),
    ]);
    let ws = start_websocket_server(vec![connection, resumed]).await;
    let mut builder = test_codex()
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
                config
                    .features
                    .disable(Feature::FullToolSet)
                    .expect("test config should allow FullToolSet override");
            }
        })
        .with_extensions(slow_open_app(Duration::from_secs(2)));
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    wait_for_matching_websocket_request(&ws, "the call's reply", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    close(&test.codex).await?;
    start(&test.codex).await?;

    // The next session never saw the call: what it did comes as a labelled note.
    let note =
        wait_for_matching_websocket_request(&ws, "the outcome on the next connection", |request| {
            let body = request.body_json();
            body["item"]["role"] == "system"
                && body["item"]["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("A tool's outcome"))
        })
        .await;
    assert!(
        note.body_json()["item"]["content"][0]["text"]
            .as_str()
            .is_some_and(
                |text| text.contains("[done] open_app") && text.contains("Opened TextEdit.")
            ),
        "{}",
        note.body_json()
    );
    assert!(!ws.connections()[1].iter().any(|request| {
        matches!(
            request.body_json()["item"]["type"].as_str(),
            Some("function_call" | "function_call_output")
        )
    }));
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

/// The user stops slow thinking while a quick tool runs: the call is cut short, and the next
/// step reads that it may have partly happened, so it checks before doing it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_cut_short_says_it_may_have_partly_happened() -> Result<()> {
    use codex_core::TurnInputRequest;
    use codex_protocol::protocol::EventMsg;
    use codex_protocol::protocol::Op;
    use codex_protocol::user_input::UserInput;
    use core_test_support::responses::ev_assistant_message;
    use core_test_support::responses::ev_completed;
    use core_test_support::responses::ev_function_call;
    use core_test_support::responses::ev_response_created;
    use core_test_support::responses::mount_sse_sequence;
    use core_test_support::responses::sse;
    use core_test_support::wait_for_event;

    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("open", "open_app", "{}"),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Let me check whether TextEdit opened."),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_config(|config| {
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(slow_open_app(Duration::from_secs(30)))
        .build(&server)
        .await?;
    let codex = Arc::clone(&test.codex);
    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Open TextEdit.".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    // The call is under way once the model's reply is in; then the user stops the turn.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while responses.requests().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the turn never asked the model"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    codex.submit(Op::Interrupt).await?;
    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnAborted(_))).await;

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Did it open?".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let output = responses
        .function_call_output_text("open")
        .expect("the cut-short call's result");
    assert!(output.contains("aborted by user after"), "{output}");
    assert!(output.contains("may have partly happened"), "{output}");
    Ok(())
}
