use std::collections::BTreeMap;

use pretty_assertions::assert_eq;
use serde_json::Value;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

#[tokio::test]
async fn a_stalled_key_exchange_times_out_without_saving_a_profile() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/keys"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "key": "late-key" }))
                .set_delay(std::time::Duration::from_secs(60)),
        )
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(35),
        store_key(
            &store,
            &OpenRouterEndpoints::stand_in(&server.uri()),
            "code",
            "verifier",
        ),
    )
    .await
    .expect("key exchange must time out")
    .expect_err("request timed out");
    assert!(
        error.starts_with("OpenRouter's key exchange failed:"),
        "{error}"
    );
    assert!(store.load().expect("load").profiles.is_empty());
}

#[tokio::test]
async fn a_browser_sign_in_stores_the_issued_api_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/keys"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "key": "sk-or-issued", "user_id": "user-7" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let sign_in = start_browser_sign_in(
        store.clone(),
        OpenRouterEndpoints::stand_in(&server.uri()),
        Some(0),
        false,
    )
    .expect("start");

    let auth_url = url::Url::parse(&sign_in.auth_url).expect("auth url");
    let query: BTreeMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(auth_url.path(), "/auth");
    let callback_url = url::Url::parse(&query["callback_url"]).expect("callback url");
    assert_eq!(
        (
            callback_url.host_str(),
            callback_url.path(),
            query["code_challenge_method"].as_str()
        ),
        (Some("localhost"), CALLBACK_PATH, "S256")
    );

    // OpenRouter appends the code to the callback URL it was given.
    let mut returned = callback_url.clone();
    returned.set_host(Some("127.0.0.1")).expect("host");
    returned.query_pairs_mut().append_pair("code", "code-1");
    let page = http_client()
        .get(returned.as_str())
        .send()
        .await
        .expect("callback")
        .text()
        .await
        .expect("page");
    assert!(page.contains("Signed in to OpenRouter"), "{page}");
    sign_in.wait().await.expect("signed in");

    let requests = server.received_requests().await.expect("requests");
    let exchange: Value = serde_json::from_slice(&requests[0].body).expect("json");
    assert_eq!(
        (
            exchange["code"].as_str(),
            exchange["code_challenge_method"].as_str()
        ),
        (Some("code-1"), Some("S256"))
    );
    assert_eq!(
        challenge(exchange["code_verifier"].as_str().expect("verifier")),
        query["code_challenge"]
    );
    assert_eq!(
        store.load().expect("load").profiles[PROFILE_ID],
        ProfileCredential::ApiKey {
            provider: OPENROUTER_PROVIDER_ID.to_string(),
            key: "sk-or-issued".to_string(),
            email: None,
            display_name: Some("OpenRouter user-7".to_string()),
            metadata: BTreeMap::from([
                ("authFlow".to_string(), "oauth-pkce".to_string()),
                ("userId".to_string(), "user-7".to_string()),
            ]),
        }
    );
}

#[tokio::test]
async fn a_refused_exchange_ends_the_sign_in_with_openrouters_message() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/auth/keys"))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(json!({ "error": { "message": "bad code" } })),
        )
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let sign_in = start_browser_sign_in(
        ProfileStore::new(folder.path()),
        OpenRouterEndpoints::stand_in(&server.uri()),
        Some(0),
        false,
    )
    .expect("start");
    let auth_url = url::Url::parse(&sign_in.auth_url).expect("auth url");
    let callback = auth_url
        .query_pairs()
        .find(|(name, _)| name == "callback_url")
        .map(|(_, value)| value.into_owned())
        .expect("callback url");
    let mut returned = url::Url::parse(&callback).expect("callback url");
    returned.set_host(Some("127.0.0.1")).expect("host");
    returned.query_pairs_mut().append_pair("code", "code-1");
    http_client()
        .get(returned.as_str())
        .send()
        .await
        .expect("callback");
    let error = sign_in.wait().await.expect_err("refused");
    assert_eq!(
        error.to_string(),
        "OpenRouter's key exchange failed (400 Bad Request): bad code"
    );
}
