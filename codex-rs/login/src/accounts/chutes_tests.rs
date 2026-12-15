use std::collections::BTreeMap;

use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

fn form(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .expect("a free port")
}

fn app(redirect_uri: String) -> ChutesApp {
    ChutesApp {
        client_id: "cid_test".to_string(),
        client_secret: Some("secret".to_string()),
        redirect_uri,
        scopes: DEFAULT_SCOPES.to_string(),
    }
}

#[tokio::test]
async fn a_browser_sign_in_stores_the_chutes_account_with_its_app() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/idp/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "chutes-access", "refresh_token": "chutes-refresh", "expires_in": 3600,
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/idp/userinfo"))
        .and(header("authorization", "Bearer chutes-access"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "username": "me", "sub": "u-1" })),
        )
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let redirect_uri = format!("http://127.0.0.1:{}/oauth-callback", free_port());
    let sign_in = start_browser_sign_in(
        store.clone(),
        ChutesEndpoints {
            idp: format!("{}/idp", server.uri()),
        },
        app(redirect_uri.clone()),
        false,
    )
    .expect("start");
    let query: BTreeMap<String, String> = url::Url::parse(&sign_in.auth_url)
        .expect("auth url")
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        (
            query["client_id"].as_str(),
            query["redirect_uri"].as_str(),
            query["scope"].as_str()
        ),
        ("cid_test", redirect_uri.as_str(), DEFAULT_SCOPES)
    );
    http_client()
        .get(format!(
            "{redirect_uri}?state={}&code=code-1",
            query["state"]
        ))
        .send()
        .await
        .expect("callback");
    sign_in.wait().await.expect("signed in");

    let requests = server.received_requests().await.expect("requests");
    let exchange = form(&requests[0].body);
    assert_eq!(
        (
            exchange["grant_type"].as_str(),
            exchange["client_secret"].as_str(),
            exchange["redirect_uri"].as_str()
        ),
        ("authorization_code", "secret", redirect_uri.as_str())
    );
    let Some(ProfileCredential::OAuth {
        access,
        expires,
        email,
        metadata,
        ..
    }) = store
        .load()
        .expect("load")
        .profiles
        .get("chutes:me")
        .cloned()
    else {
        panic!("a sign-in");
    };
    // Stored as expiring five minutes before Chutes says.
    assert_eq!(
        (
            access.as_str(),
            (expires - now_ms() + 30_000) / 60_000,
            email.as_deref(),
            metadata.client_id.as_deref(),
            metadata.account_id.as_deref()
        ),
        (
            "chutes-access",
            55,
            Some("me"),
            Some("cid_test"),
            Some("u-1")
        )
    );
}

#[test]
fn a_return_address_off_this_machine_is_refused() {
    for redirect_uri in [
        "https://127.0.0.1:1456/oauth-callback",
        "http://example.com:1456/oauth-callback",
    ] {
        assert!(callback_options(redirect_uri).is_err(), "{redirect_uri}");
    }
    let options = callback_options(DEFAULT_REDIRECT_URI).expect("options");
    assert_eq!(
        (options.port, options.callback_path.as_str()),
        (1456, "/oauth-callback")
    );
}

#[tokio::test]
async fn an_ipv6_return_address_accepts_the_callback() {
    let server = BoundCallbackServer::bind(
        callback_options("http://[::1]:0/oauth-callback").expect("options"),
    )
    .expect("bind");
    let redirect_uri = server.redirect_uri();
    let server = server.serve(
        "state".to_string(),
        Box::new(|code| {
            Box::pin(async move {
                assert_eq!(code, "code-1");
                Ok(())
            })
        }),
    );
    let result = http_client()
        .get(format!("{redirect_uri}?state=state&code=code-1"))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await;
    if result.is_err() {
        server.cancel_handle().notify_one();
    }
    let finished = server.wait().await;
    assert_eq!(result.expect("callback").status(), http::StatusCode::OK);
    finished.expect("completed");
}

#[tokio::test]
async fn a_stalled_userinfo_request_does_not_discard_the_issued_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/idp/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access", "refresh_token": "refresh", "expires_in": 3600,
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/idp/userinfo"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "username": "late" }))
                .set_delay(std::time::Duration::from_secs(60)),
        )
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    tokio::time::timeout(
        std::time::Duration::from_secs(35),
        complete(
            &store,
            &ChutesEndpoints {
                idp: format!("{}/idp", server.uri()),
            },
            &app(DEFAULT_REDIRECT_URI.to_string()),
            "code",
            "verifier",
        ),
    )
    .await
    .expect("userinfo must time out")
    .expect("tokens saved");
    assert!(matches!(
        &store.load().expect("load").profiles["chutes:default"],
        ProfileCredential::OAuth { access, refresh, .. }
            if access == "access" && refresh == "refresh"
    ));
}

#[tokio::test]
async fn the_refresher_uses_the_sign_ins_app_and_tells_refused_from_failed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/idp/token"))
        .and(|request: &wiremock::Request| form(&request.body)["refresh_token"] == "good")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "new", "expires_in": 3600,
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/idp/token"))
        .and(|request: &wiremock::Request| form(&request.body)["refresh_token"] == "revoked")
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&server)
        .await;
    let refresher = ChutesRefresher::new(ChutesEndpoints {
        idp: format!("{}/idp", server.uri()),
    });
    let sign_in = |refresh: &str| ProfileCredential::OAuth {
        provider: CHUTES_PROVIDER_ID.to_string(),
        access: "old".to_string(),
        refresh: refresh.to_string(),
        expires: now_ms() - 1,
        email: None,
        display_name: None,
        metadata: Box::new(OAuthMetadata {
            client_id: Some("cid_test".to_string()),
            ..OAuthMetadata::default()
        }),
    };
    let renewed = refresher.refresh(&sign_in("good")).await.expect("renewed");
    assert_eq!((renewed.access.as_str(), renewed.refresh), ("new", None));
    assert_eq!(
        form(&server.received_requests().await.expect("requests")[0].body)["client_id"],
        "cid_test"
    );
    assert!(matches!(
        refresher.refresh(&sign_in("revoked")).await,
        Err(RefreshError::Rejected(_))
    ));
}
