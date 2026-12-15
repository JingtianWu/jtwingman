//! Converse's HTTP side: `POST <runtime endpoint>/model/<model id>/converse-stream` with the
//! JSON body, its reply an AWS event stream read into contract events. The caller signs the
//! request (SigV4 for the `bedrock` service) or adds a Bedrock API key as the bearer.

use std::time::Duration;

use codex_anthropic::stream_reducer::StreamError;
use codex_http_client::ByteStream;
use codex_http_client::HttpTransport;
use codex_http_client::Request;
use codex_http_client::TransportError;
use codex_protocol::conversation::AssistantMessageEvent;
use futures::StreamExt;
use http::HeaderValue;
use http::Method;
use serde_json::Map;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::model::BedrockModel;
use crate::stream::Frames;
use crate::stream::StreamReducer;

const EVENT_CHANNEL_CAPACITY: usize = 1600;
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for Bedrock stream";

/// The Converse runtime endpoint in `region`.
pub fn runtime_endpoint(region: &str) -> String {
    format!("https://bedrock-runtime.{region}.amazonaws.com")
}

/// The region a standard runtime endpoint is in.
pub fn endpoint_region(base_url: &str) -> Option<String> {
    let host = url::Url::parse(base_url).ok()?.host_str()?.to_lowercase();
    let rest = host
        .strip_prefix("bedrock-runtime-fips.")
        .or_else(|| host.strip_prefix("bedrock-runtime."))?;
    let region = rest
        .strip_suffix(".amazonaws.com")
        .or_else(|| rest.strip_suffix(".amazonaws.com.cn"))?;
    (!region.is_empty()
        && region
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'))
    .then(|| region.to_string())
}

/// A path segment as the SDK encodes a model id: unreserved characters kept.
fn encode_segment(segment: &str) -> String {
    segment
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// The request for one Converse stream.
pub fn converse_stream_request(model: &BedrockModel, body: &Map<String, Value>) -> Request {
    let url = format!(
        "{}/model/{}/converse-stream",
        model.base_url.trim_end_matches('/'),
        encode_segment(&model.id)
    );
    let mut request = Request::new(Method::POST, url).with_json(&Value::Object(body.clone()));
    request
        .headers
        .insert("content-type", HeaderValue::from_static("application/json"));
    request.headers.insert(
        "accept",
        HeaderValue::from_static("application/vnd.amazon.eventstream"),
    );
    request
}

/// Sends a signed request and streams its events.
pub async fn converse_stream<T: HttpTransport>(
    transport: &T,
    model: &BedrockModel,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let response = transport.stream(http_request).await?;
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    tokio::spawn(read_frames(
        response.bytes,
        StreamReducer::new(model),
        idle_timeout,
        tx,
    ));
    Ok(rx)
}

async fn read_frames(
    mut bytes: ByteStream,
    mut reducer: StreamReducer,
    idle_timeout: Duration,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    let mut frames = Frames::default();
    let result: Result<(), StreamError> = loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            next = timeout(idle_timeout, bytes.next()) => next,
        };
        let chunk = match next {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => break Err(StreamError::new(error.to_string())),
            Ok(None) => break frames.finish().and_then(|()| reducer.finish()),
            Err(_) => break Err(StreamError::new(IDLE_TIMEOUT_ERROR_MESSAGE)),
        };
        let pushed = frames.push(&chunk, |frame| reducer.push(frame));
        if let Err(error) = pushed {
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
