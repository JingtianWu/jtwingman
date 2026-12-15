use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ExtensionRegistry;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_features::Feature;
use codex_login::CodexAuth;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::ImageDetail;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::user_input::UserInput;
use codex_web_search_extension::install as install_web_search_extension;
use core_test_support::apps_test_server::AppsTestServer;
use core_test_support::apps_test_server::SEARCH_CALENDAR_CREATE_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_NAMESPACE;
use core_test_support::apps_test_server::apps_enabled_builder;
use core_test_support::responses;
use core_test_support::responses::callable_tool_names;
use core_test_support::responses::code_mode_tool_names;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_mcp_server;
use pretty_assertions::assert_eq;
use serde_json::Value;

const RESPONSES_LITE_HEADER: &str = "x-openai-internal-codex-responses-lite";

fn responses_extensions(auth: &CodexAuth) -> Arc<ExtensionRegistry<Config>> {
    let auth_manager = codex_core::test_support::auth_manager_from_auth(auth.clone());
    let mut extension_builder = ExtensionRegistryBuilder::<Config>::new();
    install_web_search_extension(&mut extension_builder, Arc::clone(&auth_manager));
    Arc::new(extension_builder.build())
}

fn configure_responses_tools(config: &mut Config) {
    assert!(config.web_search_mode.set(WebSearchMode::Live).is_ok());
    assert!(
        config
            .features
            .disable(Feature::StandaloneWebSearch)
            .is_ok()
    );
}

fn configure_image_capable_model(model_info: &mut codex_protocol::openai_models::ModelInfo) {
    model_info.input_modalities = vec![InputModality::Text, InputModality::Image];
}

fn has_hosted_tool(tools: &[Value], tool_type: &str) -> bool {
    tools
        .iter()
        .any(|tool| tool.get("type").and_then(Value::as_str) == Some(tool_type))
}

fn has_namespaced_tool(tools: &[Value], namespace: &str, tool_name: &str) -> bool {
    tools.iter().any(|tool| {
        tool.get("type").and_then(Value::as_str) == Some("namespace")
            && tool.get("name").and_then(Value::as_str) == Some(namespace)
            && tool["tools"].as_array().is_some_and(|tools| {
                tools
                    .iter()
                    .any(|tool| tool.get("name").and_then(Value::as_str) == Some(tool_name))
            })
    })
}

/// Whether the model can call the standalone `web.run` search, which code mode offers inside `exec`.
fn offers_web_run(body: &Value) -> bool {
    code_mode_tool_names(body)
        .iter()
        .any(|name| name == "web__run")
}

fn additional_tools(body: &Value) -> Result<&[Value]> {
    body["input"]
        .as_array()
        .context("Responses request input should be an array")?
        .first()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("additional_tools"))
        .context("Responses request should start with additional_tools")?["tools"]
        .as_array()
        .map(Vec::as_slice)
        .context("additional_tools tools should be an array")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_uses_input_items_for_instructions_and_tools() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let builder = || {
        test_codex()
            .with_model_info_override("gpt-5.6-terra", |model_info| {
                model_info.use_responses_lite = true;
                model_info.tool_mode = Some(ToolMode::CodeModeOnly);
            })
            .with_config(|config| {
                config.base_instructions = Some("test instructions".to_string());
            })
    };
    let test = builder().build(&server).await?;

    test.submit_turn("hello").await?;

    let body = response_mock.single_request().body_json();
    assert!(body.get("instructions").is_none());
    assert!(body.get("tools").is_none());

    let input = body["input"]
        .as_array()
        .context("Responses request input should be an array")?;
    assert_eq!(input[0]["type"], "additional_tools");
    assert_eq!(input[0]["role"], "developer");
    assert!(
        input[0]["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("at_"))
    );
    assert!(
        input[1]["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("msg_"))
    );
    assert_eq!(
        input[1],
        serde_json::json!({
            "id": input[1]["id"],
            "type": "message",
            "role": "developer",
            "content": [{
                "type": "input_text",
                "text": "test instructions",
            }],
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": ["model.base_instructions"],
            },
        })
    );

    let tools = additional_tools(&body)?;
    let functions_namespaces = tools
        .iter()
        .filter(|tool| tool["type"] == "namespace" && tool["name"] == "functions")
        .collect::<Vec<_>>();
    assert_eq!(functions_namespaces.len(), 1);
    assert_eq!(functions_namespaces[0]["description"], "");
    assert!(has_namespaced_tool(tools, "functions", "wait"));
    assert!(has_namespaced_tool(tools, "functions", "exec"));
    assert!(
        tools
            .iter()
            .all(|tool| { !matches!(tool["type"].as_str(), Some("function" | "custom")) })
    );
    let client_metadata = body["client_metadata"]
        .as_object()
        .context("Responses request should include client metadata")?;
    let turn_metadata: Value = serde_json::from_str(
        client_metadata["x-codex-turn-metadata"]
            .as_str()
            .context("Responses request should include turn metadata")?,
    )?;

    assert!(turn_metadata.get("tool_namespaces_info").is_none());

    let followup = responses::mount_sse_once(
        &server,
        responses::sse(vec![responses::ev_completed("resp-2")]),
    )
    .await;
    let resumed = builder().restart(&server, &test).await?;
    resumed.submit_turn("continue").await?;
    let followup_body = followup.single_request().body_json();
    let followup_input = followup_body["input"]
        .as_array()
        .context("Responses request input should be an array")?;
    assert_eq!(&followup_input[..2], &input[..2]);

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_includes_tool_namespaces_info_when_enabled() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let mut builder = apps_enabled_builder(apps_server.chatgpt_base_url)
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
            model_info.tool_mode = Some(ToolMode::CodeModeOnly);
            model_info.supports_search_tool = false;
        })
        .with_config(|config| {
            config.tool_registry.turn_metadata_includes_tool_info = true;
        });
    let test = builder.build_with_auto_env(&server).await?;
    wait_for_mcp_server(&test.codex, "calendar").await?;

    test.submit_turn("hello").await?;

    let request = response_mock.single_request();
    let body = request.body_json();
    let turn_metadata: Value = serde_json::from_str(
        body["client_metadata"]["x-codex-turn-metadata"]
            .as_str()
            .context("Responses request should include turn metadata")?,
    )?;
    let calendar = &turn_metadata["tool_namespaces_info"][SEARCH_CALENDAR_NAMESPACE];

    assert_eq!(calendar["name"], SEARCH_CALENDAR_NAMESPACE);
    assert_eq!(
        calendar["functions"][SEARCH_CALENDAR_CREATE_TOOL],
        serde_json::json!({
            "name": SEARCH_CALENDAR_CREATE_TOOL,
            "direct": false,
            "deferred": false,
            "code_mode_name": "mcp__calendar__calendar_create_event",
            "source": {
                "kind": "mcp",
                "server_name": "calendar",
            },
        })
    );

    let compatibility_metadata: Value = serde_json::from_str(
        request
            .header("x-codex-turn-metadata")
            .as_deref()
            .context("Responses request should include compatibility turn metadata")?,
    )?;
    assert!(compatibility_metadata.get("tool_namespaces_info").is_none());

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_prepares_images() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;
    let image_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
    let remote_image_url = "https://example.com/image.png";
    let mut builder = test_codex().with_model_info_override("gpt-5.6-terra", |model_info| {
        model_info.use_responses_lite = true;
        configure_image_capable_model(model_info);
    });
    let test = builder.build(&server).await?;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![
            UserInput::Image {
                image_url: image_url.to_string(),
                detail: Some(ImageDetail::Original),
            },
            UserInput::Image {
                image_url: remote_image_url.to_string(),
                detail: Some(ImageDetail::High),
            },
        ]))
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let request = response_mock.single_request();
    assert!(request.has_content_kinds(&["user.image", "images.preparation_error"]));
    let user_content = request
        .input()
        .into_iter()
        .rev()
        .find(|item| item.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|item| item.get("content").and_then(Value::as_array).cloned())
        .context("request should contain user content")?;
    assert_eq!(
        user_content,
        vec![
            serde_json::json!({
                "type": "input_image",
                "image_url": image_url
            }),
            serde_json::json!({
                "type": "input_text",
                "text": "image content omitted because remote image URLs are not supported"
            }),
        ]
    );
    assert!(!request.body_json().to_string().contains(remote_image_url));

    Ok(())
}

/// GPT-6.1 Terra as the bundled catalog has it: its own default effort at the standard
/// tier, then a chosen effort with Fast, each with an image.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gpt_6_1_terra_request_matches_its_documented_options() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let image_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
    for (effort, tier, sent_effort, sent_tier) in [
        (None, None, "low", Value::Null),
        (
            Some(ReasoningEffort::Medium),
            Some("priority"),
            "medium",
            Value::from("priority"),
        ),
    ] {
        let server = responses::start_mock_server().await;
        let response_mock = responses::mount_sse_once(
            &server,
            responses::sse(vec![
                responses::ev_response_created("resp-1"),
                responses::ev_completed("resp-1"),
            ]),
        )
        .await;
        let test = test_codex()
            .with_model("gpt-6.1-terra")
            .with_config(move |config| {
                config.model_reasoning_effort = effort;
                config.service_tier = tier.map(str::to_string);
            })
            .build(&server)
            .await?;

        test.codex
            .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Image {
                image_url: image_url.to_string(),
                detail: Some(ImageDetail::Original),
            }]))
            .await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;

        let request = response_mock.single_request();
        let body = request.body_json();
        assert_eq!(
            serde_json::json!({
                "model": body["model"],
                "reasoning": body["reasoning"],
                "text": body["text"],
                "service_tier": body["service_tier"],
                "parallel_tool_calls": body["parallel_tool_calls"],
                "store": body["store"],
                "include": body["include"],
            }),
            serde_json::json!({
                "model": "gpt-6.1-terra",
                "reasoning": { "effort": sent_effort, "context": "all_turns" },
                "text": { "verbosity": "low" },
                "service_tier": sent_tier,
                "parallel_tool_calls": false,
                "store": false,
                "include": ["reasoning.encrypted_content"],
            })
        );
        assert!(body["prompt_cache_key"].is_string());
        assert_eq!(request.message_input_image_urls("user"), vec![image_url]);
        let instructions = body["input"][1]["content"][0]["text"]
            .as_str()
            .context("request should carry the instructions")?;
        assert!(!instructions.contains("Codex") && !instructions.contains("{{"));
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_uses_standalone_web_search() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let auth = CodexAuth::from_api_key("test-access-token");
    let extensions = responses_extensions(&auth);

    let mut builder = test_codex()
        .with_auth(auth)
        .with_extensions(extensions)
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
            configure_image_capable_model(model_info);
        })
        .with_config(configure_responses_tools);
    let test = builder.build(&server).await?;

    test.submit_turn("Use standalone tools").await?;

    let request = response_mock.single_request();
    assert_eq!(
        request.header(RESPONSES_LITE_HEADER).as_deref(),
        Some("true")
    );
    let body = request.body_json();
    assert!(body.get("tools").is_none());
    let tools = additional_tools(&body)?;
    assert!(
        offers_web_run(&body),
        "web.run should be offered: {:?}",
        callable_tool_names(&body)
    );
    assert!(!has_hosted_tool(tools, "web_search"));
    assert!(!has_hosted_tool(tools, "image_generation"));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_exposes_standalone_tools_for_actor_authorized_provider() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let auth = CodexAuth::from_api_key("dummy");
    let extensions = responses_extensions(&auth);
    let mut builder = test_codex()
        .with_auth(auth)
        .with_extensions(extensions)
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
            configure_image_capable_model(model_info);
        })
        .with_config(|config| {
            configure_responses_tools(config);
            config.model_provider.name = "local".to_string();
            config.model_provider.requires_openai_auth = false;
            config.model_provider.http_headers = Some(HashMap::from([(
                "x-openai-actor-authorization".to_string(),
                "test-actor-authorization".into(),
            )]));
        });
    let test = builder.build(&server).await?;

    test.submit_turn("Use standalone tools").await?;

    let body = response_mock.single_request().body_json();
    assert!(
        offers_web_run(&body),
        "web.run should be offered: {:?}",
        callable_tool_names(&body)
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_exposes_standalone_web_search_for_opted_in_custom_provider() -> Result<()> {
    assert_responses_lite_custom_provider_web_search(
        WebSearchMode::Live,
        /*supports_standalone_web_search*/ true,
        /*expect_web_run*/ true,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_does_not_expose_standalone_web_search_for_custom_provider_by_default()
-> Result<()> {
    assert_responses_lite_custom_provider_web_search(
        WebSearchMode::Live,
        /*supports_standalone_web_search*/ false,
        /*expect_web_run*/ false,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_does_not_expose_disabled_standalone_web_search_for_opted_in_provider()
-> Result<()> {
    assert_responses_lite_custom_provider_web_search(
        WebSearchMode::Disabled,
        /*supports_standalone_web_search*/ true,
        /*expect_web_run*/ false,
    )
    .await
}

async fn assert_responses_lite_custom_provider_web_search(
    web_search_mode: WebSearchMode,
    supports_standalone_web_search: bool,
    expect_web_run: bool,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let auth = CodexAuth::from_api_key("dummy");
    let extensions = responses_extensions(&auth);
    let mut builder = test_codex()
        .with_auth(auth)
        .with_extensions(extensions)
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
        })
        .with_config(move |config| {
            configure_responses_tools(config);
            assert!(config.web_search_mode.set(web_search_mode).is_ok());
            config.model_provider.name = "custom-responses".to_string();
            config.model_provider.requires_openai_auth = false;
            config.model_provider.http_headers = None;
            config.model_provider.supports_standalone_web_search = supports_standalone_web_search;
        });
    let test = builder.build(&server).await?;

    test.submit_turn("Use standalone web search").await?;

    let request = response_mock.single_request();
    assert_eq!(
        request.header(RESPONSES_LITE_HEADER).as_deref(),
        Some("true")
    );
    let body = request.body_json();
    assert!(body.get("tools").is_none());
    let tools = additional_tools(&body)?;
    assert_eq!(offers_web_run(&body), expect_web_run);
    assert!(!has_hosted_tool(tools, "web_search"));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_compact_request_uses_lite_transport_contract() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;
    let compact_mock =
        responses::mount_compact_json_once(&server, serde_json::json!({ "output": [] })).await;

    let mut builder = test_codex()
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
        })
        .with_config(|config| {
            let _ = config.features.disable(Feature::RemoteCompactionV2);
        });
    let test = builder.build(&server).await?;

    test.submit_turn("Compact this conversation").await?;
    test.codex.submit(Op::Compact).await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    response_mock.single_request();
    let compact_request = compact_mock.single_request();
    assert_eq!(
        compact_request.header(RESPONSES_LITE_HEADER).as_deref(),
        Some("true")
    );
    let compact_body = compact_request.body_json();
    assert_eq!(
        compact_body
            .get("reasoning")
            .and_then(|reasoning| reasoning.get("context"))
            .and_then(Value::as_str),
        Some("all_turns")
    );
    assert_eq!(
        compact_body.get("parallel_tool_calls"),
        Some(&Value::Bool(false))
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_lite_omits_hosted_tools_without_standalone_extensions() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let response_mock = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_completed("resp-1"),
        ]),
    )
    .await;

    let mut builder = test_codex()
        .with_auth(CodexAuth::from_api_key("test-access-token"))
        .with_model_info_override("gpt-5.6-terra", |model_info| {
            model_info.use_responses_lite = true;
            configure_image_capable_model(model_info);
        })
        .with_config(configure_responses_tools);
    let test = builder.build(&server).await?;

    test.submit_turn("Do not use hosted tools").await?;

    let body = response_mock.single_request().body_json();
    assert!(body.get("tools").is_none());
    let tools = additional_tools(&body)?;
    assert!(!has_hosted_tool(tools, "web_search"));
    assert!(!has_hosted_tool(tools, "image_generation"));

    Ok(())
}
