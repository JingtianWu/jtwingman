//! Form-encoded OAuth requests and their JSON answers, for providers whose token endpoints
//! take parameters the shared token client does not send (xAI's device grant, Chutes' client
//! secret).

use std::io;
use std::time::Duration;

use codex_http_client::HttpClient;
use serde_json::Value;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn http_client() -> HttpClient {
    crate::default_client::create_client()
}

/// A response body as JSON, else `Null`, with its text.
pub(crate) async fn read_body(
    response: codex_http_client::HttpResponse,
) -> io::Result<(http::HeaderMap, Value, String)> {
    let success = response.status().is_success();
    let headers = response.headers().clone();
    let bytes = response.bytes().await.map_err(io::Error::other)?;
    let text = if success {
        // Never repair token bytes before persisting a rotating credential.
        std::str::from_utf8(&bytes)
            .map_err(io::Error::other)?
            .to_string()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok((headers, json, text))
}

pub(crate) fn text_field<'a>(json: &'a Value, key: &str) -> Option<&'a str> {
    json.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// `<context> failed (<status>): <error> (<description>)`.
pub(crate) fn oauth_error(context: &str, status: u16, json: &Value) -> String {
    match (
        text_field(json, "error"),
        text_field(json, "error_description"),
    ) {
        (Some(error), Some(description)) => {
            format!("{context} failed ({status}): {error} ({description})")
        }
        (Some(error), None) => format!("{context} failed ({status}): {error}"),
        _ => format!("{context} failed ({status})"),
    }
}

pub(crate) async fn post_form(
    url: &str,
    form: &[(&str, &str)],
) -> io::Result<codex_http_client::HttpResponse> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form.iter().copied())
        .finish();
    http_client()
        .post(url)
        .timeout(REQUEST_TIMEOUT)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(io::Error::other)
}
