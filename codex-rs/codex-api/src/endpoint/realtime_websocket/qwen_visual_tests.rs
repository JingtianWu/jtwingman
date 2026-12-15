use std::sync::Arc;
use std::sync::Mutex;

use futures::SinkExt;
use futures::StreamExt;
use http::HeaderValue;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::ErrorResponse;
use tokio_tungstenite::tungstenite::handshake::server::Request;
use tokio_tungstenite::tungstenite::handshake::server::Response;

use super::*;

const KEY: &str = "sk-visual-fixture-secret";
const QUESTION: &str = "  Describe the broad regions in this image.  ";

/// The smallest whole JPEG: its start and end markers.
fn image() -> String {
    base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xd9])
}

/// How the stand-in meets a new connection.
#[derive(Clone, Copy)]
enum Opening {
    Serve,
    /// Refuses the upgrade with this HTTP status.
    Refuse(u16),
    /// Accepts the upgrade, then drops the connection without a close frame.
    Drop,
    /// Accepts the upgrade, then closes the connection with this code.
    Close(u16),
}

type Script = dyn Fn(usize, &Value) -> Vec<Value> + Send + Sync;

/// A Qwen realtime stand-in: each connection gets `session.created`, then `script`'s events for
/// each client event (by connection number from 0). It keeps every client event it was sent.
struct StandIn {
    visual: Visual,
    connections: Arc<Mutex<Vec<Vec<Value>>>>,
}

impl StandIn {
    async fn start(
        opening: impl Fn(usize) -> Opening + Send + Sync + 'static,
        script: impl Fn(usize, &Value) -> Vec<Value> + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let connections = Arc::new(Mutex::new(Vec::<Vec<Value>>::new()));
        let script: Arc<Script> = Arc::new(script);
        let recorded = Arc::clone(&connections);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let index = {
                    let mut connections = recorded.lock().expect("connections");
                    connections.push(Vec::new());
                    connections.len() - 1
                };
                let opening = opening(index);
                let script = Arc::clone(&script);
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let mut ws = match opening {
                        Opening::Refuse(status) => {
                            let _ = accept_hdr_async(
                                stream,
                                move |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
                                    Err(http::Response::builder()
                                        .status(status)
                                        .body(None)
                                        .expect("refusal"))
                                },
                            )
                            .await;
                            return;
                        }
                        Opening::Drop => {
                            let ws = accept_async(stream).await.expect("websocket");
                            drop(ws);
                            return;
                        }
                        Opening::Close(code) => {
                            let mut ws = accept_async(stream).await.expect("websocket");
                            let _ = ws
                                .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                                    code: code.into(),
                                    reason: "closing".to_string().into(),
                                }))
                                .await;
                            while let Some(Ok(_)) = ws.next().await {}
                            return;
                        }
                        Opening::Serve => accept_async(stream).await.expect("websocket"),
                    };
                    let created =
                        json!({"type": "session.created", "session": {"id": "sess_visual"}});
                    let _ = ws.send(Message::Text(created.to_string().into())).await;
                    while let Some(Ok(message)) = ws.next().await {
                        let Message::Text(text) = message else {
                            continue;
                        };
                        let event: Value = serde_json::from_str(&text).expect("json");
                        recorded.lock().expect("connections")[index].push(event.clone());
                        for reply in script(index, &event) {
                            let _ = ws.send(Message::Text(reply.to_string().into())).await;
                        }
                    }
                });
            }
        });
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {KEY}")).expect("header"),
        );
        let visual = Visual {
            url: Url::parse(&format!(
                "ws://{addr}/api-ws/v1/realtime?model=qwen3.8-omni-flash-realtime"
            ))
            .expect("url"),
            headers,
        };
        Self {
            visual,
            connections,
        }
    }

    async fn serving(script: impl Fn(usize, &Value) -> Vec<Value> + Send + Sync + 'static) -> Self {
        Self::start(|_| Opening::Serve, script).await
    }

    fn connections(&self) -> Vec<Vec<Value>> {
        self.connections.lock().expect("connections").clone()
    }

    fn kinds(&self, connection: usize) -> Vec<String> {
        self.connections()[connection]
            .iter()
            .map(|event| event["type"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn sent(&self, connection: usize, kind: &str) -> Vec<Value> {
        self.connections()[connection]
            .iter()
            .filter(|event| event["type"] == kind)
            .cloned()
            .collect()
    }
}

/// A provider that configures, commits and answers like Qwen; `reply` is the events after
/// `response.create`.
fn provider(event: &Value, reply: Vec<Value>) -> Vec<Value> {
    match event["type"].as_str().unwrap_or_default() {
        "session.update" => {
            vec![json!({"type": "session.updated", "session": {"id": "sess_visual"}})]
        }
        "input_audio_buffer.commit" => {
            vec![json!({"type": "input_audio_buffer.committed", "item_id": "image-user"})]
        }
        "response.create" => reply,
        _ => Vec::new(),
    }
}

fn answer(id: &str, text: &str) -> Vec<Value> {
    vec![
        json!({"type": "response.created", "response": {"id": id}}),
        json!({"type": "response.done", "response": {
            "id": id,
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "content": [{"type": "text", "text": text}],
            }],
        }}),
    ]
}

fn repeat_error() -> Value {
    json!({
        "type": "error",
        "event_id": "event-repeat",
        "error": {"code": "COMMON_ERROR", "message": "model repeat output happened"},
    })
}

fn instructions(connection: &[Value]) -> Value {
    connection[0]["session"]["instructions"].clone()
}

#[tokio::test]
async fn a_look_is_answered_by_a_text_only_session_without_tools() {
    // The session's settings, the media, the commit and the answer.
    let stand_in = StandIn::serving(|_, event| {
        provider(event, answer("response-visual", "A large blue region."))
    })
    .await;
    let description = describe_image(&stand_in.visual, &image(), QUESTION)
        .await
        .expect("answer");
    assert_eq!(
        description,
        Description {
            answer: "A large blue region.".to_string(),
            session_id: Some("sess_visual".to_string()),
            response_id: Some("response-visual".to_string()),
        }
    );
    assert_eq!(stand_in.connections().len(), 1);
    assert_eq!(
        stand_in.kinds(0),
        vec![
            "session.update",
            "input_audio_buffer.append",
            "input_image_buffer.append",
            "input_audio_buffer.append",
            "input_image_buffer.append",
            "input_audio_buffer.commit",
            "response.create",
        ]
    );
    assert_eq!(
        stand_in.sent(0, "session.update")[0]["session"],
        json!({
            "modalities": ["text"],
            "voice": "Tina",
            "smooth_output": false,
            "instructions": VISUAL_ANALYSIS_INSTRUCTIONS,
            "tools": [],
            "tool_choice": "none",
            "enable_search": false,
            "turn_detection": null,
            "audio": {
                "input": {"format": {"type": "pcm", "sample_rate": 16000}},
                "output": {"format": {"type": "pcm", "sample_rate": 24000}},
            },
            "video": {"input": {"representation_compact": "normal"}},
        })
    );
    // Exactly one second of 16 kHz PCM16 silence before each copy of the same image.
    for audio in stand_in.sent(0, "input_audio_buffer.append") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(audio["audio"].as_str().expect("audio"))
            .expect("base64");
        assert_eq!(bytes, vec![0u8; 32_000]);
    }
    assert_eq!(
        stand_in
            .sent(0, "input_image_buffer.append")
            .iter()
            .map(|event| event["image"].clone())
            .collect::<Vec<_>>(),
        vec![json!(image()), json!(image())]
    );
    // The question goes, trimmed, only in the reply request, never into the conversation.
    assert_eq!(
        stand_in.sent(0, "response.create")[0]["response"],
        json!({"instructions": "{\"source\":\"screen\",\"question\":\"Describe the broad regions in this image.\"}"})
    );
    let event_ids: HashSet<String> = stand_in.connections()[0]
        .iter()
        .map(|event| event["event_id"].as_str().expect("event id").to_string())
        .collect();
    assert_eq!(event_ids.len(), 7);

    // A repeat error is tried once more on a new session, with the same image and shorter
    // answers.
    let stand_in = StandIn::serving(|connection, event| {
        if connection == 0 {
            let mut reply = vec![
                json!({"type": "response.created", "response": {"id": "response-first"}}),
                json!({"type": "response.text.delta", "response_id": "response-first", "delta": "PARTIAL"}),
            ];
            reply.push(repeat_error());
            provider(event, reply)
        } else {
            provider(event, answer("response-second", "A terminal is visible."))
        }
    })
    .await;
    let description = describe_image(&stand_in.visual, &image(), QUESTION)
        .await
        .expect("retried answer");
    assert_eq!(
        (description.answer, description.response_id),
        (
            "A terminal is visible.".to_string(),
            Some("response-second".to_string())
        )
    );
    let connections = stand_in.connections();
    assert_eq!(connections.len(), 2);
    assert_eq!(
        (instructions(&connections[0]), instructions(&connections[1])),
        (
            json!(VISUAL_ANALYSIS_INSTRUCTIONS),
            json!(format!(
                "{VISUAL_ANALYSIS_INSTRUCTIONS}\n{RETRY_INSTRUCTIONS}"
            ))
        )
    );
    assert_eq!(stand_in.kinds(1), stand_in.kinds(0));
    for connection in 0..2 {
        assert_eq!(
            stand_in
                .sent(connection, "input_image_buffer.append")
                .iter()
                .map(|event| event["image"].clone())
                .collect::<Vec<_>>(),
            vec![json!(image()), json!(image())]
        );
    }
    assert!(
        !serde_json::to_string(&connections[1])
            .expect("json")
            .contains("PARTIAL")
    );

    // A session that never answers times out, is tried once more, and the look fails after the
    // two attempts' shared deadline.
    let stand_in = StandIn::serving(|_, event| provider(event, Vec::new())).await;
    let attempt_timeout = Duration::from_millis(300);
    let started = Instant::now();
    let error = describe_image_within(&stand_in.visual, &image(), QUESTION, attempt_timeout)
        .await
        .expect_err("timed out");
    assert!(started.elapsed() >= attempt_timeout * 2);
    assert_eq!(
        error,
        VoiceError::new(VoiceErrorClass::Transient, TIMED_OUT)
    );
    assert_eq!(stand_in.connections().len(), 2);
    assert_eq!(
        instructions(&stand_in.connections()[1]),
        json!(format!(
            "{VISUAL_ANALYSIS_INSTRUCTIONS}\n{RETRY_INSTRUCTIONS}"
        ))
    );
}

#[tokio::test]
async fn only_a_plain_question_and_a_whole_jpeg_within_the_limit_open_a_session() {
    let stand_in =
        StandIn::serving(|_, event| provider(event, answer("response-visual", "Never asked.")))
            .await;
    let mut oversized = vec![0u8; MAX_IMAGE_BYTES + 1];
    oversized[..2].copy_from_slice(&[0xff, 0xd8]);
    let end = oversized.len() - 2;
    oversized[end..].copy_from_slice(&[0xff, 0xd9]);
    let engine = base64::engine::general_purpose::STANDARD;
    for (image, question) in [
        (String::new(), QUESTION.to_string()),
        (
            format!("data:image/jpeg;base64,{}", image()),
            QUESTION.to_string(),
        ),
        (format!("{}\n", image()), QUESTION.to_string()),
        ("not base64".to_string(), QUESTION.to_string()),
        (engine.encode("not-jpeg"), QUESTION.to_string()),
        (engine.encode(&oversized), QUESTION.to_string()),
        (image(), String::new()),
        (image(), " ".repeat(10)),
        (image(), "x".repeat(MAX_QUESTION_CHARS + 1)),
        (image(), "bad\u{1b}[31mquestion".to_string()),
    ] {
        assert_eq!(
            describe_image(&stand_in.visual, &image, &question).await,
            Err(VoiceError::new(VoiceErrorClass::Transient, FAILED)),
            "{question:?}"
        );
    }
    assert_eq!(stand_in.connections().len(), 0);
    // A multi-line question is ordinary.
    assert!(
        describe_image(&stand_in.visual, &image(), "What is this?\nAnd that?")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn tools_failed_replies_and_other_errors_are_never_answers_nor_retried() {
    let message =
        |content: Value| json!({"type": "message", "role": "assistant", "content": content});
    let done = |response: Value| {
        let mut response = response;
        response["id"] = json!("response-visual");
        vec![
            json!({"type": "response.created", "response": {"id": "response-visual"}}),
            json!({"type": "response.done", "response": response}),
        ]
    };
    let text = |text: &str| json!([{"type": "text", "text": text}]);
    let cases = vec![
        done(json!({"status": "completed"})),
        done(json!({"status": "completed", "output": []})),
        done(json!({"status": "completed", "output": [message(text("   "))]})),
        done(
            json!({"status": "completed", "output": [message(text(&"x".repeat(MAX_ANSWER_CHARS + 1)))]}),
        ),
        done(
            json!({"status": "completed", "output": [{"type": "function_call", "name": "handoff", "arguments": "{}"}]}),
        ),
        done(json!({"status": "completed", "output": [{"type": "mcp_call"}]})),
        done(
            json!({"status": "completed", "output": [message(text("Seen.")), {"type": "mcp_approval_request"}]}),
        ),
        done(
            json!({"status": "completed", "output": [{"type": "message", "role": "user", "content": text("Not an answer.")}]}),
        ),
        done(
            json!({"status": "completed", "error": {"message": "private"}, "output": [message(text("Seen."))]}),
        ),
        done(
            json!({"status": "completed", "status_details": {"error": {"message": "private"}}, "output": [message(text("Seen."))]}),
        ),
        done(json!({"status": "failed", "output": [message(text("Partial."))]})),
        done(json!({"status": "cancelled", "error": repeat_error()["error"].clone()})),
        done(json!({"status": "incomplete", "output": [message(text("Partial."))]})),
        done(json!({"output": [message(text("Partial."))]})),
        done(
            json!({"status": "failed", "error": repeat_error()["error"].clone(), "output": [{"type": "function_call", "name": "handoff"}]}),
        ),
        vec![
            json!({"type": "response.created", "response": {"id": "response-visual"}}),
            json!({"type": "response.function_call_arguments.delta", "response_id": "response-visual", "delta": "{}"}),
        ],
        vec![
            json!({"type": "response.created", "response": {"id": "response-visual"}}),
            json!({"type": "response.output_item.added", "response_id": "response-visual", "item": {"type": "function_call", "name": "handoff"}}),
        ],
        vec![
            json!({"type": "response.created", "response": {"id": "response-visual"}}),
            json!({"type": "response.text.done", "response_id": "response-visual", "text": "x".repeat(MAX_ANSWER_CHARS + 1)}),
        ],
        vec![
            json!({"type": "error", "error": {"code": "InvalidApiKey", "message": "Invalid API key"}}),
        ],
        vec![
            json!({"type": "error", "error": {"code": "COMMON_ERROR", "message": "Another provider failure"}}),
        ],
        vec![
            json!({"type": "error", "error": {"code": "COMMON_ERROR", "message": "model repeat output happened", "status": 401}}),
        ],
        vec![
            json!({"type": "error", "error": {"code": "COMMON_ERROR", "message": "model repeat output happened", "type": "authentication_error"}}),
        ],
    ];
    for reply in cases {
        let description = format!("{reply:?}");
        let stand_in = StandIn::serving(move |_, event| provider(event, reply.clone())).await;
        assert_eq!(
            describe_image(&stand_in.visual, &image(), QUESTION).await,
            Err(VoiceError::new(VoiceErrorClass::Transient, FAILED)),
            "{description}"
        );
        assert_eq!(stand_in.connections().len(), 1, "{description}");
    }

    // A session that turns tools or search on gets no image.
    for session in [
        json!({"enable_search": true}),
        json!({"tools": [{"type": "function"}]}),
    ] {
        let stand_in = StandIn::serving(move |_, event| {
            if event["type"] == "session.update" {
                vec![json!({"type": "session.updated", "session": session.clone()})]
            } else {
                Vec::new()
            }
        })
        .await;
        assert!(
            describe_image(&stand_in.visual, &image(), QUESTION)
                .await
                .is_err()
        );
        assert_eq!(stand_in.kinds(0), vec!["session.update"]);
    }
}

#[tokio::test]
async fn a_lost_connection_or_a_server_error_is_tried_once_more_but_a_refusal_is_not() {
    for opening in [Opening::Drop, Opening::Refuse(503)] {
        let stand_in = StandIn::start(
            move |connection| {
                if connection == 0 {
                    opening
                } else {
                    Opening::Serve
                }
            },
            |_, event| provider(event, answer("response-visual", "Recovered.")),
        )
        .await;
        assert_eq!(
            describe_image(&stand_in.visual, &image(), QUESTION)
                .await
                .expect("recovered")
                .answer,
            "Recovered."
        );
        assert_eq!(stand_in.connections().len(), 2);
    }
    for status in [401, 403, 404, 429] {
        let stand_in = StandIn::start(
            move |_| Opening::Refuse(status),
            |_, event| provider(event, answer("response-visual", "Never asked.")),
        )
        .await;
        assert_eq!(
            describe_image(&stand_in.visual, &image(), QUESTION).await,
            Err(VoiceError::new(VoiceErrorClass::Transient, FAILED)),
            "{status}"
        );
        assert_eq!(stand_in.connections().len(), 1, "{status}");
    }
    // A repeat error is retried once only.
    let stand_in = StandIn::serving(|_, event| provider(event, vec![repeat_error()])).await;
    assert!(
        describe_image(&stand_in.visual, &image(), QUESTION)
            .await
            .is_err()
    );
    assert_eq!(stand_in.connections().len(), 2);
    // So is a failed reply that reports the repeat error and has no output.
    let stand_in = StandIn::serving(|connection, event| {
        if connection == 0 {
            provider(
                event,
                vec![
                    json!({"type": "response.created", "response": {"id": "response-first"}}),
                    json!({"type": "response.done", "response": {
                        "id": "response-first",
                        "status": "failed",
                        "status_details": {"error": repeat_error()["error"].clone()},
                    }}),
                ],
            )
        } else {
            provider(event, answer("response-second", "Recovered."))
        }
    })
    .await;
    assert_eq!(
        describe_image(&stand_in.visual, &image(), QUESTION)
            .await
            .expect("recovered")
            .answer,
        "Recovered."
    );
}

#[tokio::test]
async fn the_answer_is_the_requested_replys_text_without_the_key() {
    // Events before the session asked for anything, a foreign reply, a repeated delta and a late
    // delta do not enter the answer; the final text replaces its streamed prefix.
    let stand_in = StandIn::serving(|_, event| match event["type"].as_str().unwrap_or_default() {
        "session.update" => vec![
            json!({"type": "input_audio_buffer.committed", "item_id": "stray"}),
            json!({"type": "session.updated", "session": {"id": "sess_visual"}}),
        ],
        "input_audio_buffer.commit" => vec![
            json!({"type": "conversation.item.created", "item": {"id": "not-a-commit", "role": "user"}}),
            json!({"type": "input_audio_buffer.committed", "item_id": "image-user"}),
            json!({"type": "input_audio_buffer.committed", "item_id": "image-user"}),
        ],
        "response.create" => vec![
            json!({"type": "response.created", "response": {"id": "response-visual"}}),
            json!({"type": "response.text.done", "response_id": "foreign", "text": "Wrong image."}),
            json!({"type": "response.done", "response": {"id": "foreign", "status": "completed"}}),
            json!({"type": "response.text.delta", "response_id": "response-visual", "event_id": "delta-once", "delta": "The image"}),
            json!({"type": "response.text.delta", "response_id": "response-visual", "event_id": "delta-once", "delta": "The image"}),
            json!({"type": "response.text.done", "response_id": "response-visual", "text": format!("A caption reads {KEY}.")}),
            json!({"type": "response.text.delta", "response_id": "response-visual", "delta": "Ignored late delta"}),
            json!({"type": "response.done", "response": {"id": "response-visual", "status": "completed"}}),
        ],
        _ => Vec::new(),
    })
    .await;
    let description = describe_image(&stand_in.visual, &image(), QUESTION)
        .await
        .expect("answer");
    assert_eq!(description.answer, "A caption reads [REDACTED].");
    assert_eq!(stand_in.sent(0, "response.create").len(), 1);
    assert_eq!(stand_in.sent(0, "input_audio_buffer.commit").len(), 1);
    assert!(stand_in.sent(0, "conversation.item.create").is_empty());
}

#[tokio::test]
async fn a_stalled_media_write_cannot_extend_the_look_deadline() {
    // A provider can stop reading after configuration. Keep its receive window small so a
    // single permitted image pair exercises that failure without sending extra media.
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket.set_recv_buffer_size(1_024).expect("receive buffer");
    socket
        .bind("127.0.0.1:0".parse().expect("address"))
        .expect("bind");
    let listener = socket.listen(2).expect("listen");
    let addr = listener.local_addr().expect("address");
    let (configured, mut configurations) = tokio::sync::mpsc::channel(2);
    let server = tokio::spawn(async move {
        let mut peers = Vec::new();
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("websocket");
            ws.send(Message::Text(
                json!({"type": "session.created"}).to_string().into(),
            ))
            .await
            .expect("created");
            let update = ws.next().await.expect("update").expect("update frame");
            assert!(matches!(update, Message::Text(_)));
            ws.send(Message::Text(
                json!({"type": "session.updated"}).to_string().into(),
            ))
            .await
            .expect("updated");
            peers.push(ws);
            configured.send(()).await.expect("configured");
        }
        std::future::pending::<()>().await;
        drop(peers);
    });
    let visual = Visual {
        url: Url::parse(&format!("ws://{addr}/realtime")).expect("url"),
        headers: HeaderMap::new(),
    };
    let mut jpeg = vec![0u8; MAX_IMAGE_BYTES];
    jpeg[..2].copy_from_slice(&[0xff, 0xd8]);
    jpeg[MAX_IMAGE_BYTES - 2..].copy_from_slice(&[0xff, 0xd9]);
    let image = base64::engine::general_purpose::STANDARD.encode(jpeg);
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        describe_image_within(&visual, &image, QUESTION, Duration::from_millis(300)),
    )
    .await;
    server.abort();
    let _ = server.await;
    assert_eq!(
        result.expect("cleanup must stay within the two attempts' deadline"),
        Err(VoiceError::new(VoiceErrorClass::Transient, TIMED_OUT)),
    );
    assert_eq!(configurations.recv().await, Some(()));
    assert_eq!(configurations.recv().await, Some(()));
}

#[tokio::test]
async fn a_close_the_provider_may_recover_from_is_tried_once_more_but_others_are_final() {
    for code in [1001, 1011, 1012, 1013] {
        let stand_in = StandIn::start(
            move |connection| {
                if connection == 0 {
                    Opening::Close(code)
                } else {
                    Opening::Serve
                }
            },
            |_, event| provider(event, answer("response-visual", "Recovered.")),
        )
        .await;
        assert_eq!(
            describe_image(&stand_in.visual, &image(), QUESTION)
                .await
                .map(|description| description.answer),
            Ok("Recovered.".to_string()),
            "{code}"
        );
        assert_eq!(stand_in.connections().len(), 2, "{code}");
    }
    for code in [1000, 1008] {
        let stand_in = StandIn::start(
            move |_| Opening::Close(code),
            |_, event| provider(event, answer("response-visual", "Never asked.")),
        )
        .await;
        assert_eq!(
            describe_image(&stand_in.visual, &image(), QUESTION).await,
            Err(VoiceError::new(VoiceErrorClass::Transient, FAILED)),
            "{code}"
        );
        assert_eq!(stand_in.connections().len(), 1, "{code}");
    }
}

fn png_data_url(image: image::DynamicImage) -> String {
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("png");
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    )
}

/// The one image a visual session was sent, decoded, with its size in bytes.
fn sent_jpeg(stand_in: &StandIn) -> (image::DynamicImage, usize) {
    let images = stand_in.sent(0, "input_image_buffer.append");
    assert_eq!(images[0]["image"], images[1]["image"]);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(images[0]["image"].as_str().expect("image"))
        .expect("base64");
    assert_eq!(
        image::guess_format(&bytes).expect("format"),
        image::ImageFormat::Jpeg
    );
    let size = bytes.len();
    (image::load_from_memory(&bytes).expect("jpeg"), size)
}

#[tokio::test]
async fn a_screenshot_goes_to_qwen_as_a_jpeg_within_its_limits() {
    // A screenshot larger than Qwen's largest still image is scaled to fit it.
    let stand_in =
        StandIn::serving(|_, event| provider(event, answer("response-visual", "A gradient.")))
            .await;
    let large = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(2400, 1600, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    }));
    assert_eq!(
        describe_data_url(&stand_in.visual, &png_data_url(large), QUESTION).await,
        Ok("A gradient.".to_string())
    );
    let (sent, size) = sent_jpeg(&stand_in);
    assert_eq!((sent.width(), sent.height()), (1620, 1080));
    assert!(size <= MAX_IMAGE_BYTES, "{size}");

    // One too large at the first quality is encoded smaller until it fits.
    let mut state: u64 = 0x2545_f491;
    let noise = image::RgbImage::from_fn(1024, 768, |_, _| {
        let mut channel = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        };
        image::Rgb([channel(), channel(), channel()])
    });
    let mut first_quality = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut first_quality, JPEG_QUALITIES[0])
        .encode_image(&noise)
        .expect("jpeg");
    assert!(first_quality.len() > MAX_IMAGE_BYTES);
    let stand_in =
        StandIn::serving(|_, event| provider(event, answer("response-visual", "Noise."))).await;
    assert_eq!(
        describe_data_url(
            &stand_in.visual,
            &png_data_url(image::DynamicImage::ImageRgb8(noise)),
            QUESTION
        )
        .await,
        Ok("Noise.".to_string())
    );
    let (sent, size) = sent_jpeg(&stand_in);
    assert_eq!((sent.width(), sent.height()), (1024, 768));
    assert!(size <= MAX_IMAGE_BYTES, "{size}");

    // What is not an image in a base64 data URL opens no session.
    let stand_in =
        StandIn::serving(|_, event| provider(event, answer("response-visual", "Never asked.")))
            .await;
    let engine = base64::engine::general_purpose::STANDARD;
    for image_url in [
        format!("data:image/png;base64,{}", engine.encode("not an image")),
        "data:image/png;base64,not base64".to_string(),
        format!("data:image/png,{}", engine.encode("not base64 encoded")),
        "https://example.com/screen.png".to_string(),
    ] {
        assert_eq!(
            describe_data_url(&stand_in.visual, &image_url, QUESTION).await,
            Err(VoiceError::new(VoiceErrorClass::Transient, FAILED)),
            "{image_url}"
        );
    }
    assert_eq!(stand_in.connections().len(), 0);
}
