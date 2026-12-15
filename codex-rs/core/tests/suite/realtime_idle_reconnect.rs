//! Voice reconnects start clean. The realtime stand-in echoes every item JT creates with
//! `conversation.item.done`, as OpenAI does: slow thinking ends a request with silence, then
//! voice reconnects again and again with nobody speaking.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_report_ids::start_voice;
use super::realtime_report_ids::until;
use anyhow::Result;
use codex_features::Feature;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::on_request;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use std::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// Reconnects with nobody speaking, as OpenAI's hourly session limit made overnight.
const IDLE_RECONNECTS: usize = 4;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stand_in_echoes_each_created_item_as_done() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let ws = start_websocket_server(vec![vec![vec![], vec![]]]).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(ws.uri()).await?;
    let item = json!({"id": "jt0123456789abcdef0123456789abcd", "type": "function_call", "call_id": "call_iKYNRPI33bEtuYiyVlLq9AYn", "name": "remain_silent", "arguments": "{}"});
    socket
        .send(Message::Text(
            json!({"type": "conversation.item.create", "event_id": "jt_context_0", "item": item})
                .to_string()
                .into(),
        ))
        .await?;
    let added = next_json(&mut socket).await?;
    assert_eq!(
        (added["type"].clone(), added["item"].clone()),
        (json!("conversation.item.added"), item.clone())
    );
    let done = next_json(&mut socket).await?;
    assert_eq!(
        (done["type"].clone(), done["item"].clone()),
        (json!("conversation.item.done"), item)
    );
    drop(socket);
    ws.shutdown().await;
    Ok(())
}

async fn next_json(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<Value> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("the stand-in closed"))??;
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text)?);
        }
    }
}

/// The overnight case: a typed request goes to slow thinking, which ends it with
/// `remain_silent`; then voice reconnects again and again with nobody speaking. No connection
/// makes up a voice call, replays a tool call, or asks for a reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_reconnects_after_thinking_ended_in_silence_start_clean() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let reasoning = mount_sse_sequence(
        &api,
        vec![sse(vec![
            ev_response_created("reasoning-1"),
            ev_function_call("call_iKYNRPI33bEtuYiyVlLq9AYn", "remain_silent", "{}"),
            ev_completed("reasoning-1"),
        ])],
    )
    .await;
    let mut first = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_first"}}),
    ]);
    // Fast thinking hands the typed request over; the reply's output lists the call, as
    // OpenAI's `response.done` does.
    let handover = json!({"type":"function_call", "status":"completed", "id":"item_deeper", "call_id":"deeper", "name":"think_deeper", "arguments":"{}"});
    first[1] = on_request(
        json!({"type": "response.create"}),
        vec![
            json!({"type":"response.created", "response":{"id":"r1"}}),
            json!({"type":"response.output_item.done", "item":handover}),
            json!({"type":"response.done", "response":{"id":"r1", "status":"completed", "output":[handover]}}),
        ],
    );
    let mut connections = vec![first];
    for index in 0..IDLE_RECONNECTS {
        connections.push(script(vec![
            json!({"type":"session.updated", "session":{"id":format!("rt_idle_{index}")}}),
        ]));
    }
    let ws = start_websocket_server(connections).await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let mut voice_errors = Vec::new();
    start_voice(&test.codex, &mut voice_errors).await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Remind me about the sailboat later.".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    until(
        &test.codex,
        &mut voice_errors,
        "slow thinking's silence",
        |event| matches!(event, Some(EventMsg::TurnComplete(_))).then_some(()),
    )
    .await;
    assert_eq!(reasoning.requests().len(), 1);

    // Each reconnect replays the conversation; nobody speaks.
    let mut turns_after_silence = 0;
    for _ in 0..IDLE_RECONNECTS {
        start_voice(&test.codex, &mut voice_errors).await?;
        let since = Instant::now();
        until(&test.codex, &mut voice_errors, "an idle moment", |event| {
            if matches!(event, Some(EventMsg::TurnStarted(_))) {
                turns_after_silence += 1;
            }
            (since.elapsed() > Duration::from_millis(600)).then_some(())
        })
        .await;
    }

    let mut failures = Vec::new();
    let reconnects = ws.connections().into_iter().skip(1).collect::<Vec<_>>();
    assert_eq!(reconnects.len(), IDLE_RECONNECTS);
    // No made-up voice call: no turn starts, and no call is answered as refused or unknown.
    if turns_after_silence > 0 {
        failures.push(format!(
            "{turns_after_silence} turns started on idle reconnects"
        ));
    }
    let outputs = reconnects
        .iter()
        .flatten()
        .filter_map(|request| {
            request.body_json()["item"]["output"]
                .as_str()
                .map(str::to_string)
        })
        .filter(|output| {
            output.contains("Unknown Realtime capability") || output.contains("was not run")
        })
        .collect::<Vec<_>>();
    if !outputs.is_empty() {
        failures.push(format!("voice calls answered on reconnects: {outputs:?}"));
    }
    // Each replay holds what was said and typed, and no tool call or result.
    for (index, connection) in reconnects.iter().enumerate() {
        let items = connection
            .iter()
            .map(core_test_support::responses::WebSocketRequest::body_json)
            .filter(|body| body["type"] == "conversation.item.create")
            .map(|body| body["item"].clone())
            .collect::<Vec<_>>();
        let tool_items = items
            .iter()
            .filter(|item| {
                matches!(
                    item["type"].as_str(),
                    Some("function_call" | "function_call_output")
                )
            })
            .count();
        if tool_items > 0 {
            failures.push(format!(
                "reconnect {index} replayed {tool_items} tool items"
            ));
        }
        if !items.iter().any(|item| {
            item.to_string()
                .contains("Remind me about the sailboat later.")
        }) {
            failures.push(format!(
                "reconnect {index} did not replay the typed request"
            ));
        }
        // Nobody spoke, and the request slow thinking ended in silence is settled.
        let replies = connection
            .iter()
            .filter(|request| request.body_json()["type"] == "response.create")
            .count();
        if replies > 0 {
            failures.push(format!("reconnect {index} asked for {replies} replies"));
        }
    }
    assert_eq!(failures, Vec::<String>::new());
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
