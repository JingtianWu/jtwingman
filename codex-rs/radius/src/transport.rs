//! Radius's messages endpoint over HTTP and server-sent events, on JT's HTTP transport.

use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_http_client::ByteStream;
use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::TransportError;
use codex_protocol::conversation::AssistantMessageEvent;
use futures::StreamExt;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::RadiusModel;
use crate::stream::EventConverter;

/// One server-sent event may hold at most 16 MiB.
const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for Radius";
const EVENT_CHANNEL_CAPACITY: usize = 1600;

/// The messages endpoint under the model's base URL.
pub fn messages_url(base_url: &str) -> String {
    format!("{}/messages", base_url.trim_end_matches('/'))
}

/// The request: JSON with the bearer credential, then the provider's own headers.
pub fn messages_http_request(
    model: &RadiusModel,
    api_key: &str,
    headers: &HeaderMap,
    body: &Value,
) -> Result<Request, String> {
    let mut all = HeaderMap::new();
    all.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| "invalid Radius request header".to_string())?,
    );
    all.insert("accept", HeaderValue::from_static("text/event-stream"));
    all.insert("content-type", HeaderValue::from_static("application/json"));
    all.extend(headers.clone());
    let mut request = Request::new(Method::POST, messages_url(&model.base_url)).with_json(body);
    request.headers = all;
    Ok(request)
}

/// Sends one request and streams its events.
pub async fn stream_messages<T: HttpTransport>(
    transport: &T,
    model: &RadiusModel,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let response = transport.stream(http_request).await?;
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default();
    let converter = EventConverter::new(model, timestamp);
    tokio::spawn(read_events(response.bytes, converter, idle_timeout, tx));
    Ok(rx)
}

/// Server-sent event frames, each within the size cap.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    buffer: String,
    pending: Vec<u8>,
}

/// The first frame boundary in `text`: its offset and length.
fn boundary(text: &str) -> Option<(usize, usize)> {
    ["\r\n\r\n", "\n\n", "\r\r"]
        .iter()
        .filter_map(|separator| text.find(separator).map(|at| (at, separator.len())))
        .min_by_key(|(at, len)| (*at, std::cmp::Reverse(*len)))
}

/// A frame's data lines joined, or `None` for a frame without data or the `[DONE]` marker.
fn frame_data(frame: &str) -> Option<String> {
    let data = frame
        .split("\r\n")
        .flat_map(|line| line.split(['\n', '\r']))
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
    (!data.is_empty() && data != "[DONE]").then_some(data)
}

impl Frames {
    /// The data of every frame completed by `chunk`; at the end, `done` closes the last one.
    pub(crate) fn push(&mut self, chunk: &[u8], done: bool) -> Result<Vec<String>, String> {
        self.pending.extend_from_slice(chunk);
        // Keep an incomplete UTF-8 sequence for the next chunk.
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(text) => text.len(),
            Err(error) if error.error_len().is_none() && !done => error.valid_up_to(),
            Err(_) => return Err("Radius stream is not valid UTF-8".to_string()),
        };
        let rest = self.pending.split_off(valid);
        let text = std::mem::replace(&mut self.pending, rest);
        self.buffer
            .push_str(std::str::from_utf8(&text).map_err(|error| error.to_string())?);
        let mut data = Vec::new();
        loop {
            let found = boundary(&self.buffer);
            if found.is_none() && !done {
                break;
            }
            let frame = match found {
                Some((at, _)) => &self.buffer[..at],
                None => self.buffer.as_str(),
            };
            if frame.len() > MAX_SSE_EVENT_BYTES {
                return Err("Radius SSE event exceeds 16 MiB".to_string());
            }
            if let Some(frame) = frame_data(frame) {
                data.push(frame);
            }
            match found {
                Some((at, len)) => {
                    self.buffer.drain(..at + len);
                }
                None => {
                    self.buffer.clear();
                    break;
                }
            }
        }
        if self.buffer.len() > MAX_SSE_EVENT_BYTES {
            return Err("Radius SSE event exceeds 16 MiB".to_string());
        }
        Ok(data)
    }
}

/// Converts each frame's event, ending at the first terminal one.
fn convert_frames(
    converter: &mut EventConverter,
    frames: Vec<String>,
    events: &mut Vec<AssistantMessageEvent>,
) -> Result<bool, String> {
    for frame in frames {
        let raw: Value = serde_json::from_str(&frame).map_err(|error| error.to_string())?;
        let event = converter.convert(&raw)?;
        let terminal = matches!(
            event,
            AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
        );
        events.push(event);
        if terminal {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn read_events(
    mut bytes: ByteStream,
    mut converter: EventConverter,
    idle_timeout: Duration,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    let mut frames = Frames::default();
    loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            next = timeout(idle_timeout, bytes.next()) => next,
        };
        let (chunk, done) = match next {
            Ok(Some(Ok(chunk))) => (chunk.to_vec(), false),
            Ok(Some(Err(error))) => {
                let _ = tx.send(converter.fail(error.to_string(), false)).await;
                return;
            }
            Ok(None) => (Vec::new(), true),
            Err(_) => {
                let _ = tx
                    .send(converter.fail(IDLE_TIMEOUT_ERROR_MESSAGE.to_string(), false))
                    .await;
                return;
            }
        };
        let mut events = Vec::new();
        let result = frames
            .push(&chunk, done)
            .and_then(|data| convert_frames(&mut converter, data, &mut events));
        for event in events {
            if tx.send(event).await.is_err() {
                return;
            }
        }
        match result {
            Ok(true) => return,
            Ok(false) if done => {
                let _ = tx
                    .send(converter.fail(
                        "Radius stream ended without a terminal event".to_string(),
                        false,
                    ))
                    .await;
                return;
            }
            Ok(false) => {}
            Err(error) => {
                let _ = tx.send(converter.fail(error, false)).await;
                return;
            }
        }
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
