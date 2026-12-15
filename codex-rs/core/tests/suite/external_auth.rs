use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_provider_does_not_receive_ambient_auth_headers() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let response_mock = mount_sse_once(
        &server,
        sse(vec![ev_response_created("resp-1"), ev_completed("resp-1")]),
    )
    .await;
    let provider = ModelProviderInfo {
        name: "Custom provider".to_string(),
        requires_openai_auth: false,
        // A provider from the settings is named by its key there and has no credential of
        // its own here; OpenAI's is another provider's.
        id: "custom".to_string(),
        base_url: Some(format!("{}/v1", server.uri())),
        ..ModelProviderInfo::create_openai_provider(None)
    };
    let mut builder = test_codex()
        .with_auth(CodexAuth::from_api_key("ambient"))
        .with_config(move |config| {
            config.model_provider_id = provider.id.clone();
            config.model_provider = provider;
        });
    let test = builder.build_with_auto_env(&server).await?;

    test.submit_turn("hello").await?;

    let request = response_mock.single_request();
    assert_eq!(request.header("authorization"), None);
    assert_eq!(request.header("chatgpt-account-id"), None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_provider_uses_explicit_bearer_without_ambient_account() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let response_mock = mount_sse_once(
        &server,
        sse(vec![ev_response_created("resp-1"), ev_completed("resp-1")]),
    )
    .await;
    let mut provider = ModelProviderInfo {
        name: "Custom provider".to_string(),
        requires_openai_auth: false,
        id: "custom".to_string(),
        base_url: Some(format!("{}/v1", server.uri())),
        ..ModelProviderInfo::create_openai_provider(None)
    };
    provider.experimental_bearer_token = Some("provider-token".into());
    let mut builder = test_codex()
        .with_auth(CodexAuth::from_api_key("ambient"))
        .with_config(move |config| {
            config.model_provider_id = provider.id.clone();
            config.model_provider = provider;
        });
    let test = builder.build_with_auto_env(&server).await?;

    test.submit_turn("hello").await?;

    let request = response_mock.single_request();
    assert_eq!(
        request.header("authorization").as_deref(),
        Some("Bearer provider-token")
    );
    assert_eq!(request.header("chatgpt-account-id"), None);
    Ok(())
}
