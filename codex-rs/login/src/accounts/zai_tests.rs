use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

#[tokio::test]
async fn a_coding_plan_key_without_the_newest_model_lands_on_its_older_one() {
    let server = MockServer::start().await;
    // The general endpoints refuse the key.
    Mock::given(method("POST"))
        .and(path("/api/paas/v4/chat/completions"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    // The coding plan lacks GLM-5.3 but serves GLM-5.1.
    Mock::given(method("POST"))
        .and(path("/api/coding/paas/v4/chat/completions"))
        .and(body_partial_json(json!({ "model": "glm-5.3" })))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(json!({ "error": { "code": "1211" } })),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/coding/paas/v4/chat/completions"))
        .and(header("authorization", "Bearer zk"))
        .and(body_partial_json(
            json!({ "model": "glm-5.1", "max_tokens": 1, "stream": false }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "choices": [] })))
        .mount(&server)
        .await;
    assert_eq!(
        detect_endpoint("zk", None, Some(&server.uri())).await,
        Some(ZaiEndpoint {
            endpoint: "coding-global",
            base_url: "https://api.z.ai/api/coding/paas/v4".to_string(),
            model_id: "glm-5.1",
        })
    );
}

#[tokio::test]
async fn a_chosen_endpoint_is_the_only_one_tried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/paas/v4/chat/completions"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        detect_endpoint("zk", Some("cn"), Some(&server.uri())).await,
        None
    );
}

#[tokio::test]
async fn null_error_fields_fall_back_to_top_level_details() {
    for body in [
        json!({ "error": { "code": null }, "code": 1311 }),
        json!({ "error": { "message": null }, "msg": "model not found" }),
        json!({ "msg": null, "message": "模型不存在" }),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/coding/paas/v4/chat/completions"))
            .and(body_partial_json(json!({ "model": "glm-5.3" })))
            .respond_with(ResponseTemplate::new(400).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/coding/paas/v4/chat/completions"))
            .and(body_partial_json(json!({ "model": "glm-5.1" })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            detect_endpoint("zk", Some("coding-global"), Some(&server.uri())).await,
            Some(ZaiEndpoint {
                endpoint: "coding-global",
                base_url: "https://api.z.ai/api/coding/paas/v4".to_string(),
                model_id: "glm-5.1",
            })
        );
    }
}

#[tokio::test]
async fn oversized_error_bodies_do_not_drive_model_fallback() {
    let server = MockServer::start().await;
    // The reference accepts at most 16 MiB, including JSON whitespace.
    let mut body = br#"{"code":1211}"#.to_vec();
    body.resize(16 * 1024 * 1024 + 1, b' ');
    Mock::given(method("POST"))
        .and(path("/api/coding/paas/v4/chat/completions"))
        .and(body_partial_json(json!({ "model": "glm-5.3" })))
        .respond_with(ResponseTemplate::new(400).set_body_bytes(body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/coding/paas/v4/chat/completions"))
        .and(body_partial_json(json!({ "model": "glm-5.1" })))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    assert_eq!(
        detect_endpoint("zk", Some("coding-global"), Some(&server.uri())).await,
        None
    );
}

#[test]
fn a_missing_model_is_told_apart_from_other_refusals() {
    let failed = |status, code: Option<&str>, message: Option<&str>| Probe::Failed {
        status: Some(status),
        code: code.map(str::to_string),
        message: message.map(str::to_string),
    };
    assert!(failed(404, None, None).lacks_model());
    assert!(failed(400, None, Some("The model glm-5.3 does not exist")).lacks_model());
    assert!(failed(400, None, Some("模型不存在")).lacks_model());
    assert!(!failed(400, None, Some("bad request")).lacks_model());
    assert!(!failed(401, None, Some("model not found")).lacks_model());
}
