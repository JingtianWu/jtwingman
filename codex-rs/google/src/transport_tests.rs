use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn model(base_url: &str, id: &str) -> GoogleModel {
    GoogleModel {
        provider: "google".to_string(),
        id: id.to_string(),
        api: "google-generative-ai".to_string(),
        base_url: base_url.to_string(),
        reasoning: true,
        input: vec!["text".to_string()],
    }
}

#[test]
fn the_url_names_the_models_streaming_endpoint() {
    assert_eq!(
        request_url(&model(
            "https://generativelanguage.googleapis.com",
            "google/gemini-3-pro"
        )),
        Ok("https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro:streamGenerateContent?alt=sse".to_string())
    );
    assert_eq!(
        request_url(&model("https://proxy.test/v1/?x=1", "tunedModels/mine")),
        Ok("https://proxy.test/v1/tunedModels/mine:streamGenerateContent?alt=sse".to_string())
    );
}

#[test]
fn a_key_goes_in_googles_header_and_a_sign_in_token_as_a_bearer() {
    let request = stream_http_request(
        &model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-3-pro"),
        Some("AIza-key"),
        &HeaderMap::new(),
        &Map::new(),
    )
    .expect("request");
    assert_eq!(
        request
            .headers
            .get("x-goog-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("AIza-key")
    );
    let request = stream_http_request(
        &model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-3-pro"),
        Some(r#"{"token":"ya29.t","projectId":"p"}"#),
        &HeaderMap::new(),
        &Map::new(),
    )
    .expect("request");
    assert_eq!(
        request
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer ya29.t")
    );
}

#[test]
fn events_split_on_any_blank_line_and_errors_end_the_stream() {
    let mut frames = Frames::default();
    let mut chunks = Vec::new();
    frames
        .push(
            b"data: {\"a\":1}\r\n\r\ndata: [DONE]\r\rdata: {\"b\":2}\n\ndata: {\"c\"",
            |chunk| {
                chunks.push(chunk.clone());
                Ok(())
            },
        )
        .expect("frames");
    assert_eq!(chunks, vec![json!({ "a": 1 }), json!({ "b": 2 })]);
    assert_eq!(
        frames.finish().expect_err("incomplete").message,
        "Google SSE stream ended with an incomplete frame"
    );

    let mut frames = Frames::default();
    let error = frames
        .push(
            b"data: {\"error\":{\"message\":\"quota\",\"status\":\"RESOURCE_EXHAUSTED\"}}\n\n",
            |_| Ok(()),
        )
        .expect_err("error");
    assert_eq!(
        (error.message.as_str(), error.code.as_deref()),
        ("quota", Some("RESOURCE_EXHAUSTED"))
    );

    // An error sent as bare JSON without a delimiter is still read.
    let mut frames = Frames::default();
    frames
        .push(b"{\"error\":{\"message\":\"bad key\"}}", |_| Ok(()))
        .expect("frames");
    assert_eq!(frames.finish().expect_err("error").message, "bad key");
}

#[tokio::test]
async fn text_before_an_error_is_independent_of_network_chunk_boundaries() {
    use codex_protocol::conversation::AssistantBlock;

    let text = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hello\"}]}}]}\n\n";
    for error in [
        "data: {\"error\":{\"message\":\"quota\"}}\n\n",
        "data: malformed\n\n",
    ] {
        for chunks in [
            vec![format!("{text}{error}")],
            vec![text.to_string(), error.to_string()],
        ] {
            let bytes: ByteStream = futures::stream::iter(
                chunks
                    .into_iter()
                    .map(|chunk| Ok(chunk.into_bytes().into())),
            )
            .boxed();
            let (tx, mut rx) = mpsc::channel(20);
            read_chunks(
                bytes,
                StreamReducer::new(&model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-3-flash")),
                Duration::from_secs(1),
                tx,
            )
            .await;
            let mut deltas = String::new();
            let mut failed = None;
            while let Some(event) = rx.recv().await {
                match event {
                    AssistantMessageEvent::TextDelta { delta, .. } => deltas.push_str(&delta),
                    AssistantMessageEvent::Error { error, .. } => failed = Some(error),
                    _ => {}
                }
            }
            assert_eq!(deltas, "Hello");
            assert!(
                matches!(&failed.expect("error").content[..], [AssistantBlock::Text(block)] if block.text == "Hello")
            );
        }
    }
}

struct ScriptedTransport {
    /// Each attempt's body chunks; an attempt with `None` never sends anything.
    attempts: std::sync::Mutex<Vec<Option<Vec<&'static str>>>>,
    requests: std::sync::Mutex<Vec<Value>>,
}

impl HttpTransport for ScriptedTransport {
    async fn execute(&self, _req: Request) -> Result<codex_http_client::Response, TransportError> {
        Err(TransportError::Build("not used".to_string()))
    }

    async fn stream(
        &self,
        req: Request,
    ) -> Result<codex_http_client::StreamResponse, TransportError> {
        if let Some(body) = req.body.as_ref().and_then(|body| body.json()) {
            self.requests.lock().expect("lock").push(body.clone());
        }
        let attempt = self.attempts.lock().expect("lock").remove(0);
        let bytes: ByteStream = match attempt {
            Some(chunks) => futures::stream::iter(
                chunks
                    .into_iter()
                    .map(|chunk| Ok(bytes::Bytes::from_static(chunk.as_bytes()))),
            )
            .boxed(),
            None => futures::stream::pending().boxed(),
        };
        Ok(codex_http_client::StreamResponse {
            status: http::StatusCode::OK,
            headers: HeaderMap::new(),
            bytes,
        })
    }
}

const REPLY: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]},\"finishReason\":\"STOP\"}]}\n\n";

async fn reply_text(rx: &mut mpsc::Receiver<AssistantMessageEvent>) -> Option<String> {
    while let Some(event) = rx.recv().await {
        if let AssistantMessageEvent::Done { message, .. } = event {
            return message.content.iter().find_map(|block| match block {
                codex_protocol::conversation::AssistantBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            });
        }
    }
    None
}

#[tokio::test]
async fn a_stalled_gemini3_request_is_sent_again_with_minimal_thinking() {
    let model = model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-3-flash-preview");
    assert_eq!(
        first_response_retry(&model),
        Some(FIRST_RESPONSE_RETRY_DEFAULT)
    );
    let body: Map<String, Value> = json!({
        "generationConfig": { "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "HIGH" } },
    })
    .as_object()
    .cloned()
    .expect("object");
    let retry_body = first_response_retry_body(&model, &body).expect("retry body");
    assert_eq!(
        retry_body["generationConfig"]["thinkingConfig"],
        json!({ "thinkingLevel": "MINIMAL" })
    );
    let transport = ScriptedTransport {
        attempts: std::sync::Mutex::new(vec![None, Some(vec![REPLY])]),
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let request =
        stream_http_request(&model, Some("k"), &HeaderMap::new(), &body).expect("request");
    let retry =
        stream_http_request(&model, Some("k"), &HeaderMap::new(), &retry_body).expect("request");
    let mut rx = stream_generate_content_with_first_response_retry(
        &transport,
        &model,
        request,
        Some((Duration::from_millis(50), retry)),
        Duration::from_secs(5),
    )
    .await
    .expect("stream");
    assert_eq!(reply_text(&mut rx).await.as_deref(), Some("Hi"));
    let requests = transport.requests.lock().expect("lock").clone();
    assert_eq!(
        requests[1]["generationConfig"]["thinkingConfig"],
        json!({ "thinkingLevel": "MINIMAL" })
    );
}

#[tokio::test]
async fn a_prompt_first_chunk_is_not_retried_and_other_routes_wait_as_long_as_it_takes() {
    let flash = model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-3-flash-preview");
    let transport = ScriptedTransport {
        attempts: std::sync::Mutex::new(vec![Some(vec![
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"H\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"i\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        ])]),
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let request =
        stream_http_request(&flash, Some("k"), &HeaderMap::new(), &Map::new()).expect("request");
    let retry = request.clone();
    let mut rx = stream_generate_content_with_first_response_retry(
        &transport,
        &flash,
        request,
        Some((Duration::from_secs(5), retry)),
        Duration::from_secs(5),
    )
    .await
    .expect("stream");
    assert_eq!(reply_text(&mut rx).await.as_deref(), Some("Hi"));
    assert_eq!(transport.requests.lock().expect("lock").len(), 1);
    // A proxy or a Gemini 2.5 model gets no retry.
    assert_eq!(
        first_response_retry(&model("https://proxy.test/v1", "gemini-3-pro")),
        None
    );
    assert_eq!(
        first_response_retry(&model(DEFAULT_GOOGLE_API_BASE_URL, "gemini-2.5-pro")),
        None
    );
}

#[test]
fn vertex_names_the_publisher_model_under_the_project_and_location() {
    let mut vertex = model(
        "https://{location}-aiplatform.googleapis.com",
        "google/gemini-3-pro",
    );
    vertex.api = crate::GOOGLE_VERTEX_API.to_string();
    assert_eq!(
        vertex_request_url(&vertex, "my project", "us-central1"),
        "https://us-central1-aiplatform.googleapis.com/v1/projects/my%20project/locations/us-central1/publishers/google/models/gemini-3-pro:streamGenerateContent?alt=sse"
    );
    assert!(
        vertex_request_url(&vertex, "p", "eu")
            .starts_with("https://aiplatform.eu.rep.googleapis.com/v1/")
    );
    assert!(
        vertex_request_url(&vertex, "p", "global")
            .starts_with("https://aiplatform.googleapis.com/v1/")
    );
    vertex.base_url = "https://vertex.proxy.test/some/path".to_string();
    assert!(
        vertex_request_url(&vertex, "p", "global").starts_with("https://vertex.proxy.test/v1/")
    );
    let request = stream_http_request(
        &model("https://us-east5-aiplatform.googleapis.com", "x"),
        Some("AIza"),
        &HeaderMap::new(),
        &Map::new(),
    )
    .expect("request");
    assert!(request.headers.contains_key("x-goog-api-key"));
    assert!(is_vertex_base_url(
        "https://us-east5-aiplatform.googleapis.com/v1"
    ));
    assert!(!is_vertex_base_url(DEFAULT_GOOGLE_API_BASE_URL));
}
