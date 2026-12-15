//! Ollama's native chat over HTTP and newline-delimited JSON, on JT's HTTP transport.

use std::time::Duration;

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

use crate::model::OLLAMA_DEFAULT_BASE_URL;
use crate::model::OLLAMA_LOCAL_KEY;
use crate::model::OllamaModel;
use crate::request::OllamaRequest;
use crate::stream::StreamError;
use crate::stream::StreamReducer;
use crate::stream::parse_record;

/// Ollama's Go client caps a streamed line at 8 MB; JT allows twice that.
const RECORD_MAX_BYTES: usize = 16 * 1024 * 1024;
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for Ollama";
const EVENT_CHANNEL_CAPACITY: usize = 1600;

/// The chat endpoint: the server without `/v1`, then `/api/chat`.
pub fn chat_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let base = if trimmed.to_lowercase().ends_with("/v1") {
        &trimmed[..trimmed.len() - 3]
    } else {
        trimmed
    };
    format!(
        "{}/api/chat",
        if base.is_empty() {
            OLLAMA_DEFAULT_BASE_URL
        } else {
            base
        }
    )
}

/// The request: JSON with the bearer key, unless the key is the local placeholder and
/// another authorization is configured.
pub fn chat_http_request(
    model: &OllamaModel,
    api_key: Option<&str>,
    headers: &HeaderMap,
    request: &OllamaRequest,
) -> Result<Request, String> {
    let mut all = HeaderMap::new();
    all.insert("content-type", HeaderValue::from_static("application/json"));
    all.extend(headers.clone());
    if let Some(key) = api_key.filter(|key| !key.is_empty())
        && (!all.contains_key("authorization") || key != OLLAMA_LOCAL_KEY)
    {
        let value = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "invalid Ollama request header".to_string())?;
        all.insert("authorization", value);
    }
    let mut http_request = Request::new(Method::POST, chat_url(&model.base_url))
        .with_json(&Value::Object(request.payload.clone()));
    http_request.headers = all;
    Ok(http_request)
}

/// Sends one request and streams its events.
pub async fn stream_chat<T: HttpTransport>(
    transport: &T,
    model: &OllamaModel,
    request: &OllamaRequest,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let response = transport.stream(http_request).await?;
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let reducer = StreamReducer::new(model, request);
    tokio::spawn(read_records(response.bytes, reducer, idle_timeout, tx));
    Ok(rx)
}

/// Lines of newline-delimited JSON, each within the record cap.
#[derive(Default)]
struct Lines {
    buffer: Vec<u8>,
}

impl Lines {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>, StreamError> {
        let mut lines = Vec::new();
        for byte in chunk {
            if *byte == b'\n' {
                lines.push(std::mem::take(&mut self.buffer));
            } else {
                self.buffer.push(*byte);
                if self.buffer.len() > RECORD_MAX_BYTES {
                    return Err(StreamError::new(format!(
                        "Ollama NDJSON record exceeds {RECORD_MAX_BYTES} bytes"
                    )));
                }
            }
        }
        lines
            .into_iter()
            .map(|line| {
                String::from_utf8(line)
                    .map_err(|_| StreamError::new("Ollama stream is not valid UTF-8"))
            })
            .collect()
    }

    fn finish(&mut self) -> Result<Option<String>, StreamError> {
        let rest = std::mem::take(&mut self.buffer);
        String::from_utf8(rest)
            .map(|rest| (!rest.trim().is_empty()).then_some(rest))
            .map_err(|_| StreamError::new("Ollama stream is not valid UTF-8"))
    }
}

async fn read_records(
    mut bytes: ByteStream,
    mut reducer: StreamReducer,
    idle_timeout: Duration,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    let mut lines = Lines::default();
    let result: Result<(), StreamError> = loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            next = timeout(idle_timeout, bytes.next()) => next,
        };
        let chunk = match next {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => break Err(StreamError::new(error.to_string())),
            Ok(None) => {
                let last = match lines.finish() {
                    Ok(last) => last,
                    Err(error) => break Err(error),
                };
                if let Some(line) = last
                    && let Err(error) =
                        parse_record(line.trim()).and_then(|record| reducer.push(record))
                {
                    break Err(error);
                }
                break reducer.finish();
            }
            Err(_) => break Err(StreamError::new(IDLE_TIMEOUT_ERROR_MESSAGE)),
        };
        let parsed = lines.push(&chunk).and_then(|lines| {
            for line in lines
                .iter()
                .map(|line| line.trim())
                .filter(|line| !line.is_empty())
            {
                reducer.push(parse_record(line)?)?;
            }
            Ok(())
        });
        if let Err(error) = parsed {
            break Err(error);
        }
        for event in reducer.drain_events() {
            if tx.send(event).await.is_err() {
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
