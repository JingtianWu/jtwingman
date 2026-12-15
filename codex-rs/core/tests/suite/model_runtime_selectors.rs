use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_features::Feature;
use codex_models_manager::manager::RefreshStrategy;
use codex_models_manager::manager::SharedModelsManager;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::catalog_model_info;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_models_once;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::skip_if_no_network;
use core_test_support::submit_thread_settings;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::time::Duration;
use tokio::time::Instant;
use tokio::time::sleep;

struct RemoteModelResponse {
    body: Value,
    warnings: Vec<String>,
}

fn remote_model(slug: &str) -> ModelInfo {
    ModelInfo {
        visibility: ModelVisibility::List,
        ..catalog_model_info(slug)
    }
}

/// The tools a request lists, as the full format would name them.
fn tool_names(body: &Value) -> Vec<String> {
    core_test_support::responses::request_tool_names(body)
}

async fn wait_for_model_available(manager: &SharedModelsManager, slug: &str) -> ModelPreset {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(model) = manager
            .list_models(
                RefreshStrategy::Online,
                codex_core::test_support::default_http_client_factory(),
            )
            .await
            .iter()
            .find(|model| model.model == slug)
            .cloned()
        {
            return model;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for the remote model {slug} to appear");
        }
        sleep(Duration::from_millis(25)).await;
    }
}

async fn response_for_remote_model(
    remote_model: ModelInfo,
    configure: impl FnOnce(&mut Config) + Send + 'static,
) -> Result<RemoteModelResponse> {
    let server = responses::start_mock_server().await;
    let model_slug = remote_model.slug.clone();
    let models_mock = mount_models_once(
        &server,
        ModelsResponse {
            models: vec![remote_model],
        },
    )
    .await;
    let response_mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-1"),
        ]),
    )
    .await;

    let mut builder = test_codex()
        .with_provider_auth(core_test_support::test_codex::model_catalog_auth())
        .with_config(configure);
    let test = builder.build(&server).await?;
    let models_manager = test
        .thread_manager
        .models_managers()
        .for_config(&test.config);
    let available_model = wait_for_model_available(&models_manager, &model_slug).await;
    assert_eq!(available_model.model, model_slug);
    assert_eq!(models_mock.requests().len(), 1);

    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            model: Some(model_slug),
            ..Default::default()
        },
    )
    .await?;
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "list tools".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let mut warnings = Vec::new();
    loop {
        match wait_for_event(&test.codex, |_| true).await {
            EventMsg::Warning(warning) => warnings.push(warning.message),
            EventMsg::TurnComplete(_) => break,
            _ => {}
        }
    }

    Ok(RemoteModelResponse {
        body: response_mock.single_request().body_json(),
        warnings,
    })
}

async fn response_body_for_remote_model(
    remote_model: ModelInfo,
    configure: impl FnOnce(&mut Config) + Send + 'static,
) -> Result<Value> {
    Ok(response_for_remote_model(remote_model, configure)
        .await?
        .body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removed_selected_model_returns_an_error_and_allows_recovery() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = wiremock::MockServer::start().await;
    let model_slug = "remote-model-removed-after-selection";
    mount_models_once(
        &server,
        ModelsResponse {
            models: vec![remote_model(model_slug)],
        },
    )
    .await;
    let test = test_codex()
        .with_provider_auth(core_test_support::test_codex::model_catalog_auth())
        .with_model(model_slug)
        .build(&server)
        .await?;
    // A turn on the model before it leaves the catalog, so it is the previous turn's model.
    let first = mount_sse_once(&server, responses::sse_completed("first")).await;
    test.submit_text_turn("start").await?;
    assert_eq!(first.single_request().body_json()["model"], model_slug);

    mount_models_once(&server, ModelsResponse { models: Vec::new() }).await;
    test.thread_manager
        .models_managers()
        .for_config(&test.config)
        .list_models(RefreshStrategy::Online, test.config.http_client_factory())
        .await;

    let result = test
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "continue".to_string(),
            text_elements: Vec::new(),
        }]))
        .await;
    assert!(
        matches!(result, Err(ref error)
            if error.to_string().contains(&format!("Model `{model_slug}` is not available"))),
        "a removed model should produce an invalid-request error: {result:?}"
    );
    let error = wait_for_event(&test.codex, |event| matches!(event, EventMsg::Error(_))).await;
    assert!(matches!(error, EventMsg::Error(error)
        if error.codex_error_info == Some(codex_protocol::protocol::CodexErrorInfo::BadRequest)
            && error.message.contains(model_slug)));

    test.codex
        .submit(codex_protocol::protocol::Op::Compact)
        .await?;
    let error = wait_for_event(&test.codex, |event| matches!(event, EventMsg::Error(_))).await;
    assert!(matches!(error, EventMsg::Error(error)
        if error.codex_error_info == Some(codex_protocol::protocol::CodexErrorInfo::BadRequest)
            && error.message.contains(model_slug)));

    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            model: Some("gpt-5.6-terra".to_string()),
            ..Default::default()
        },
    )
    .await?;
    let response = mount_sse_once(&server, responses::sse_completed("recovered")).await;
    test.submit_text_turn("continue with an available model")
        .await?;
    assert_eq!(
        response.single_request().body_json()["model"],
        "gpt-5.6-terra"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_tool_mode_selector_controls_tool_exposure() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut direct_model = remote_model("test-tool-mode-direct");
    direct_model.tool_mode = Some(ToolMode::Direct);
    let direct_body = response_body_for_remote_model(direct_model, |_| {}).await?;
    let direct_tools = tool_names(&direct_body);
    assert!(
        direct_tools
            .iter()
            .all(|name| name != codex_code_mode::PUBLIC_TOOL_NAME
                && name != codex_code_mode::WAIT_TOOL_NAME),
        "direct mode should not offer code mode: {direct_tools:?}"
    );

    let mut code_mode_only_model = remote_model("test-tool-mode-code-mode-only");
    code_mode_only_model.tool_mode = Some(ToolMode::CodeModeOnly);
    code_mode_only_model.input_modalities = vec![InputModality::Text, InputModality::Image];
    let code_mode_only_body = response_body_for_remote_model(code_mode_only_model, |_| {}).await?;
    assert_eq!(
        tool_names(&code_mode_only_body),
        // The lighter format offers no hosted tools such as web_search.
        vec![
            codex_code_mode::PUBLIC_TOOL_NAME.to_string(),
            codex_code_mode::WAIT_TOOL_NAME.to_string(),
        ]
    );

    let mut undeclared_model = remote_model("test-tool-mode-undeclared");
    undeclared_model.tool_mode = None;
    let undeclared_tools =
        tool_names(&response_body_for_remote_model(undeclared_model, |_| {}).await?);
    assert!(
        undeclared_tools
            .iter()
            .all(|name| name != codex_code_mode::PUBLIC_TOOL_NAME
                && name != codex_code_mode::WAIT_TOOL_NAME),
        "a model that declares no tool mode should call its tools directly: {undeclared_tools:?}"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_code_mode_only_selector_fails_closed_when_host_is_disabled() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut model = remote_model("test-tool-mode-code-mode-only-host-disabled");
    model.tool_mode = Some(ToolMode::CodeModeOnly);
    let response = response_for_remote_model(model, |config| {
        config
            .features
            .disable(Feature::CodeModeHost)
            .expect("code-mode host should be disabled");
    })
    .await?;

    let tools = tool_names(&response.body);
    assert!(
        tools
            .iter()
            .any(|name| name == codex_code_mode::PUBLIC_TOOL_NAME)
            && tools
                .iter()
                .any(|name| name == codex_code_mode::WAIT_TOOL_NAME),
        "code-mode-only must retain code-mode tools: {tools:?}"
    );
    assert!(
        tools
            .iter()
            .all(|name| { !matches!(name.as_str(), "shell" | "shell_command" | "exec_command") }),
        "code-mode-only must never expose direct shell tools: {tools:?}"
    );
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("Code mode will fail closed")),
        "code-mode-only should explain that it fails closed: {:?}",
        response.warnings
    );

    Ok(())
}
