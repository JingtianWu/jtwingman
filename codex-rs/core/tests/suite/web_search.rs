#![allow(clippy::unwrap_used)]

use codex_core::config::Config;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_features::Feature;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::PermissionProfile;
use codex_protocol::openai_models::ModelInfo;
use core_test_support::responses;
use core_test_support::responses::callable_tool_names;
use core_test_support::responses::request_tool;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use wiremock::Mock;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

/// OpenAI's hosted web search is a tool of the full request format; the lighter format offers
/// only client-run tools.
fn use_full_format(model_info: &mut ModelInfo) {
    model_info.use_responses_lite = false;
}

fn find_web_search_tool(body: &Value) -> &Value {
    request_tool(body, "web_search").unwrap_or_else(|| {
        panic!(
            "tools should include a web_search tool: {:?}",
            callable_tool_names(body)
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_search_provider_receives_search_with_its_selected_key() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    Mock::given(method("POST"))
        .and(path("/v1/alpha/search"))
        .and(header("authorization", "Bearer search-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"output": "Search result"})))
        .expect(1)
        .mount(&search)
        .await;
    let brain_mock = responses::mount_sse_sequence(
        &brain,
        vec![
            responses::sse(vec![
                responses::ev_function_call_with_namespace(
                    "search-call",
                    "web",
                    "run",
                    &json!({"search_query": [{"q": "a fact"}]}).to_string(),
                ),
                responses::ev_completed("resp-1"),
            ]),
            responses::sse(vec![responses::ev_completed("resp-2")]),
        ],
    )
    .await;
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    codex_web_search_extension::install(
        &mut extensions,
        codex_core::test_support::auth_manager_from_auth(CodexAuth::from_api_key("search-key")),
    );
    let search_url = format!("{}/v1", search.uri());
    let mut builder = test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .with_model_info_override("gpt-5.6-terra", |model| {
            use_full_format(model);
            model.tool_mode = Some(codex_protocol::openai_models::ToolMode::Direct);
        })
        .with_config(move |config| {
            config.service_providers.web_search = Some("search".to_string());
            config.model_providers.insert(
                "search".to_string(),
                ModelProviderInfo {
                    name: "Search".to_string(),
                    base_url: Some(search_url),
                    supports_standalone_web_search: true,
                    requires_openai_auth: true,
                    ..Default::default()
                },
            );
        });
    let test = builder.build_with_auto_env(&brain).await.unwrap();
    test.submit_turn("search for a fact").await.unwrap();
    let requests = brain_mock.requests();
    assert_eq!(requests.len(), 2);
    assert!(responses::namespace_child_tool(&requests[0].body_json(), "web", "run").is_some());
    assert_eq!(request_tool(&requests[0].body_json(), "web_search"), None);
    assert!(
        requests[1]
            .function_call_output("search-call")
            .to_string()
            .contains("Search result")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_search_provider_does_not_send_hosted_search_to_the_brain() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let resp_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![responses::ev_completed("resp-1")]),
    )
    .await;
    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", use_full_format)
        .with_config(|config| {
            config.service_providers.web_search = Some("search".to_string());
            config.model_providers.insert(
                "search".to_string(),
                codex_model_provider_info::ModelProviderInfo::create_openai_provider(Some(
                    "http://127.0.0.1:1/v1".to_string(),
                )),
            );
        });
    let test = builder.build_with_auto_env(&server).await.unwrap();
    test.submit_turn_with_permission_profile("hello", PermissionProfile::read_only())
        .await
        .unwrap();
    assert_eq!(
        request_tool(&resp_mock.single_request().body_json(), "web_search"),
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_cached_sets_external_web_access_false() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", use_full_format)
        .with_config(|config| {
            config
                .web_search_mode
                .set(WebSearchMode::Cached)
                .expect("test web_search_mode should satisfy constraints");
        });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello cached web search",
        PermissionProfile::read_only(),
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool.get("external_web_access").and_then(Value::as_bool),
        Some(false),
        "web_search cached mode should force external_web_access=false"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_takes_precedence_over_legacy_flags() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", use_full_format)
        .with_config(|config| {
            config
                .features
                .enable(Feature::WebSearchRequest)
                .expect("test config should allow feature update");
            config
                .web_search_mode
                .set(WebSearchMode::Cached)
                .expect("test web_search_mode should satisfy constraints");
        });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello cached+live flags",
        PermissionProfile::read_only(),
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool.get("external_web_access").and_then(Value::as_bool),
        Some(false),
        "web_search mode should win over legacy web_search_request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_defaults_to_cached_when_features_disabled() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", use_full_format)
        .with_config(|config| {
            config
                .web_search_mode
                .set(WebSearchMode::Cached)
                .expect("test web_search_mode should satisfy constraints");
            config
                .features
                .disable(Feature::WebSearchCached)
                .expect("test config should allow feature update");
            config
                .features
                .disable(Feature::WebSearchRequest)
                .expect("test config should allow feature update");
        });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello default cached web search",
        PermissionProfile::read_only(),
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool.get("external_web_access").and_then(Value::as_bool),
        Some(false),
        "default web_search should be cached when unset"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_mode_updates_between_turns_with_permission_profile() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let resp_mock = responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_completed("resp-1"),
            ]),
            responses::sse(vec![
                responses::ev_response_created("resp-2"),
                responses::ev_completed("resp-2"),
            ]),
        ],
    )
    .await;

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", use_full_format)
        .with_config(|config| {
            config
                .web_search_mode
                .set(WebSearchMode::Cached)
                .expect("test web_search_mode should satisfy constraints");
            config
                .features
                .disable(Feature::WebSearchCached)
                .expect("test config should allow feature update");
            config
                .features
                .disable(Feature::WebSearchRequest)
                .expect("test config should allow feature update");
        });
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile("hello cached", PermissionProfile::read_only())
        .await
        .expect("submit first turn");
    test.submit_turn_with_permission_profile("hello live", PermissionProfile::Disabled)
        .await
        .expect("submit second turn");

    let requests = resp_mock.requests();
    assert_eq!(requests.len(), 2, "expected two response requests");

    let first_body = requests[0].body_json();
    let first_tool = find_web_search_tool(&first_body);
    assert_eq!(
        first_tool
            .get("external_web_access")
            .and_then(Value::as_bool),
        Some(false),
        "read-only policy should default web_search to cached"
    );

    let second_body = requests[1].body_json();
    let second_tool = find_web_search_tool(&second_body);
    assert_eq!(
        second_tool
            .get("external_web_access")
            .and_then(Value::as_bool),
        Some(true),
        "danger-full-access policy should default web_search to live"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_tool_config_from_config_toml_is_forwarded_to_request() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let home = Arc::new(tempfile::TempDir::new().expect("create codex home"));
    std::fs::write(
        home.path().join("config.toml"),
        r#"web_search = "live"

[tools.web_search]
context_size = "high"
allowed_domains = ["example.com"]
location = { country = "US", city = "New York", timezone = "America/New_York" }
"#,
    )
    .expect("write config.toml");

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-sol", use_full_format)
        .with_home(home);
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello configured web search",
        PermissionProfile::Disabled,
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        tool,
        &json!({
            "type": "web_search",
            "external_web_access": true,
            "search_content_types": ["text", "image"],
            "search_context_size": "high",
            "filters": {
                "allowed_domains": ["example.com"],
            },
            "user_location": {
                "type": "approximate",
                "country": "US",
                "city": "New York",
                "timezone": "America/New_York",
            },
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_web_search_mode_sets_indexed_access() {
    skip_if_no_network!();

    let server = start_mock_server().await;
    let sse = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_completed("resp-1"),
    ]);
    let resp_mock = responses::mount_sse_once(&server, sse).await;

    let home = Arc::new(tempfile::TempDir::new().expect("create codex home"));
    std::fs::write(home.path().join("config.toml"), r#"web_search = "indexed""#)
        .expect("write config.toml");

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-sol", use_full_format)
        .with_home(home);
    let test = builder
        .build(&server)
        .await
        .expect("create test Codex conversation");

    test.submit_turn_with_permission_profile(
        "hello indexed web search",
        PermissionProfile::Disabled,
    )
    .await
    .expect("submit turn");

    let body = resp_mock.single_request().body_json();
    let tool = find_web_search_tool(&body);
    assert_eq!(
        (
            tool.get("external_web_access").and_then(Value::as_bool),
            tool.get("indexed_web_access").and_then(Value::as_bool),
        ),
        (Some(true), Some(true))
    );
}
