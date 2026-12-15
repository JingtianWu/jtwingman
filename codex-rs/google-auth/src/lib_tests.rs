use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

/// One test, since it sets the process's ADC path.
#[tokio::test]
async fn an_authorized_user_file_signs_requests_with_its_refreshed_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ya29.test",
            "expires_in": 3600,
            "token_type": "Bearer",
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("adc.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "type": "authorized_user",
            "client_id": "id",
            "client_secret": "secret",
            "refresh_token": "refresh",
            "quota_project_id": "my-project",
            "token_uri": format!("{}/token", server.uri()),
        })
        .to_string(),
    )
    .expect("adc");
    unsafe {
        std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", &file);
    }

    assert!(adc_available());
    assert_eq!(adc_project_id().as_deref(), Some("my-project"));
    let headers = auth_headers().await.expect("headers");
    assert_eq!(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer ya29.test")
    );
    assert_eq!(
        headers
            .get("x-goog-user-project")
            .and_then(|value| value.to_str().ok()),
        Some("my-project")
    );
}
