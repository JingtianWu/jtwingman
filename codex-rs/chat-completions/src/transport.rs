//! The Chat Completions API over HTTP and server-sent events, on JT's HTTP transport, so a failed
//! request carries JT's transport error and retry advice.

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
use tokio::time::Instant;
use tokio::time::timeout_at;

use crate::compat::SessionAffinity;
use crate::model::CompletionsModel;
use crate::providers::STALLED_STREAM_ERROR_MESSAGE;
use crate::providers::StreamTimeouts;
use crate::request::CompletionsRequest;
use crate::stream::StreamError;
use crate::stream::StreamReducer;

/// Frames carry model output, so a frame that cannot be read is reported without its content.
const MALFORMED_FRAME_ERROR_MESSAGE: &str = "Chat Completions stream error: malformed frame";
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for SSE";
const EVENT_CHANNEL_CAPACITY: usize = 1600;

/// The HTTP request for one Chat Completions call with the user's API key; a local server the
/// user runs without one gets no `Authorization` header. `session_id` keys the session-affinity
/// headers of endpoints that take them.
pub fn completions_http_request(
    model: &CompletionsModel,
    api_key: Option<&str>,
    request: &CompletionsRequest,
    session_id: Option<&str>,
) -> Result<Request, String> {
    let header = |value: &str| {
        HeaderValue::from_str(value)
            .map_err(|_| "invalid Chat Completions request header".to_string())
    };
    let mut headers = HeaderMap::new();
    if let Some(api_key) = api_key {
        headers.insert("authorization", header(&format!("Bearer {api_key}"))?);
    }
    headers.insert("accept", header("text/event-stream")?);
    if let Some(session_id) = session_id.filter(|session_id| !session_id.is_empty()) {
        // The same 64-character limit as the prompt cache key.
        let session_id: String = session_id.chars().take(64).collect();
        let session_id = session_id.as_str();
        match request.compat.session_affinity {
            SessionAffinity::None => {}
            SessionAffinity::OpenRouter => {
                headers.insert("x-session-id", header(session_id)?);
            }
            SessionAffinity::OpenAi => {
                for name in ["session_id", "x-client-request-id", "x-session-affinity"] {
                    headers.insert(name, header(session_id)?);
                }
            }
        }
    }
    for (name, value) in &request.headers {
        headers.insert(*name, header(value)?);
    }
    let mut http_request = Request::new(
        Method::POST,
        format!("{}/chat/completions", model.base_url.trim_end_matches('/')),
    )
    .with_json(&Value::Object(request.payload.clone()));
    http_request.headers.extend(headers);
    Ok(http_request)
}

/// Sends one request and streams its events. A request the endpoint refuses before streaming
/// (an HTTP error status, a failed connection) is the transport's error; once streaming, every
/// failure ends the stream with an error event.
pub async fn stream_completions<T: HttpTransport>(
    transport: &T,
    model: &CompletionsModel,
    request: &CompletionsRequest,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let mut reducer = StreamReducer::new(model, request);
    let stall = request
        .stream_timeouts
        .map(|timeouts| (timeouts, Instant::now() + timeouts.first_event));
    let response = if let Some((_, deadline)) = stall {
        match timeout_at(deadline, transport.stream(http_request)).await {
            Ok(response) => response?,
            Err(_) => {
                reducer.fail(StreamError::new(STALLED_STREAM_ERROR_MESSAGE), false);
                for event in reducer.drain_events() {
                    let _ = tx.send(event).await;
                }
                return Ok(rx);
            }
        }
    } else {
        transport.stream(http_request).await?
    };
    tokio::spawn(read_events(
        response.bytes,
        reducer,
        idle_timeout,
        stall,
        tx,
    ));
    Ok(rx)
}

/// The message of an error the endpoint streams instead of a chunk.
fn error_message(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(|| error.to_string(), str::to_string)
}

/// One SSE frame: a chunk to reduce, the end of the stream, or a streamed error.
fn read_frame(event: &str, data: &str) -> Result<Option<Value>, StreamError> {
    if data.starts_with("[DONE]") {
        return Ok(None);
    }
    let frame: Value =
        serde_json::from_str(data).map_err(|_| StreamError::new(MALFORMED_FRAME_ERROR_MESSAGE))?;
    if event == "error" {
        return Err(StreamError::new(error_message(&frame)));
    }
    if let Some(error) = frame.get("error").filter(|error| !error.is_null()) {
        return Err(StreamError::new(error_message(error)));
    }
    Ok(Some(frame))
}

async fn read_events(
    bytes: ByteStream,
    mut reducer: StreamReducer,
    idle_timeout: Duration,
    mut stall: Option<(StreamTimeouts, Instant)>,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    let mut events = bytes.eventsource();
    let mut done = false;
    let result = loop {
        let deadline =
            stall.map_or_else(|| Instant::now() + idle_timeout, |(_, deadline)| deadline);
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            next = timeout_at(deadline, events.next()) => next,
        };
        let event = match next {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => break Err(StreamError::new(error.to_string())),
            Ok(None) => break reducer.finish(),
            Err(_) => {
                break Err(StreamError::new(if stall.is_some() {
                    STALLED_STREAM_ERROR_MESSAGE
                } else {
                    IDLE_TIMEOUT_ERROR_MESSAGE
                }));
            }
        };
        // Frames after `[DONE]` are not part of the response.
        if done {
            continue;
        }
        let pushed = match read_frame(&event.event, &event.data) {
            Ok(Some(frame)) => reducer.push(&frame),
            Ok(None) => {
                done = true;
                reducer.mark_done();
                if stall.is_some() {
                    break reducer.finish();
                }
                Ok(())
            }
            Err(error) => Err(error),
        };
        if let Err(error) = pushed {
            break Err(error);
        }
        for event in reducer.drain_events() {
            if let Some((timeouts, deadline)) = &mut stall
                && matches!(
                    event,
                    AssistantMessageEvent::TextDelta { .. }
                        | AssistantMessageEvent::ThinkingDelta { .. }
                        | AssistantMessageEvent::ToolCallDelta { .. }
                        | AssistantMessageEvent::TextEnd { .. }
                        | AssistantMessageEvent::ThinkingEnd { .. }
                        | AssistantMessageEvent::ToolCallStart { .. }
                        | AssistantMessageEvent::ToolCallEnd { .. }
                )
            {
                *deadline = Instant::now() + timeouts.idle;
            }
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
