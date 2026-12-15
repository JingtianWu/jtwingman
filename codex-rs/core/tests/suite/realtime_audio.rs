use super::realtime_capabilities::call;
use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use codex_core::StartThreadOptions;
use codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolResponse;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::responses::without_realtime_item_id;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;

/// The shared tools these voice tests call.
const VOICE_TOOLS: &[&str] = &["recording"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_audio_results_reach_voice_as_text_and_stay_recorded() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let urls = [
        ("audio/wav", b"RIFF".as_slice()),
        ("audio/mpeg", b"ID3".as_slice()),
    ]
    .into_iter()
    .map(|(mime, bytes)| format!("data:{mime};base64,{}", BASE64_STANDARD.encode(bytes)))
    .collect::<Vec<_>>();
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![
        script(call("recording", "audio_1", json!({}))),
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
                name: "recording".to_string(),
                description: "Read recorded audio.".to_string(),
                input_schema: json!({"type":"object", "properties":{}}),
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
                content_items: urls
                    .iter()
                    .map(|url| DynamicToolCallOutputContentItem::InputAudio {
                        audio_url: url.clone(),
                    })
                    .collect(),
                success: true,
            },
        })
        .await?;
    wait_for_matching_websocket_request(&ws, "audio result continuation", |request| {
        request.body_json()["type"] == "response.create"
    })
    .await;
    let live = ws.connections()[0]
        .iter()
        .filter_map(|request| {
            let body = request.body_json();
            (body["type"] == "conversation.item.create" && body["item"]["call_id"] == "audio_1")
                .then(|| body["item"].clone())
        })
        .collect::<Vec<_>>();
    // The voice model hears only the user's speech: the recordings reach it as text.
    assert_eq!(
        live.iter()
            .map(without_realtime_item_id)
            .collect::<Vec<_>>(),
        vec![json!({"type":"function_call_output", "call_id":"audio_1",
            "output":"audio content omitted because you do not support audio input\naudio content omitted because you do not support audio input"})]
    );
    close(&thread).await?;
    let rollout = thread.rollout_path().unwrap();
    thread.shutdown_and_wait().await?;
    let records = tokio::fs::read_to_string(&rollout).await?;
    for url in &urls {
        assert!(
            records.contains(url),
            "original encoded attachment must remain recorded"
        );
    }
    let mut resumed_builder = test_codex()
        .with_config(|config| super::realtime_conversation::expose_to_voice(config, VOICE_TOOLS))
        .with_config({
            let url = ws.uri().to_string();
            move |config| {
                config.experimental_realtime_ws_base_url = Some(url);
            }
        });
    let resumed = resumed_builder
        .resume(&api, test.home.clone(), rollout)
        .await?;
    // A new session gets what was said and typed, never the call and its result.
    start(&resumed.codex).await?;
    resumed
        .codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Back again.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let typed = wait_for_matching_websocket_request(&ws, "typed input", |request| {
        request.body_json()["item"]["content"][0]["text"] == "[USER] Back again."
    })
    .await;
    let restored = ws.connections()[1]
        .iter()
        .filter_map(|request| {
            let body = request.body_json();
            (body["type"] == "conversation.item.create").then(|| body["item"].clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(restored, vec![typed.body_json()["item"].clone()]);
    close(&resumed.codex).await?;
    ws.shutdown().await;
    Ok(())
}
