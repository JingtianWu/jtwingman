use crate::auth::SharedAuthProvider;
use crate::endpoint::session::EndpointSession;
use crate::error::ApiError;
use crate::provider::Provider;
use bytes::Bytes;
use codex_client::HttpTransport;
use codex_client::RequestBody;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use serde::Deserialize;

/// Speech-to-text through the provider's `audio/transcriptions` endpoint.
pub struct TranscriptionClient<T: HttpTransport> {
    session: EndpointSession<T>,
}

/// One audio file to transcribe.
pub struct TranscriptionRequest<'a> {
    pub model: &'a str,
    /// The name it is uploaded under; the service reads the format from its extension.
    pub file_name: &'a str,
    pub mime_type: &'a str,
    pub audio: &'a [u8],
}

impl<T: HttpTransport> TranscriptionClient<T> {
    pub fn new(transport: T, provider: Provider, auth: SharedAuthProvider) -> Self {
        Self {
            session: EndpointSession::new(transport, provider, auth),
        }
    }

    fn path() -> &'static str {
        "audio/transcriptions"
    }

    pub async fn transcribe(&self, request: TranscriptionRequest<'_>) -> Result<String, ApiError> {
        let boundary = format!("codex-{}", uuid::Uuid::new_v4().simple());
        let body = multipart_body(&boundary, &request);
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}"))
                .map_err(|err| ApiError::Stream(err.to_string()))?,
        );
        let resp = self
            .session
            .execute_with(Method::POST, Self::path(), headers, None, |req| {
                req.body = Some(RequestBody::Raw(body.clone()));
            })
            .await?;
        let parsed: TranscriptionResponse =
            serde_json::from_slice(&resp.body).map_err(|e| ApiError::Stream(e.to_string()))?;
        let text = parsed.text.trim();
        if text.is_empty() {
            return Err(ApiError::Stream(
                "Audio transcription response missing text".to_string(),
            ));
        }
        Ok(text.to_string())
    }
}

fn form_value(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn multipart_body(boundary: &str, request: &TranscriptionRequest<'_>) -> Bytes {
    let mut body = Vec::with_capacity(request.audio.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{}\r\n",
            request.model
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            form_value(request.file_name),
            form_value(request.mime_type),
        )
        .as_bytes(),
    );
    body.extend_from_slice(request.audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Bytes::from(body)
}

#[derive(Debug, Deserialize)]
struct TranscriptionResponse {
    text: String,
}

#[cfg(test)]
#[path = "transcription_tests.rs"]
mod tests;
