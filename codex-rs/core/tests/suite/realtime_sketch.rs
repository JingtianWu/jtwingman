//! Slow thinking explains by drawing: each sentence is a voice reply of its own, and its
//! drawings reach clients before that reply's audio.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use anyhow::Result;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeEvent;
use codex_sketch::Board;
use codex_sketch::Sketch;
use codex_sketch::SpokenBeat;
use core_test_support::responses::REQUEST_ID;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::on_request;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// Realtime speaking `text` when asked to.
fn spoken(text: &str, reply: &str) -> Vec<Value> {
    let item = format!("item_{reply}");
    on_request(
        json!({"type": "response.create", "response": {"instructions": format!("Say exactly the following:\n{text}")}}),
        vec![
            json!({"type": "response.created", "response": {"id": reply, "metadata": {"request_id": REQUEST_ID}}}),
            json!({"type": "response.content_part.added", "response_id": reply, "item_id": item, "content_index": 0, "part": {"type": "audio"}}),
            json!({"type": "response.output_audio.delta", "response_id": reply, "item_id": item, "content_index": 0, "delta": "AAAA"}),
            json!({"type": "response.output_audio.done", "response_id": reply, "item_id": item, "content_index": 0}),
            json!({"type": "response.done", "response": {"id": reply, "status": "completed", "metadata": {"request_id": REQUEST_ID}}}),
        ],
    )
}

/// What clients get when slow thinking calls the tool with `arguments` and voice speaks `says`: each
/// sentence's drawings and audio in order, the turn's answer, and how often slow thinking was asked.
async fn explained(
    arguments: Value,
    says: &[&str],
) -> Result<(Vec<String>, Option<String>, usize)> {
    let api = start_mock_server().await;
    let reasoning = mount_sse_once(
        &api,
        sse(vec![
            ev_response_created("reasoning"),
            ev_function_call("sketch", "explain_with_sketch", &arguments.to_string()),
            ev_completed("reasoning"),
        ]),
    )
    .await;
    let mut connection = script(vec![
        json!({"type": "session.updated", "session": {"id": "rt_test"}}),
    ]);
    connection[1] = vec![
        json!({"type": "response.created", "response": {"id": "hand_over"}}),
        json!({"type": "response.output_item.done", "item": {"type": "function_call", "status": "completed", "id": "item_hand_over", "call_id": "hand_over", "name": "think_deeper", "arguments": "{}"}}),
        json!({"type": "response.done", "response": {"id": "hand_over"}}),
    ];
    let sentences = says
        .iter()
        .enumerate()
        .map(|(index, say)| spoken(say, &format!("reply_{index}")));
    connection.splice(2..(2 + says.len()).min(connection.len()), sentences);
    let ws = start_websocket_server(vec![connection]).await;
    let url = ws.uri().to_string();
    let mut builder = test_codex().with_config(move |config| {
        config.experimental_realtime_ws_base_url = Some(url);
        config
            .features
            .disable(codex_features::Feature::FullToolSet)
            .expect("test config should allow FullToolSet override");
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Explain how it works.".to_string(),
            role: ConversationTextRole::User,
            request_response: false,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;

    // What clients get, in order: a sentence's drawings, then that sentence's audio.
    let mut seen = Vec::new();
    let mut answer = None;
    while seen.len() < says.len() * 2 || answer.is_none() {
        match wait_for_event(&test.codex, |_| true).await {
            EventMsg::RealtimeConversationRealtime(event) => match event.payload {
                RealtimeEvent::SketchBeat(beat) => {
                    let (reply, text, marks) = (beat.reply_id, beat.text, beat.marks.len());
                    seen.push(format!("draw {marks} {reply} {text}"));
                }
                RealtimeEvent::AudioOut(audio) => {
                    let reply = audio.position.map(|at| at.response_id);
                    seen.push(format!("play {}", reply.unwrap_or_default()));
                }
                _ => {}
            },
            EventMsg::TurnComplete(done) if done.last_agent_message.is_some() => {
                answer = done.last_agent_message;
            }
            _ => {}
        }
    }
    close(&test.codex).await?;
    Ok((seen, answer, reasoning.requests().len()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explanation_is_spoken_sentence_by_sentence_with_its_drawings() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let arguments = json!({"title": "Heaps", "beats": [
        {"say": "A heap is a tree.", "marks": [{"kind": "orb", "id": "root", "x": 700, "y": 80, "w": 160, "h": 160, "text": "9"},
            {"kind": "model", "id": "tree", "x": 60, "y": 300, "w": 700, "h": 600, "parts": [{"id": "trunk", "solid": "cylinder", "size": [1, 4, 1]}]},
        ]},
        {"say": "The largest value sits on top.", "marks": [
            {"kind": "focus", "target": "root"},
            {"kind": "change", "target": "tree", "highlight": ["trunk"]},
        ]},
    ]});
    let told = explained(
        arguments,
        &["A heap is a tree.", "The largest value sits on top."],
    )
    .await?;
    // The sentences are the turn's answer, and end it: slow thinking is asked once.
    assert_eq!(
        told,
        (
            vec![
                "draw 2 reply_0 A heap is a tree.".to_string(),
                "play reply_0".to_string(),
                "draw 2 reply_1 The largest value sits on top.".to_string(),
                "play reply_1".to_string(),
            ],
            Some("A heap is a tree. The largest value sits on top.".to_string()),
            1
        )
    );
    Ok(())
}

/// A built-in lesson needs only its name, and is spoken, drawn and recorded as any explanation is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_built_in_lesson_is_told_by_its_name() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let arguments = json!({"lesson": "first_cosmic_velocity"});
    let lesson = Sketch::parse(&arguments.to_string(), &Board::default())
        .expect("the lesson")
        .into_spoken("lesson");
    let says = lesson.iter().map(SpokenBeat::say).collect::<Vec<_>>();
    let (seen, answer, asked) = explained(arguments, &says).await?;
    assert_eq!(
        (seen.len(), answer, asked),
        (says.len() * 2, Some(says.join(" ")), 1)
    );
    Ok(())
}
