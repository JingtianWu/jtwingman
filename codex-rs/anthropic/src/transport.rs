//! The Messages API over HTTP and server-sent events, on JT's HTTP transport, so a failed request
//! carries JT's transport error and retry advice.

use std::time::Duration;

use codex_http_client::ByteStream;
use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::TransportError;
use codex_protocol::conversation::AssistantMessageEvent;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::request::AnthropicModel;
use crate::request::AnthropicRequest;
use crate::stream_reducer::StreamError;
use crate::stream_reducer::StreamReducer;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const MESSAGE_EVENTS: [&str; 6] = [
    "message_start",
    "message_delta",
    "message_stop",
    "content_block_start",
    "content_block_delta",
    "content_block_stop",
];
/// Frames carry model output, so a frame that cannot be read is reported without its content.
const MALFORMED_STREAMING_FRAGMENT_ERROR_MESSAGE: &str =
    "Anthropic stream error: malformed_streaming_fragment";
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for SSE";
const EVENT_CHANNEL_CAPACITY: usize = 1600;

/// The HTTP request for one Messages API call with the user's API key.
pub fn messages_http_request(
    model: &AnthropicModel,
    api_key: &str,
    request: &AnthropicRequest,
) -> Result<Request, String> {
    let header = |value: &str| {
        HeaderValue::from_str(value).map_err(|_| "invalid Anthropic request header".to_string())
    };
    let mut headers = HeaderMap::new();
    // MiniMax's Messages API takes its keys as a bearer.
    if model.provider == "minimax" {
        headers.insert("authorization", header(&format!("Bearer {api_key}"))?);
    } else {
        headers.insert("x-api-key", header(api_key)?);
    }
    headers.insert("anthropic-version", header(ANTHROPIC_VERSION)?);
    headers.insert("accept", header("text/event-stream")?);
    if let Some(betas) = &request.beta_header {
        headers.insert("anthropic-beta", header(betas)?);
    }
    let mut http_request = Request::new(
        Method::POST,
        format!("{}/v1/messages", model.base_url.trim_end_matches('/')),
    )
    .with_json(&Value::Object(request.payload.clone()));
    http_request.headers.extend(headers);
    Ok(http_request)
}

/// Sends one request and streams its events. A request Anthropic refuses before streaming
/// (an HTTP error status, a failed connection) is the transport's error; once streaming, every
/// failure ends the stream with an error event.
pub async fn stream_messages<T: HttpTransport>(
    transport: &T,
    model: &AnthropicModel,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let response = transport.stream(http_request).await?;
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let reducer = StreamReducer::new(model);
    tokio::spawn(read_events(response.bytes, reducer, idle_timeout, tx));
    Ok(rx)
}

/// Strict JSON first; a frame that does not parse gets its string literals repaired.
fn parse_frame(data: &str) -> Result<Value, StreamError> {
    serde_json::from_str(data)
        .or_else(|_| {
            serde_json::from_str(&crate::stream_reducer::repair_json_string_literals(data))
        })
        .map_err(|_| StreamError::new(MALFORMED_STREAMING_FRAGMENT_ERROR_MESSAGE))
}

/// The message of an SSE `error` frame, with Anthropic's error type as its code.
fn error_frame(data: &str) -> StreamError {
    let parsed: Option<Value> = serde_json::from_str(data).ok();
    let error = parsed
        .as_ref()
        .map(|value| value.get("error").unwrap_or(value));
    let read = |field: &str| {
        error
            .and_then(|error| error.get(field))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    StreamError {
        message: read("message").unwrap_or_else(|| data.to_string()),
        code: read("type"),
        body: None,
    }
}

async fn read_events(
    bytes: ByteStream,
    mut reducer: StreamReducer,
    idle_timeout: Duration,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    let mut events = bytes.eventsource();
    let result = loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            next = timeout(idle_timeout, events.next()) => next,
        };
        let event = match next {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => break Err(StreamError::new(error.to_string())),
            Ok(None) => break reducer.finish(),
            Err(_) => break Err(StreamError::new(IDLE_TIMEOUT_ERROR_MESSAGE)),
        };
        let pushed = if event.event == "error" {
            Err(error_frame(&event.data))
        } else if MESSAGE_EVENTS.contains(&event.event.as_str()) {
            parse_frame(&event.data).and_then(|frame| reducer.push(&frame))
        } else {
            Ok(())
        };
        if let Err(error) = pushed {
            break Err(error);
        }
        for event in reducer.drain_events() {
            if tx.send(event).await.is_err() {
                // The caller stopped listening; the request is abandoned.
                return;
            }
        }
    };
    if let Err(error) = result {
        reducer.fail(error, false);
    }
    for event in reducer.drain_events() {
        if tx.send(event).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
