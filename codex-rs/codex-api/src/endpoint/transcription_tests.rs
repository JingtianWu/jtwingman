use super::*;
use crate::auth::AuthProvider;
use crate::provider::RetryConfig;
use codex_client::Request;
use codex_client::Response;
use codex_client::StreamResponse;
use codex_client::TransportError;
use http::StatusCode;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone)]
struct CapturingTransport {
    last_request: Arc<Mutex<Option<Request>>>,
    response_body: &'static str,
}

impl HttpTransport for CapturingTransport {
    async fn execute(&self, req: Request) -> Result<Response, TransportError> {
        *self.last_request.lock().expect("lock request store") = Some(req);
        Ok(Response {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: self.response_body.into(),
        })
    }

    async fn stream(&self, _req: Request) -> Result<StreamResponse, TransportError> {
        Err(TransportError::Build("stream should not run".to_string()))
    }
}

#[derive(Clone, Default)]
struct DummyAuth;

impl AuthProvider for DummyAuth {
    fn add_auth_headers(&self, _headers: &mut HeaderMap) {}
}

fn provider() -> Provider {
    Provider {
        name: "test".to_string(),
        base_url: "https://example.com/v1".to_string(),
        query_params: None,
        headers: HeaderMap::new(),
        retry: RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(1),
            retry_429: false,
            retry_5xx: true,
            retry_transport: true,
        },
        stream_idle_timeout: Duration::from_secs(1),
    }
}

fn client(
    response_body: &'static str,
) -> (TranscriptionClient<CapturingTransport>, CapturingTransport) {
    let transport = CapturingTransport {
        last_request: Arc::new(Mutex::new(None)),
        response_body,
    };
    (
        TranscriptionClient::new(transport.clone(), provider(), Arc::new(DummyAuth)),
        transport,
    )
}

fn request() -> TranscriptionRequest<'static> {
    TranscriptionRequest {
        model: "gpt-4o-transcribe",
        file_name: "memo.m4a",
        mime_type: "audio/x-m4a",
        audio: b"AUDIO",
    }
}

#[tokio::test]
async fn posts_the_file_and_model_as_a_form_and_returns_the_text() {
    let (client, transport) = client(r#"{"text":"  Buy milk.  "}"#);
    let text = client.transcribe(request()).await.expect("transcript");
    let request = transport
        .last_request
        .lock()
        .expect("lock request store")
        .clone()
        .expect("request should be captured");
    let content_type = request
        .headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap_or_default()
        .to_string();
    let body = match request.body {
        Some(RequestBody::Raw(body)) => String::from_utf8_lossy(&body).into_owned(),
        _ => String::new(),
    };
    assert_eq!(
        (text.as_str(), request.method, request.url.as_str(), body),
        (
            "Buy milk.",
            Method::POST,
            "https://example.com/v1/audio/transcriptions",
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-4o-transcribe\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"memo.m4a\"\r\nContent-Type: audio/x-m4a\r\n\r\nAUDIO\r\n--{boundary}--\r\n"
            ),
        )
    );
}

#[tokio::test]
async fn an_empty_transcript_is_an_error() {
    let (client, _transport) = client(r#"{"text":"   "}"#);
    assert!(client.transcribe(request()).await.is_err());
}
