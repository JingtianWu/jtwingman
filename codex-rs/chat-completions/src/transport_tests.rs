use super::*;
use crate::providers::STALLED_STREAM_ERROR_MESSAGE;
use crate::request::RequestOptions;
use crate::request::build_request;
use crate::test_support::model;
use crate::test_support::user;
use crate::test_support::with_compat;
use codex_http_client::ReqwestTransport;
use codex_http_client::Response;
use codex_http_client::StreamResponse;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::TextContent;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn build(
    model: &CompletionsModel,
    context: &codex_protocol::conversation::Context,
    options: &RequestOptions,
) -> CompletionsRequest {
    build_request(model, context, options).expect("the request builds")
}

fn sse(frames: &[&str]) -> String {
    frames
        .iter()
        .map(|data| format!("data: {data}\n\n"))
        .collect()
}

fn hello_stream() -> String {
    sse(&[
        &json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hi" } }] }).to_string(),
        &json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "content": "!" }, "finish_reason": "stop" }] }).to_string(),
        &json!({ "id": "c1", "choices": [], "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 } }).to_string(),
        "[DONE]",
    ])
}

async fn run(
    model: &CompletionsModel,
    session_id: Option<&str>,
) -> Result<Vec<AssistantMessageEvent>, TransportError> {
    let context = Context {
        system_prompt: Some("system".to_string()),
        messages: vec![user("hello")],
        tools: None,
    };
    let request = build(model, &context, &RequestOptions::default());
    let http_request = completions_http_request(model, Some("sk-test"), &request, session_id)
        .expect("valid headers");
    let transport = ReqwestTransport::new(reqwest::Client::new());
    let mut rx = stream_completions(
        &transport,
        model,
        &request,
        http_request,
        Duration::from_secs(5),
    )
    .await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    Ok(events)
}

fn last_message(events: &[AssistantMessageEvent]) -> &AssistantMessage {
    match events.last() {
        Some(AssistantMessageEvent::Done { message, .. }) => message,
        Some(AssistantMessageEvent::Error { error, .. }) => error,
        other => panic!("stream did not end: {other:?}"),
    }
}

async fn mount(server: &MockServer, body: String) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn streams_a_reply_with_the_bearer_key() {
    let server = MockServer::start().await;
    mount(&server, hello_stream()).await;
    let model = model("groq", "llama", &format!("{}/v1", server.uri()), "custom");
    let events = run(&model, Some("s1")).await.expect("streams");
    let message = last_message(&events);
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
    assert_eq!(
        message.content,
        vec![AssistantBlock::Text(TextContent {
            text: "Hi!".to_string(),
            text_signature: None,
        })]
    );
    assert_eq!((message.usage.input, message.usage.output), (3, 2));
    let requests = server.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&requests[0].body).expect("json body");
    assert_eq!(
        (body["model"].clone(), body["stream"].clone()),
        (json!("llama"), json!(true))
    );
    // Session affinity is sent only to endpoints that ask for it.
    assert_eq!(requests[0].headers.get("session_id"), None);
}

#[tokio::test]
async fn session_affinity_headers_follow_the_endpoint_format() {
    let server = MockServer::start().await;
    mount(&server, hello_stream()).await;
    let model = with_compat(
        model("custom", "m", &format!("{}/v1", server.uri()), "custom"),
        json!({ "sendSessionAffinityHeaders": true }),
    );
    run(&model, Some("s1")).await.expect("streams");
    let requests = server.received_requests().await.unwrap_or_default();
    for name in ["session_id", "x-client-request-id", "x-session-affinity"] {
        assert_eq!(
            requests[0]
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok()),
            Some("s1"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_streamed_error_fails_the_reply() {
    let server = MockServer::start().await;
    mount(
        &server,
        sse(&[
            &json!({ "id": "c1", "choices": [{ "index": 0, "delta": { "content": "Hi" } }] })
                .to_string(),
            &json!({ "error": { "message": "upstream overloaded", "code": 529 } }).to_string(),
        ]),
    )
    .await;
    let model = model("groq", "llama", &format!("{}/v1", server.uri()), "custom");
    let events = run(&model, None).await.expect("streams");
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Error { .. })
    ));
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some("upstream overloaded")
    );
}

#[tokio::test]
async fn an_http_error_is_the_transports() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(401).set_body_string("{\"error\":{\"message\":\"bad key\"}}"),
        )
        .mount(&server)
        .await;
    let model = model("groq", "llama", &format!("{}/v1", server.uri()), "custom");
    let error = run(&model, None).await.expect_err("refused");
    assert!(matches!(error, TransportError::Http { status, .. } if status.as_u16() == 401));
}

struct ScriptedTransport {
    connection_delay: Duration,
    frames: Vec<(Duration, String)>,
}

impl HttpTransport for ScriptedTransport {
    async fn execute(&self, _request: Request) -> Result<Response, TransportError> {
        unreachable!("only streaming requests are used")
    }

    async fn stream(&self, _request: Request) -> Result<StreamResponse, TransportError> {
        tokio::time::sleep(self.connection_delay).await;
        let bytes = futures::stream::unfold(self.frames.clone().into_iter(), |mut frames| async {
            match frames.next() {
                Some((delay, frame)) => {
                    tokio::time::sleep(delay).await;
                    Some((Ok(frame.into_bytes().into()), frames))
                }
                // Providers may leave the HTTP connection open, even after their terminal frame.
                None => futures::future::pending().await,
            }
        });
        Ok(StreamResponse {
            status: http::StatusCode::OK,
            headers: HeaderMap::new(),
            bytes: bytes.boxed(),
        })
    }
}

async fn scripted_events(
    provider: &str,
    transport: ScriptedTransport,
    request_timeout: Duration,
    idle_timeout: Duration,
) -> Vec<AssistantMessageEvent> {
    let model = model(provider, "m", "https://example.com/v1", "default");
    let request = build(
        &model,
        &Context {
            system_prompt: None,
            messages: vec![user("hello")],
            tools: None,
        },
        &RequestOptions {
            request_timeout: Some(request_timeout),
            ..RequestOptions::default()
        },
    );
    let http_request = completions_http_request(&model, None, &request, None).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut rx = stream_completions(&transport, &model, &request, http_request, idle_timeout)
            .await
            .expect("stream starts");
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .expect("stream terminates")
}

#[tokio::test]
async fn opencode_go_keeps_its_startup_window_and_finishes_without_http_close() {
    let events = scripted_events(
        "opencode-go",
        ScriptedTransport {
            connection_delay: Duration::from_millis(40),
            frames: vec![(Duration::from_millis(40), hello_stream())],
        },
        Duration::from_millis(200),
        Duration::from_millis(5),
    )
    .await;
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
    assert_eq!(last_message(&events).usage.output, 2);
}

#[tokio::test]
async fn opencode_go_times_out_stream_creation() {
    let events = scripted_events(
        "opencode-go",
        ScriptedTransport {
            connection_delay: Duration::from_millis(200),
            frames: vec![(Duration::ZERO, hello_stream())],
        },
        Duration::from_millis(40),
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some(STALLED_STREAM_ERROR_MESSAGE)
    );
    assert!(last_message(&events).content.is_empty());
}

#[tokio::test]
async fn opencode_go_empty_frames_do_not_extend_the_stall_deadline() {
    let empty = sse(&[r#"{"choices":[{"index":0,"delta":{"role":"assistant"}}]}"#]);
    let mut frames = vec![(Duration::from_millis(20), empty); 8];
    frames.insert(
        0,
        (
            Duration::ZERO,
            sse(&[r#"{"choices":[{"index":0,"delta":{"content":"hi"}}]}"#]),
        ),
    );
    frames.push((Duration::ZERO, hello_stream()));
    let events = scripted_events(
        "opencode-go",
        ScriptedTransport {
            connection_delay: Duration::ZERO,
            frames,
        },
        Duration::from_millis(60),
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some(STALLED_STREAM_ERROR_MESSAGE)
    );
    assert_eq!(
        last_message(&events).content,
        vec![AssistantBlock::Text(TextContent {
            text: "hi".to_string(),
            text_signature: None,
        })]
    );
}

#[tokio::test]
async fn opencode_go_output_progress_extends_the_stall_deadline() {
    let text = sse(&[r#"{"choices":[{"index":0,"delta":{"content":"hi"}}]}"#]);
    let mut frames = vec![(Duration::from_millis(30), text); 6];
    frames.push((Duration::ZERO, sse(&["[DONE]"])));
    let events = scripted_events(
        "opencode-go",
        ScriptedTransport {
            connection_delay: Duration::ZERO,
            frames,
        },
        Duration::from_millis(100),
        Duration::from_secs(1),
    )
    .await;
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
    assert_eq!(
        last_message(&events).content,
        vec![AssistantBlock::Text(TextContent {
            text: "hihihihihihi".to_string(),
            text_signature: None,
        })]
    );
}

#[tokio::test]
async fn other_providers_keep_the_generic_idle_timeout() {
    let events = scripted_events(
        "custom",
        ScriptedTransport {
            connection_delay: Duration::ZERO,
            frames: vec![(Duration::from_millis(200), hello_stream())],
        },
        Duration::from_secs(1),
        Duration::from_millis(40),
    )
    .await;
    assert_eq!(
        last_message(&events).error_message.as_deref(),
        Some(IDLE_TIMEOUT_ERROR_MESSAGE)
    );
}
