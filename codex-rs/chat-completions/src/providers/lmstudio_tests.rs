use super::*;
use crate::test_support::model;
use codex_http_client::Response;
use codex_http_client::StreamResponse;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use tokio::sync::Notify;

#[test]
fn requests_read_usage_and_drop_patterns() {
    let mut lmstudio = model("lmstudio", "qwen", "http://localhost:1234/v1", "local");
    lmstudio.compat.insert(
        "unsupportedToolSchemaKeywords".to_string(),
        json!(["format", "pattern"]),
    );
    prepare(&mut lmstudio);
    assert_eq!(
        (
            &lmstudio.compat["supportsUsageInStreaming"],
            &lmstudio.compat["unsupportedToolSchemaKeywords"]
        ),
        (&json!(true), &json!(["format", "pattern"]))
    );
}

#[derive(Clone, Default)]
struct PausedLoadTransport {
    loads: Arc<AtomicUsize>,
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl HttpTransport for PausedLoadTransport {
    async fn execute(&self, request: Request) -> Result<Response, TransportError> {
        let body = if request.method == Method::GET {
            json!({ "models": [{ "key": "qwen", "max_context_length": 64000 }] })
        } else {
            self.loads.fetch_add(1, Ordering::SeqCst);
            self.started.notify_one();
            self.release.notified().await;
            json!({ "status": "loaded", "instance_id": "qwen-1" })
        };
        Ok(Response {
            status: http::StatusCode::OK,
            headers: HeaderMap::new(),
            body: body.to_string().into(),
        })
    }

    async fn stream(&self, _request: Request) -> Result<StreamResponse, TransportError> {
        unreachable!("preload only uses execute")
    }
}

#[tokio::test]
async fn cancelling_one_waiter_keeps_the_shared_load_alive() {
    let transport = PausedLoadTransport::default();
    let model = model(
        "lmstudio",
        "qwen",
        &format!("http://{}.test/v1", uuid::Uuid::new_v4()),
        "local",
    );
    let headers = HeaderMap::new();
    let mut first = Box::pin(prepare_for_inference(&transport, &model, None, &headers));
    tokio::select! {
        _ = transport.started.notified() => {}
        _ = &mut first => panic!("load must wait for release"),
    }
    let mut second = Box::pin(prepare_for_inference(&transport, &model, None, &headers));
    assert!(futures::poll!(&mut second).is_pending());
    drop(first);
    transport.release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .expect("the remaining caller finishes"),
        Some(PreparedModel {
            model_key: "qwen".to_string(),
            instance_id: Some("qwen-1".to_string()),
        })
    );
    assert_eq!(transport.loads.load(Ordering::SeqCst), 1);
    // Success is not cached: a later turn checks the server's current load state again.
    transport.release.notify_one();
    assert!(
        prepare_for_inference(&transport, &model, None, &headers)
            .await
            .is_some()
    );
    assert_eq!(transport.loads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_failed_shared_load_keeps_its_canonical_key_during_backoff() {
    use codex_http_client::ReqwestTransport;
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::body_json;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "models": [{
            "key": "qwen", "variants": ["qwen@q4"], "max_context_length": 32768,
        }] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/models/load"))
        .and(body_json(
            json!({ "model": "qwen", "context_length": 32768 }),
        ))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let transport = ReqwestTransport::new(reqwest::Client::new());
    let model = model(
        "lmstudio",
        "qwen@q4",
        &format!("{}/v1", server.uri()),
        "local",
    );
    for _ in 0..2 {
        assert_eq!(
            prepare_for_inference(&transport, &model, None, &HeaderMap::new()).await,
            Some(PreparedModel {
                model_key: "qwen".to_string(),
                instance_id: None,
            })
        );
    }
}

#[test]
fn keys_variants_and_credentials_resolve_as_lm_studio_expects() {
    assert_eq!(model_key(" LMStudio/qwen/qwen3 "), "qwen/qwen3");
    let models: Vec<Map<String, Value>> = vec![
        json!({ "key": "qwen/qwen3", "variants": ["qwen/qwen3@q4_k_m"] })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    ];
    assert_eq!(canonical_key("qwen/qwen3@Q4_K_M", &models), "qwen/qwen3");
    assert_eq!(canonical_key("other", &models), "other");
    let mut configured = HeaderMap::new();
    configured.insert("authorization", HeaderValue::from_static("Bearer old"));
    let headers = auth_headers(Some("secret"), &configured, true);
    assert_eq!(headers["authorization"], "Bearer secret");
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(
        auth_headers(Some(LOCAL_KEY_PLACEHOLDER), &HeaderMap::new(), false).len(),
        0
    );
    assert_eq!(
        redact("bad token secret here", &headers),
        "bad token *** here"
    );
    assert_eq!(backoff(1), Duration::from_secs(5));
    assert_eq!(backoff(4), Duration::from_secs(40));
    assert_eq!(backoff(10), Duration::from_secs(300));
}
