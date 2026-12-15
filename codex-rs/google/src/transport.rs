//! The Gemini API over HTTP and server-sent events, on JT's HTTP transport.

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
use serde_json::Map;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::model::GoogleModel;
use crate::model::strip_provider_prefix;
use crate::stream::StreamError;
use crate::stream::StreamReducer;

/// The Gemini API's own root (`DEFAULT_GOOGLE_API_BASE_URL`).
pub const DEFAULT_GOOGLE_API_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const IDLE_TIMEOUT_ERROR_MESSAGE: &str = "idle timeout waiting for Google";
const EVENT_CHANNEL_CAPACITY: usize = 1600;

/// The API root a base URL names: the default for none, `/v1beta` on Google's own host when it
/// names no path, without credentials, query or fragment.
pub fn normalize_api_base_url(base_url: &str) -> String {
    let raw = base_url.trim().trim_end_matches('/');
    let raw = if raw.is_empty() {
        DEFAULT_GOOGLE_API_BASE_URL
    } else {
        raw
    };
    let Ok(mut url) = url::Url::parse(raw) else {
        return raw.to_string();
    };
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    if url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("generativelanguage.googleapis.com"))
        && url.path().trim_end_matches('/').is_empty()
    {
        url.set_path("/v1beta");
    }
    url.to_string().trim_end_matches('/').to_string()
}

/// A model id as the API's resource path.
pub fn model_path(model_id: &str) -> String {
    if model_id.starts_with("models/") || model_id.starts_with("tunedModels/") {
        model_id.to_string()
    } else {
        format!("models/{}", strip_provider_prefix(model_id))
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The Vertex project: `GOOGLE_CLOUD_PROJECT`, else `GCLOUD_PROJECT`.
fn vertex_project() -> Result<String, String> {
    env("GOOGLE_CLOUD_PROJECT").or_else(|| env("GCLOUD_PROJECT")).ok_or_else(|| {
        "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options.".to_string()
    })
}

/// The Vertex location: `GOOGLE_CLOUD_LOCATION`.
fn vertex_location() -> Result<String, String> {
    env("GOOGLE_CLOUD_LOCATION").ok_or_else(|| {
        "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options."
            .to_string()
    })
}

/// The Vertex host for a location, or the origin of a configured endpoint.
fn vertex_origin(base_url: &str, location: &str) -> String {
    let configured = base_url.trim();
    if !configured.is_empty() && !configured.contains("{location}") {
        if let Ok(url) = url::Url::parse(configured) {
            return url.origin().ascii_serialization();
        }
        return configured.trim_end_matches('/').to_string();
    }
    match location {
        "global" => "https://aiplatform.googleapis.com".to_string(),
        // Multi-regions take the location in their own host.
        "eu" | "us" => format!("https://aiplatform.{location}.rep.googleapis.com"),
        _ => format!("https://{location}-aiplatform.googleapis.com"),
    }
}

/// Whether a base URL is a Vertex AI host.
pub fn is_vertex_base_url(base_url: &str) -> bool {
    url::Url::parse(base_url.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_lowercase))
        .is_some_and(|host| {
            host == "aiplatform.googleapis.com"
                || host.ends_with("-aiplatform.googleapis.com")
                || host == "aiplatform.eu.rep.googleapis.com"
                || host == "aiplatform.us.rep.googleapis.com"
        })
}

/// Whether the model is served through Vertex AI.
pub fn is_vertex(model: &GoogleModel) -> bool {
    model.api == crate::GOOGLE_VERTEX_API
}

/// The streaming endpoint for the model: AI Studio's model path, or Vertex's publisher model under
/// the project and location.
pub fn request_url(model: &GoogleModel) -> Result<String, String> {
    if !is_vertex(model) {
        return Ok(format!(
            "{}/{}:streamGenerateContent?alt=sse",
            normalize_api_base_url(&model.base_url),
            model_path(&model.id)
        ));
    }
    Ok(vertex_request_url(
        model,
        &vertex_project()?,
        &vertex_location()?,
    ))
}

/// Vertex's streaming endpoint for the model in `project` and `location`.
pub(crate) fn vertex_request_url(model: &GoogleModel, project: &str, location: &str) -> String {
    let encode = |value: &str| {
        url::form_urlencoded::byte_serialize(value.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    format!(
        "{}/v1/projects/{}/locations/{}/publishers/google/models/{}:streamGenerateContent?alt=sse",
        vertex_origin(&model.base_url, location),
        encode(project),
        encode(location),
        encode(strip_provider_prefix(&model.id)),
    )
}

/// The credential header: a JSON sign-in token as a bearer, else the API key.
fn auth_header(api_key: &str) -> (&'static str, String) {
    let token = api_key
        .starts_with('{')
        .then(|| serde_json::from_str::<Value>(api_key).ok())
        .flatten()
        .and_then(|value| value.get("token")?.as_str().map(str::to_string))
        .filter(|token| !token.is_empty());
    match token {
        Some(token) => ("authorization", format!("Bearer {token}")),
        None => ("x-goog-api-key", api_key.to_string()),
    }
}

/// The request: JSON, the credential, then the provider's own headers.
pub fn stream_http_request(
    model: &GoogleModel,
    api_key: Option<&str>,
    headers: &HeaderMap,
    body: &Map<String, Value>,
) -> Result<Request, String> {
    let mut all = HeaderMap::new();
    all.insert("content-type", HeaderValue::from_static("application/json"));
    all.insert("accept", HeaderValue::from_static("text/event-stream"));
    if let Some(api_key) = api_key.filter(|key| !key.is_empty()) {
        // Vertex takes a key as is; Google Cloud credentials come with `headers`.
        let (name, value) = if is_vertex(model) {
            ("x-goog-api-key", api_key.to_string())
        } else {
            auth_header(api_key)
        };
        all.insert(
            name,
            HeaderValue::from_str(&value)
                .map_err(|_| "invalid Google request header".to_string())?,
        );
    }
    all.extend(headers.clone());
    let mut request =
        Request::new(Method::POST, request_url(model)?).with_json(&Value::Object(body.clone()));
    request.headers = all;
    Ok(request)
}

/// The end of the first event in `text`: where it ends and where the next begins. An event
/// ends at two line breaks, each `\r\n`, `\r` or `\n`.
fn event_boundary(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let line_break = |at: usize| -> Option<usize> {
        match bytes.get(at) {
            Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => Some(2),
            Some(b'\r') | Some(b'\n') => Some(1),
            _ => None,
        }
    };
    let mut at = 0;
    while at < bytes.len() {
        if let Some(first) = line_break(at) {
            if let Some(second) = line_break(at + first) {
                return Some((at, at + first + second));
            }
            at += first;
        } else {
            at += 1;
        }
    }
    None
}

fn event_data(event: &str) -> String {
    event
        .split("\r\n")
        .flat_map(|line| line.split(['\r', '\n']))
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A chunk Google sent as an error.
fn chunk_error(chunk: &Value) -> Option<StreamError> {
    let error = chunk.get("error")?.as_object()?;
    Some(StreamError {
        message: error
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .unwrap_or("Google stream failed")
            .to_string(),
        code: Some(
            error
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("GOOGLE_STREAM_ERROR")
                .to_string(),
        ),
    })
}

/// Server-sent events from Gemini.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    buffer: String,
    pending: Vec<u8>,
}

impl Frames {
    /// Consume complete events in order, retaining earlier output if a later event fails.
    pub(crate) fn push(
        &mut self,
        bytes: &[u8],
        mut consume: impl FnMut(&Value) -> Result<(), StreamError>,
    ) -> Result<(), StreamError> {
        self.pending.extend_from_slice(bytes);
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(text) => text.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(StreamError::new("Google stream is not valid UTF-8")),
        };
        let rest = self.pending.split_off(valid);
        let text = std::mem::replace(&mut self.pending, rest);
        self.buffer.push_str(&String::from_utf8_lossy(&text));
        while let Some((end, next)) = event_boundary(&self.buffer) {
            let data = event_data(&self.buffer[..end]);
            self.buffer.drain(..next);
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let chunk: Value = serde_json::from_str(&data)
                .map_err(|_| StreamError::new("Google SSE stream returned malformed JSON"))?;
            if let Some(error) = chunk_error(&chunk) {
                return Err(error);
            }
            consume(&chunk)?;
        }
        Ok(())
    }

    /// The end of the stream: an error Google sent without its final delimiter, as bare JSON
    /// or a data frame; anything else unfinished is an incomplete frame.
    pub(crate) fn finish(&mut self) -> Result<(), StreamError> {
        if !self.pending.is_empty() {
            return Err(StreamError::new("Google stream is not valid UTF-8"));
        }
        let data = event_data(&self.buffer);
        let trimmed = self.buffer.trim();
        let payload = if data.is_empty() {
            trimmed
        } else {
            data.as_str()
        };
        if payload.is_empty() || (data.is_empty() && !payload.starts_with('{')) {
            return Ok(());
        }
        let incomplete = || StreamError::new("Google SSE stream ended with an incomplete frame");
        let chunk: Value = serde_json::from_str(payload).map_err(|_| incomplete())?;
        Err(chunk_error(&chunk).unwrap_or_else(incomplete))
    }
}

/// How long a Gemini 3 request on Google's own API waits for its first chunk before it is sent
/// again with minimal thinking.
const FIRST_RESPONSE_RETRY_DEFAULT: Duration = Duration::from_secs(45);
/// Overrides that wait in milliseconds; `0` turns the retry off.
pub const FIRST_RESPONSE_RETRY_ENV_VAR: &str = "CODEX_GOOGLE_GEMINI_FIRST_RESPONSE_RETRY_MS";

/// Whether a base URL is Google AI Studio's own API.
pub fn is_official_ai_studio_base_url(base_url: &str) -> bool {
    let raw = base_url.trim();
    let raw = if raw.is_empty() {
        DEFAULT_GOOGLE_API_BASE_URL
    } else {
        raw
    };
    url::Url::parse(raw).is_ok_and(|url| {
        let href = url.as_str().trim_end_matches('/');
        href == "https://generativelanguage.googleapis.com" || href == DEFAULT_GOOGLE_API_BASE_URL
    })
}

/// The first-response wait for a request, when it gets one: Gemini 3 on AI Studio's own API.
pub fn first_response_retry(model: &GoogleModel) -> Option<Duration> {
    if model.api != crate::GOOGLE_GENERATIVE_AI_API
        || !is_official_ai_studio_base_url(&model.base_url)
        || !crate::model::is_gemini3_thinking_level(&model.id)
    {
        return None;
    }
    let wait = match std::env::var(FIRST_RESPONSE_RETRY_ENV_VAR) {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<u64>()
            .map(Duration::from_millis)
            .unwrap_or(FIRST_RESPONSE_RETRY_DEFAULT),
        _ => FIRST_RESPONSE_RETRY_DEFAULT,
    };
    (!wait.is_zero()).then_some(wait)
}

/// The body sent again after a stall: the smallest Gemini 3 level, thoughts not streamed, so the
/// model's first visible token comes first.
pub fn first_response_retry_body(
    model: &GoogleModel,
    body: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    let level = crate::thinking::gemini3_level(&model.id, Some("off"), None)?;
    let mut body = body.clone();
    let generation = body
        .entry("generationConfig")
        .or_insert_with(|| Value::Object(Map::new()));
    if !generation.is_object() {
        *generation = Value::Object(Map::new());
    }
    let generation = generation.as_object_mut()?;
    let thinking = generation
        .entry("thinkingConfig")
        .or_insert_with(|| Value::Object(Map::new()));
    if !thinking.is_object() {
        *thinking = Value::Object(Map::new());
    }
    let thinking = thinking.as_object_mut()?;
    thinking.remove("thinkingBudget");
    thinking.remove("includeThoughts");
    thinking.insert(
        "thinkingLevel".to_string(),
        Value::String(level.to_string()),
    );
    Some(body)
}

/// Sends a request that is sent again once if no chunk arrives within `wait`: the stalled attempt
/// is dropped, and the retry waits as long as it takes. A refusal or an error chunk is reported,
/// not retried.
pub async fn stream_generate_content_with_first_response_retry<T: HttpTransport>(
    transport: &T,
    model: &GoogleModel,
    http_request: Request,
    retry: Option<(Duration, Request)>,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let Some((wait, retry_request)) = retry else {
        return stream_generate_content(transport, model, http_request, idle_timeout).await;
    };
    let first = timeout(wait, async {
        let response = transport.stream(http_request).await?;
        let mut bytes = response.bytes;
        // Bytes read while waiting are handed on as they came.
        let mut seen: Vec<Result<bytes::Bytes, TransportError>> = Vec::new();
        let mut probe = Frames::default();
        loop {
            match bytes.next().await {
                Some(Ok(chunk)) => {
                    let mut produced = false;
                    let failed = probe
                        .push(&chunk, |_| {
                            produced = true;
                            Ok(())
                        })
                        .is_err();
                    let produced = produced || failed;
                    seen.push(Ok(chunk));
                    if produced {
                        break;
                    }
                }
                Some(Err(error)) => {
                    seen.push(Err(error));
                    break;
                }
                None => break,
            }
        }
        let replay: ByteStream = futures::stream::iter(seen).chain(bytes).boxed();
        Ok::<ByteStream, TransportError>(replay)
    })
    .await;
    match first {
        Ok(Ok(bytes)) => {
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            tokio::spawn(read_chunks(
                bytes,
                StreamReducer::new(model),
                idle_timeout,
                tx,
            ));
            Ok(rx)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => stream_generate_content(transport, model, retry_request, idle_timeout).await,
    }
}

/// Sends one request and streams its events.
pub async fn stream_generate_content<T: HttpTransport>(
    transport: &T,
    model: &GoogleModel,
    http_request: Request,
    idle_timeout: Duration,
) -> Result<mpsc::Receiver<AssistantMessageEvent>, TransportError> {
    let response = transport.stream(http_request).await?;
    let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let reducer = StreamReducer::new(model);
    tokio::spawn(read_chunks(response.bytes, reducer, idle_timeout, tx));
    Ok(rx)
}

async fn read_chunks(
    mut bytes: ByteStream,
    mut reducer: StreamReducer,
    idle_timeout: Duration,
    tx: mpsc::Sender<AssistantMessageEvent>,
) {
    reducer.start();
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
        let pushed = frames.push(&chunk, |chunk| reducer.push(chunk));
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
