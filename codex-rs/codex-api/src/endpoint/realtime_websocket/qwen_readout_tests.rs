use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use super::*;

async fn send(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, event: Value) {
    let _ = ws.send(Message::Text(event.to_string().into())).await;
}

/// A readout session that speaks `said` whatever it is asked, and reports the session update
/// it was sent.
async fn speaker(said: &'static str) -> (Readout, tokio::sync::oneshot::Receiver<Value>) {
    speaker_events(vec![
        json!({"type": "response.created", "response": {"id": "r"}}),
        json!({"type": "response.audio.delta", "response_id": "r", "delta": "AAA="}),
        json!({"type": "response.audio_transcript.done", "response_id": "r", "transcript": said}),
        json!({"type": "response.done", "response": {"id": "r", "status": "completed"}}),
    ])
    .await
}

async fn speaker_events(events: Vec<Value>) -> (Readout, tokio::sync::oneshot::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let (configured_tx, configured) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("websocket");
        let mut configured_tx = Some(configured_tx);
        send(
            &mut ws,
            json!({"type": "session.created", "session": {"id": "s"}}),
        )
        .await;
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let message: Value = serde_json::from_str(&text).expect("json");
            match message["type"].as_str().unwrap_or_default() {
                "session.update" => {
                    if let Some(tx) = configured_tx.take() {
                        let _ = tx.send(message.clone());
                    }
                    send(
                        &mut ws,
                        json!({"type": "session.updated", "session": {"id": "s"}}),
                    )
                    .await;
                }
                "conversation.item.create" => {
                    let mut item = message["item"].clone();
                    item["id"] = json!("item_server");
                    item["status"] = json!("completed");
                    send(
                        &mut ws,
                        json!({"type": "conversation.item.created", "item": item}),
                    )
                    .await;
                }
                "response.create" => {
                    for event in events.iter().cloned() {
                        send(&mut ws, event).await;
                    }
                }
                _ => {}
            }
        }
    });
    let readout = Readout {
        url: Url::parse(&format!("ws://{addr}/api-ws/v1/realtime?model=m")).expect("url"),
        headers: HeaderMap::new(),
        model: "qwen3.8-omni-flash-realtime".to_string(),
        voice: "Tina".to_string(),
    };
    (readout, configured)
}

#[tokio::test]
async fn the_words_are_released_once_the_reply_said_them() {
    let (readout, configured) = speaker("It is four o'clock").await;
    let spoken = read_out(&readout, "It is \"four\" o'clock.", &mut |_| {})
        .await
        .expect("read out");
    assert_eq!(
        (spoken.audio, spoken.transcript),
        (vec!["AAA=".to_string()], "It is four o'clock".to_string())
    );
    let session = configured.await.expect("configured")["session"].clone();
    assert_eq!(
        (
            session["tools"].clone(),
            session["tool_choice"].clone(),
            session["turn_detection"].clone(),
            session["audio"]["output"]["voice"].clone(),
        ),
        (json!([]), json!("none"), Value::Null, json!("Tina"))
    );
}

#[tokio::test]
async fn changed_words_are_not_released() {
    let (readout, _) = speaker("It is five o'clock").await;
    assert!(
        read_out(&readout, "It is four o'clock.", &mut |_| {})
            .await
            .is_err()
    );
}

/// Each readout reports its own usage, including a reply that failed.
#[tokio::test]
async fn a_readout_reports_its_usage() {
    let usage = json!({"total_tokens": 300, "input_tokens": 120, "output_tokens": 180,
        "input_token_details": {"cached_tokens": 20},
        "output_token_details": {"audio_tokens": 150}});
    let (readout, _) = speaker_events(vec![
        json!({"type": "response.created", "response": {"id": "r"}}),
        json!({"type": "response.audio.delta", "response_id": "r", "delta": "AAA="}),
        json!({"type": "response.audio_transcript.done", "response_id": "r", "transcript": "Hello"}),
        json!({"type": "response.done", "response": {"id": "r", "status": "completed", "usage": usage}}),
    ])
    .await;
    let used = VoiceUsage {
        input_tokens: 120,
        cached_tokens: 20,
        output_tokens: 180,
        reasoning_tokens: 0,
        input_audio_tokens: 0,
        output_audio_tokens: 150,
        total_tokens: 300,
    };
    let mut reported = Vec::new();
    read_out(&readout, "Hello", &mut |usage| reported.push(usage))
        .await
        .expect("read out");
    assert_eq!(reported, vec![used]);

    let (failing, _) = speaker_events(vec![json!({"type": "response.done",
        "response": {"status": "failed", "usage": {"input_tokens": 5, "total_tokens": 5}}})])
    .await;
    assert!(
        read_out(&failing, "Hello", &mut |usage| reported.push(usage))
            .await
            .is_err()
    );
    assert_eq!(
        reported,
        vec![
            used,
            VoiceUsage {
                input_tokens: 5,
                total_tokens: 5,
                ..VoiceUsage::default()
            }
        ]
    );
}

#[test]
fn full_width_forms_and_punctuation_do_not_change_the_words() {
    assert_eq!(
        normalized("Ｑｗｅｎ　３.８，好！"),
        normalized("qwen 38 好")
    );
}

#[tokio::test]
async fn final_content_and_pcm_must_be_valid_before_audio_is_released() {
    for (audio, output) in [
        ("!!invalid", json!([])),
        ("AQ==", json!([])),
        ("", json!([])),
        ("AAA=", json!([{"type": "function_call", "name": "run"}])),
        (
            "AAA=",
            json!([{"type": "message", "content": [{"type": "audio", "transcript": "Wrong words"}]}]),
        ),
    ] {
        let (readout, _) = speaker_events(vec![
            json!({"type": "response.audio.delta", "delta": audio}),
            json!({"type": "response.audio_transcript.done", "transcript": "Hello"}),
            json!({"type": "response.done", "response": {"status": "completed", "output": output}}),
        ])
        .await;
        assert!(
            read_out(&readout, "Hello", &mut |_| {}).await.is_err(),
            "accepted {audio}: {output}"
        );
    }
}

#[tokio::test]
async fn final_content_can_supply_the_matching_transcript() {
    let (readout, _) = speaker_events(vec![
        json!({"type": "response.output_audio.delta", "delta": "AAA="}),
        json!({"type": "response.done", "response": {"status": "completed", "output": [
            {"type": "message", "content": [
                {"type": "audio", "transcript": "Hello "},
                {"type": "text", "text": "Hello world"},
                {"type": "audio", "transcript": "world"}
            ]}
        ]}}),
    ])
    .await;
    assert_eq!(
        read_out(&readout, "Hello world", &mut |_| {})
            .await
            .expect("final transcript")
            .transcript,
        "Hello world"
    );
}

#[tokio::test]
async fn stream_parts_keep_arrival_order_and_done_replaces_the_single_part() {
    for parts in [
        vec![
            json!({"type": "response.audio_transcript.done", "item_id": "z", "transcript": "Hello "}),
            json!({"type": "response.audio_transcript.done", "item_id": "a", "transcript": "world"}),
        ],
        vec![
            json!({"type": "response.audio_transcript.delta", "item_id": "z", "delta": "Hello world"}),
            json!({"type": "response.audio_transcript.done", "transcript": "Hello world"}),
        ],
    ] {
        let mut events = vec![json!({"type": "response.audio.delta", "delta": "AAA="})];
        events.extend(parts);
        events.push(json!({"type": "response.done", "response": {"status": "completed"}}));
        let (readout, _) = speaker_events(events).await;
        assert_eq!(
            read_out(&readout, "Hello world", &mut |_| {})
                .await
                .expect("parts")
                .transcript,
            "Hello world"
        );
    }
}

#[test]
fn normalization_preserves_symbols_and_folds_compatibility_forms() {
    assert_ne!(normalized("1+1"), normalized("11"));
    assert_eq!(normalized("ﬁve"), normalized("five"));
}

#[tokio::test]
async fn duplicate_and_stale_audio_do_not_enter_the_readout() {
    let audio = json!({"type": "response.audio.delta", "response_id": "r", "event_id": "one", "delta": "AAA="});
    let (readout, _) = speaker_events(vec![
        json!({"type": "response.created", "response": {"id": "r"}}),
        audio.clone(), audio,
        json!({"type": "response.audio.delta", "response_id": "stale", "delta": "AQ=="}),
        json!({"type": "response.audio_transcript.done", "response_id": "r", "transcript": "Hello"}),
        json!({"type": "response.done", "response": {"id": "r", "status": "completed"}}),
    ]).await;
    assert_eq!(
        read_out(&readout, "Hello", &mut |_| {})
            .await
            .expect("readout")
            .audio,
        vec!["AAA=".to_string()]
    );
}

#[tokio::test]
async fn failed_and_oversized_readouts_release_no_audio() {
    for event in [
        json!({"type": "response.done", "response": {"status": "failed"}}),
        json!({"type": "response.done", "response": {"status": "cancelled"}}),
        json!({"type": "response.done", "response": {"status": "completed", "error": {"message": "failure"}}}),
        json!({"type": "response.web_search.done"}),
        json!({"type": "response.output_text.done", "text": "Different words"}),
        json!({"type": "response.audio.delta", "delta": base64::engine::general_purpose::STANDARD.encode(vec![0; MAX_FRAME_BYTES + 2])}),
        json!({"type": "response.audio_transcript.delta", "delta": "x".repeat(MAX_TEXT_CHARS + 1)}),
    ] {
        let (readout, _) = speaker_events(vec![
            json!({"type": "response.audio.delta", "delta": "AAA="}),
            json!({"type": "response.audio_transcript.done", "transcript": "Hello"}),
            event,
            json!({"type": "response.done", "response": {"status": "completed"}}),
        ])
        .await;
        assert!(read_out(&readout, "Hello", &mut |_| {}).await.is_err());
    }
}
