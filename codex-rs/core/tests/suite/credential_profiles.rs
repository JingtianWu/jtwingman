use std::sync::Arc;

use codex_core::CodexThread;
use codex_core::NewThread;
use codex_core::StartThreadOptions;
use codex_core::ThreadManager;
use codex_core::TurnInputRequest;
use codex_core::resolve_installation_id;
use codex_core::thread_store_from_config;
use codex_extension_api::empty_extension_registry;
use codex_login::AuthManager;
use codex_login::profiles::FailureReason;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::user_input::UserInput;
use core_test_support::load_default_config_for_test;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn api_key(key: &str) -> ProfileCredential {
    ProfileCredential::ApiKey {
        provider: "openai".to_string(),
        key: key.to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    }
}

async fn mount_key_response(server: &MockServer, key: &str, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", format!("Bearer {key}").as_str()))
        .respond_with(response)
        .expect(1)
        .mount(server)
        .await;
}

fn completed() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_raw(
            sse(vec![ev_response_created("resp1"), ev_completed("resp1")]),
            "text/event-stream",
        )
}

/// A conversation on OpenAI's API at `server`, with the given OpenAI profiles stored.
async fn conversation(
    server: &MockServer,
    codex_home: &TempDir,
    profiles: &[(&str, &str)],
) -> Arc<CodexThread> {
    conversation_with_provider(
        ModelProviderInfo {
            base_url: Some(format!("{}/v1", server.uri())),
            supports_websockets: false,
            ..built_in_model_providers(/*openai_base_url*/ None)["openai"].clone()
        },
        codex_home,
        profiles,
    )
    .await
}

async fn conversation_with_provider(
    provider: ModelProviderInfo,
    codex_home: &TempDir,
    profiles: &[(&str, &str)],
) -> Arc<CodexThread> {
    let mut config = load_default_config_for_test(codex_home).await;
    config
        .features
        .enable(codex_features::Feature::RemoteCompactionV2)
        .expect("remote compaction");
    config.model_provider = ModelProviderInfo {
        request_max_retries: Some(0),
        stream_max_retries: Some(0),
        ..provider
    };
    let auth_manager = Arc::new(AuthManager::new(
        codex_home.path().to_path_buf(),
        /*enable_codex_api_key_env*/ false,
    ));
    for (profile_id, key) in profiles {
        auth_manager
            .profiles()
            .upsert(profile_id, api_key(key))
            .expect("store the key");
    }
    let installation_id = resolve_installation_id(&config.codex_home)
        .await
        .expect("resolve installation id");
    let thread_manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        codex_core::build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(codex_core::test_support::EmptyUserInstructionsProvider),
        codex_core::passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        installation_id,
        /*external_time_provider*/ None,
    );
    let NewThread { thread, .. } = thread_manager
        .start_thread(StartThreadOptions::new(config))
        .await
        .expect("start a conversation");
    thread
}

async fn say_hello(codex: &CodexThread) {
    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".into(),
            text_elements: Vec::new(),
        }]))
        .await
        .expect("start a turn");
}

async fn expect_success(codex: &CodexThread) {
    let event = wait_for_event(codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)), "{event:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_key_moves_the_request_to_the_providers_next_profile() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    mount_key_response(
        &server,
        "sk-revoked",
        ResponseTemplate::new(401).set_body_string(r#"{"error":{"code":"invalid_api_key"}}"#),
    )
    .await;
    mount_key_response(&server, "sk-good", completed()).await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation(
        &server,
        &codex_home,
        &[("openai:a", "sk-revoked"), ("openai:b", "sk-good")],
    )
    .await;

    say_hello(&codex).await;
    expect_success(&codex).await;

    let profiles = ProfileStore::new(codex_home.path()).load().expect("load");
    assert_eq!(
        profiles.usage_stats["openai:a"].cooldown_reason,
        Some(FailureReason::Auth)
    );
    assert_eq!(
        profiles.last_good.get("openai").map(String::as_str),
        Some("openai:b")
    );
    // The next request starts with the profile that worked.
    let order = ProfileStore::new(codex_home.path())
        .order("openai", None, None, codex_login::profiles::now_ms())
        .expect("order")
        .0;
    assert_eq!(order, vec!["openai:b", "openai:a"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_limit_moves_to_the_next_profile() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    mount_key_response(
        &server,
        "sk-limited",
        ResponseTemplate::new(429).set_body_string(
            r#"{"error":{"type":"usage_limit_reached","message":"Usage limit reached"}}"#,
        ),
    )
    .await;
    mount_key_response(&server, "sk-good", completed()).await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation(
        &server,
        &codex_home,
        &[("openai:a", "sk-limited"), ("openai:b", "sk-good")],
    )
    .await;
    say_hello(&codex).await;
    expect_success(&codex).await;
    let profiles = ProfileStore::new(codex_home.path()).load().expect("load");
    assert_eq!(
        profiles.usage_stats["openai:a"].cooldown_reason,
        Some(FailureReason::RateLimit)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failover_uses_a_profile_cooling_down_only_for_another_model() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    mount_key_response(&server, "sk-limited", ResponseTemplate::new(429)).await;
    mount_key_response(&server, "sk-good", completed()).await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation(
        &server,
        &codex_home,
        &[("openai:a", "sk-limited"), ("openai:b", "sk-good")],
    )
    .await;
    let store = ProfileStore::new(codex_home.path());
    let now = codex_login::profiles::now_ms();
    for at in [now - 31_000, now] {
        store
            .mark_failure(
                "openai:b",
                FailureReason::RateLimit,
                Some("another-model"),
                at,
            )
            .expect("cooldown");
    }
    say_hello(&codex).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), expect_success(&codex))
        .await
        .expect("failover must not retry the same key until cooldown expires");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_reconnects_when_success_changes_profile_order() {
    skip_if_no_network!();
    let response = vec![ev_response_created("resp"), ev_completed("resp")];
    let server = start_websocket_server(vec![vec![response.clone(); 4], vec![response; 4]]).await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation_with_provider(
        ModelProviderInfo {
            base_url: Some(server.uri().to_string()),
            supports_websockets: true,
            ..built_in_model_providers(/*openai_base_url*/ None)["openai"].clone()
        },
        &codex_home,
        &[("openai:a", "sk-a"), ("openai:b", "sk-b")],
    )
    .await;
    for _ in 0..2 {
        say_hello(&codex).await;
        expect_success(&codex).await;
    }
    assert_eq!(
        server
            .handshakes()
            .iter()
            .map(|handshake| handshake.header("authorization"))
            .collect::<Vec<_>>(),
        vec![
            Some("Bearer sk-a".to_string()),
            Some("Bearer sk-b".to_string())
        ]
    );
    let profiles = ProfileStore::new(codex_home.path()).load().expect("load");
    assert_eq!(
        profiles.last_good.get("openai").map(String::as_str),
        Some("openai:b")
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn successful_remote_compaction_clears_the_profiles_failure() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    mount_key_response(&server, "sk-good", completed()).await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation(&server, &codex_home, &[("openai:only", "sk-good")]).await;
    say_hello(&codex).await;
    expect_success(&codex).await;
    server.verify().await;
    server.reset().await;
    let store = ProfileStore::new(codex_home.path());
    store
        .mark_failure(
            "openai:only",
            FailureReason::Auth,
            None,
            codex_login::profiles::now_ms(),
        )
        .expect("record failure");
    let requests = core_test_support::responses::mount_sse_sequence(&server, vec![
        sse(vec![
            serde_json::json!({"type": "response.output_item.done", "item": {"type": "compaction", "encrypted_content": "summary"}}),
            ev_completed("compact"),
        ]),
        sse(vec![
            core_test_support::responses::ev_assistant_message("summary", "The user said hello."),
            ev_completed("summary"),
        ]),
    ]).await;
    codex
        .submit(codex_protocol::protocol::Op::Compact)
        .await
        .expect("compact");
    expect_success(&codex).await;
    assert!(
        requests
            .requests()
            .iter()
            .all(|request| request.header("authorization").as_deref() == Some("Bearer sk-good"))
    );
    let profiles = store.load().expect("load");
    assert_eq!(profiles.usage_stats["openai:only"].cooldown_reason, None);
    assert!(
        profiles.usage_stats["openai:only"]
            .failure_counts
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_key_with_no_other_profile_fails_the_turn_once() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    mount_key_response(
        &server,
        "sk-revoked",
        ResponseTemplate::new(401).set_body_string("key has been revoked"),
    )
    .await;
    let codex_home = TempDir::new().expect("data folder");
    let codex = conversation(&server, &codex_home, &[("openai:only", "sk-revoked")]).await;

    say_hello(&codex).await;
    wait_for_event(&codex, |event| matches!(event, EventMsg::Error(_))).await;

    let profiles = ProfileStore::new(codex_home.path()).load().expect("load");
    assert_eq!(
        profiles.usage_stats["openai:only"].disabled_reason,
        Some(FailureReason::AuthPermanent)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chatgpt_sign_in_sends_its_access_token_workspace_and_routing_hint() {
    skip_if_no_network!();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", "Bearer chatgpt-access"))
        .and(header("chatgpt-account-id", "acct-1"))
        .respond_with(completed())
        .expect(1)
        .mount(&server)
        .await;
    let codex_home = TempDir::new().expect("data folder");
    ProfileStore::new(codex_home.path())
        .upsert(
            "openai:me@example.com",
            ProfileCredential::OAuth {
                provider: "openai".to_string(),
                access: "chatgpt-access".to_string(),
                refresh: "chatgpt-refresh".to_string(),
                expires: codex_login::profiles::now_ms() + 60 * 60 * 1000,
                email: Some("me@example.com".to_string()),
                display_name: None,
                metadata: Box::new(codex_login::profiles::OAuthMetadata {
                    account_id: Some("acct-1".to_string()),
                    ..Default::default()
                }),
            },
        )
        .expect("store the sign-in");
    let codex = conversation(&server, &codex_home, &[]).await;
    say_hello(&codex).await;
    expect_success(&codex).await;

    let requests = server.received_requests().await.expect("requests");
    let hint = requests[0]
        .headers
        .get("x-codex-routing-hint")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    assert!(
        hint.as_deref()
            .is_some_and(|hint| hint.starts_with("model=")),
        "{hint:?}"
    );
}
