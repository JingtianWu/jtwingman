// The Messages transport against a local server.

use super::*;
use codex_http_client::ReqwestTransport;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::openai_models::InputModality;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

use crate::request::AnthropicOptions;
use crate::request::build_request;
use crate::test_messages::user;

fn model(base_url: &str, id: &str) -> AnthropicModel {
    AnthropicModel {
        provider: "anthropic".to_string(),
        id: id.to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: vec![InputModality::Text],
        max_tokens: 4096,
        base_url: base_url.to_string(),
    }
}

fn sse(frames: &[(&str, Value)]) -> String {
    frames
        .iter()
        .map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"))
        .collect()
}

fn hello_stream() -> String {
    sse(&[
        (
            "message_start",
            json!({ "type": "message_start", "message": { "id": "msg_1", "model": "claude-sonnet-4-6", "usage": { "input_tokens": 3, "output_tokens": 0 } } }),
        ),
        ("ping", json!({ "type": "ping" })),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hi!" } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "message_delta",
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 2 } }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ])
}

async fn run(
    server: &MockServer,
    model_id: &str,
) -> Result<Vec<AssistantMessageEvent>, TransportError> {
    let model = model(&server.uri(), model_id);
    let context = Context {
        system_prompt: Some("system".to_string()),
        messages: vec![user("hello")],
        tools: None,
    };
    let request = build_request(&model, &context, AnthropicOptions::default()).expect("builds");
    let http_request =
        messages_http_request(&model, "sk-ant-test", &request).expect("valid headers");
    let transport = ReqwestTransport::new(reqwest::Client::new());
    let mut rx = stream_messages(&transport, &model, http_request, Duration::from_secs(5)).await?;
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

#[tokio::test]
async fn streams_a_reply_with_the_api_key_and_version() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "sk-ant-test"))
        .and(header("anthropic-version", ANTHROPIC_VERSION))
        .and(header("content-type", "application/json"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(hello_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;

    let events = run(&server, "claude-sonnet-4-6").await.expect("streams");
    let message = last_message(&events);
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
    assert_eq!(
        message.content,
        vec![AssistantBlock::Text(
            codex_protocol::conversation::TextContent {
                text: "Hi!".to_string(),
                text_signature: None,
            }
        )]
    );
    assert_eq!((message.usage.input, message.usage.output), (3, 2));

    let requests = server.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&requests[0].body).expect("json body");
    assert_eq!(body["model"], json!("claude-sonnet-4-6"));
    assert_eq!(body["stream"], json!(true));
    assert_eq!(requests[0].headers.get("anthropic-beta"), None);
}

#[tokio::test]
async fn sends_the_request_betas() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("anthropic-beta", "interleaved-thinking-2025-05-14"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(hello_stream()),
        )
        .expect(1)
        .mount(&server)
        .await;

    let events = run(&server, "claude-haiku-4-5").await.expect("streams");
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
}

#[tokio::test]
async fn leaves_http_errors_to_jt_s_transport_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "2")
                .set_body_json(json!({
                    "type": "error",
                    "error": { "type": "rate_limit_error", "message": "Slow down" },
                })),
        )
        .mount(&server)
        .await;

    let error = run(&server, "claude-sonnet-4-6")
        .await
        .expect_err("refused before streaming");
    let TransportError::Http {
        status,
        body,
        retry_after,
        ..
    } = error
    else {
        panic!("expected an HTTP error: {error:?}");
    };
    assert_eq!(status.as_u16(), 429);
    assert!(body.unwrap_or_default().contains("rate_limit_error"));
    assert!(retry_after.is_some());
}

#[tokio::test]
async fn reports_an_sse_error_before_message_start_without_a_start_event() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse(&[(
                    "error",
                    json!({
                        "type": "error",
                        "error": {
                            "type": "invalid_request_error",
                            "message": "messages.1.content.63: Invalid signature in thinking block",
                        },
                    }),
                )])),
        )
        .mount(&server)
        .await;

    let events = run(&server, "claude-sonnet-4-6").await.expect("streams");
    assert_eq!(events.len(), 1);
    let message = last_message(&events);
    assert_eq!(
        message.error_message.as_deref(),
        Some("messages.1.content.63: Invalid signature in thinking block")
    );
    assert_eq!(message.error_code.as_deref(), Some("invalid_request_error"));
}

#[tokio::test]
async fn reports_a_malformed_frame_without_its_content() {
    let server = MockServer::start().await;
    let body = format!(
        "{}event: content_block_start\ndata: {{\"secret\": tru\n\n",
        sse(&[(
            "message_start",
            json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 1, "output_tokens": 0 } } }),
        )])
    );
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let events = run(&server, "claude-sonnet-4-6").await.expect("streams");
    let message = last_message(&events);
    assert_eq!(
        message.error_message.as_deref(),
        Some(MALFORMED_STREAMING_FRAGMENT_ERROR_MESSAGE)
    );
}

#[test]
fn repairs_only_frames_that_do_not_parse() {
    let drive_letter_then_newline = r#"{"text":"C:\nnext"}"#;
    assert_eq!(
        parse_frame(drive_letter_then_newline),
        Ok(json!({ "text": "C:\nnext" }))
    );
    assert_eq!(
        parse_frame("{\"text\":\"tab\there\"}"),
        Ok(json!({ "text": "tab\there" }))
    );
}

#[tokio::test]
async fn dropping_receiver_stops_a_pending_stream() {
    let reducer = StreamReducer::new(&model("https://api.anthropic.com", "claude-sonnet-4-6"));
    let (tx, rx) = mpsc::channel(8);
    let read = read_events(
        Box::pin(futures::stream::pending()),
        reducer,
        Duration::from_secs(60),
        tx,
    );
    tokio::pin!(read);
    assert!(futures::poll!(&mut read).is_pending());

    drop(rx);
    timeout(Duration::from_secs(1), read)
        .await
        .expect("dropping the receiver cancels the request without waiting for the idle timeout");
}

#[tokio::test]
async fn ends_a_stalled_stream_after_the_idle_timeout() {
    let reducer = StreamReducer::new(&model("https://api.anthropic.com", "claude-sonnet-4-6"));
    let (tx, mut rx) = mpsc::channel(8);
    read_events(
        Box::pin(futures::stream::pending()),
        reducer,
        Duration::from_millis(20),
        tx,
    )
    .await;
    let event = rx.recv().await.expect("an error event");
    let AssistantMessageEvent::Error { error, .. } = event else {
        panic!("expected an error: {event:?}");
    };
    assert_eq!(
        error.error_message.as_deref(),
        Some(IDLE_TIMEOUT_ERROR_MESSAGE)
    );
}
