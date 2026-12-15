use std::collections::BTreeMap;

use base64::Engine;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;
use crate::accounts::jwt::tests::token;

const HOUR_S: i64 = 60 * 60;

fn id_token() -> String {
    token(json!({
        "email": "me@example.com",
        "https://api.openai.com/auth": { "chatgpt_plan_type": "plus", "chatgpt_account_id": "acct-1" },
    }))
}

fn access_token(expires_s: i64) -> String {
    token(json!({ "exp": expires_s }))
}

fn now_s() -> i64 {
    now_ms() / 1000
}

fn form(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn endpoints(server: &MockServer) -> ChatGptEndpoints {
    ChatGptEndpoints {
        issuer: server.uri(),
        client_id: "client-1".to_string(),
    }
}

async fn mount_code_exchange(server: &MockServer, access: &str) {
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id_token": id_token(),
            "access_token": access,
            "refresh_token": "refresh-1",
        })))
        .mount(server)
        .await;
}

fn stored(store: &ProfileStore) -> ProfileCredential {
    store.load().expect("load").profiles["openai:me@example.com"].clone()
}

#[tokio::test]
async fn a_browser_sign_in_stores_the_chatgpt_account() {
    let server = MockServer::start().await;
    let expires_s = now_s() + HOUR_S;
    let access = access_token(expires_s);
    mount_code_exchange(&server, &access).await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());
    let sign_in =
        start_browser_sign_in(store.clone(), endpoints(&server), Some(0), false).expect("start");

    let auth_url = url::Url::parse(&sign_in.auth_url).expect("auth url");
    assert_eq!(auth_url.path(), "/oauth/authorize");
    let query: BTreeMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(
        (
            query["client_id"].as_str(),
            query["scope"].as_str(),
            query["code_challenge_method"].as_str(),
            query["id_token_add_organizations"].as_str(),
            query["codex_cli_simplified_flow"].as_str(),
        ),
        ("client-1", SCOPE, "S256", "true", "true")
    );
    let redirect_uri = query["redirect_uri"].clone();
    assert!(
        redirect_uri.starts_with("http://127.0.0.1:"),
        "{redirect_uri}"
    );

    let callback = format!("{redirect_uri}?state={}&code=code-1", query["state"]);
    let page = crate::default_client::create_client()
        .get(&callback)
        .send()
        .await
        .expect("callback")
        .text()
        .await
        .expect("page");
    assert!(page.contains("Signed in to OpenAI"), "{page}");
    sign_in.wait().await.expect("signed in");

    let requests = server.received_requests().await.expect("requests");
    let exchange = form(&requests[0].body);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(exchange["code_verifier"].as_bytes()));
    assert_eq!(
        (
            exchange["grant_type"].as_str(),
            exchange["code"].as_str(),
            exchange["redirect_uri"].as_str(),
            challenge.as_str(),
        ),
        (
            "authorization_code",
            "code-1",
            redirect_uri.as_str(),
            query["code_challenge"].as_str()
        )
    );
    let ProfileCredential::OAuth {
        provider,
        access: stored_access,
        refresh,
        expires,
        email,
        metadata,
        ..
    } = stored(&store)
    else {
        panic!("a sign-in");
    };
    assert_eq!(
        (
            provider.as_str(),
            stored_access == access,
            refresh.as_str(),
            expires / 1000,
            email.as_deref(),
            metadata.account_id.as_deref(),
            metadata.chatgpt_plan_type.as_deref(),
            metadata.auth_flow.as_deref(),
        ),
        (
            "openai",
            true,
            "refresh-1",
            expires_s,
            Some("me@example.com"),
            Some("acct-1"),
            Some("plus"),
            Some("browser"),
        )
    );
}

#[tokio::test]
async fn a_device_code_sign_in_waits_for_the_code_then_stores_the_account() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/deviceauth/usercode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_auth_id": "device-1",
            "user_code": "ABCD-EFGH",
            "interval": "0",
        })))
        .mount(&server)
        .await;
    // Not entered yet, then entered.
    Mock::given(method("POST"))
        .and(path("/api/accounts/deviceauth/token"))
        .respond_with(ResponseTemplate::new(403))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/accounts/deviceauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "authorization_code": "code-2",
            "code_challenge": "challenge-2",
            "code_verifier": "verifier-2",
        })))
        .with_priority(2)
        .mount(&server)
        .await;
    mount_code_exchange(&server, &access_token(now_s() + HOUR_S)).await;
    let folder = tempfile::tempdir().expect("folder");
    let store = ProfileStore::new(folder.path());

    let device_code = request_device_code(&endpoints(&server))
        .await
        .expect("device code");
    assert_eq!(
        (
            device_code.user_code.as_str(),
            device_code.verification_url.as_str()
        ),
        (
            "ABCD-EFGH",
            format!("{}/codex/device", server.uri()).as_str()
        )
    );
    let profile_id = complete_device_code(&store, &endpoints(&server), device_code)
        .await
        .expect("signed in");
    assert_eq!(profile_id, "openai:me@example.com");

    let requests = server.received_requests().await.expect("requests");
    let exchange = requests
        .iter()
        .find(|request| request.url.path() == "/oauth/token")
        .map(|request| form(&request.body))
        .expect("an exchange");
    assert_eq!(
        (
            exchange["code"].as_str(),
            exchange["code_verifier"].as_str(),
            exchange["redirect_uri"].clone()
        ),
        (
            "code-2",
            "verifier-2",
            format!("{}/deviceauth/callback", server.uri())
        )
    );
    let ProfileCredential::OAuth { metadata, .. } = stored(&store) else {
        panic!("a sign-in");
    };
    assert_eq!(metadata.auth_flow.as_deref(), Some("device_code"));
}

fn sign_in(refresh: &str) -> ProfileCredential {
    ProfileCredential::OAuth {
        provider: "openai".to_string(),
        access: "old".to_string(),
        refresh: refresh.to_string(),
        expires: now_ms() - 1,
        email: None,
        display_name: None,
        metadata: Box::default(),
    }
}

#[tokio::test]
async fn the_refresher_renews_a_sign_in_and_tells_refused_from_failed() {
    let server = MockServer::start().await;
    let expires_s = now_s() + HOUR_S;
    let access = access_token(expires_s);
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(|request: &wiremock::Request| {
            serde_json::from_slice::<Value>(&request.body).ok()
                == Some(json!({
                    "client_id": "client-1",
                    "grant_type": "refresh_token",
                    "refresh_token": "good",
                }))
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id_token": id_token(),
            "access_token": access,
            "refresh_token": "next",
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(|request: &wiremock::Request| {
            serde_json::from_slice::<Value>(&request.body)
                .is_ok_and(|body| body["refresh_token"] == json!("reused"))
        })
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({ "error": { "code": "refresh_token_reused" } })),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(|request: &wiremock::Request| {
            serde_json::from_slice::<Value>(&request.body)
                .is_ok_and(|body| body["refresh_token"] == json!("busy"))
        })
        .respond_with(ResponseTemplate::new(503).set_body_string("try later"))
        .mount(&server)
        .await;
    let refresher = ChatGptRefresher::new(endpoints(&server));

    let renewed = refresher.refresh(&sign_in("good")).await.expect("renewed");
    assert_eq!(
        (
            renewed.access == access,
            renewed.refresh.as_deref(),
            renewed.expires / 1000,
            renewed.account_id.as_deref(),
            renewed.email.as_deref(),
        ),
        (
            true,
            Some("next"),
            expires_s,
            Some("acct-1"),
            Some("me@example.com")
        )
    );
    assert_eq!(
        refresher.refresh(&sign_in("reused")).await,
        Err(RefreshError::Rejected(
            "the sign-in was renewed elsewhere".to_string()
        ))
    );
    assert!(matches!(
        refresher.refresh(&sign_in("busy")).await,
        Err(RefreshError::Failed(_))
    ));
}
