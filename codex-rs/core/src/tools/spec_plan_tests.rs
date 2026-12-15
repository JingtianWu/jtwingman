use crate::session::tests::update_turn_settings_for_test;
use std::collections::BTreeMap;
use std::sync::Arc;

use codex_features::Feature;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_mcp::ToolInfo;
use codex_model_provider::create_model_provider;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::openai_models::ApplyPatchToolType;
use codex_protocol::openai_models::ConfigShellToolType;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::openai_models::WebSearchToolType;
use codex_protocol::protocol::MultiAgentVersion;
use codex_tools::FunctionTool;
use codex_tools::NamespaceTool;
use codex_tools::ToolCall as ExtensionToolCall;
use codex_tools::ToolExecutor;
use codex_tools::ToolExposure;
use codex_tools::ToolName;
use codex_tools::ToolOutput;
use codex_tools::ToolSpec;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::environment_selection::TurnEnvironmentState;
use crate::responses_metadata::TurnToolFunctionInfo;
use crate::responses_metadata::TurnToolNamespacesInfo;
use crate::responses_metadata::TurnToolSource;
use crate::session::step_context::StepContext;
use crate::session::tests::make_session_and_context;
use crate::session::tests::mcp_config_for_test;
use crate::session::turn_context::TurnContext;
use crate::tools::handlers::McpHandler;
use crate::tools::handlers::ToolSearchHandlerCache;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::RegisteredTool;
use crate::tools::router::ToolRouter;
use crate::tools::spec_plan::append_source_tools;
use crate::tools::spec_plan::build_core_tool_registry;

#[derive(Default)]
struct ToolPlanInputs {
    tool_runtimes: Vec<RegisteredTool>,
    extension_tool_executors: Vec<Arc<dyn for<'call> ToolExecutor<ExtensionToolCall<'call>>>>,
    dynamic_tools: Vec<DynamicToolSpec>,
}

#[derive(Debug, PartialEq)]
struct ToolPlanProbe {
    visible_specs: Vec<ToolSpec>,
    visible_names: Vec<String>,
    namespace_functions: BTreeMap<String, Vec<String>>,
    registered_names: Vec<String>,
    exposures: BTreeMap<String, ToolExposure>,
    tool_namespaces_info: Option<TurnToolNamespacesInfo>,
    code_mode_tool_names: BTreeMap<String, ToolName>,
    tool_mode: ToolMode,
    requires_code_mode_worker: bool,
    has_terminal_controls: bool,
}

impl ToolPlanProbe {
    fn from_router(router: ToolRouter) -> Self {
        let visible_specs = router.model_visible_specs().to_vec();
        let visible_names = visible_specs
            .iter()
            .map(|spec| spec.name().to_string())
            .collect::<Vec<_>>();
        let namespace_functions = visible_specs
            .iter()
            .filter_map(|spec| match spec {
                ToolSpec::Namespace(namespace) => Some((
                    namespace.name.clone(),
                    namespace
                        .tools
                        .iter()
                        .map(|tool| match tool {
                            NamespaceTool::Function(tool) => tool.name.clone(),
                            NamespaceTool::Freeform(tool) => tool.name.clone(),
                        })
                        .collect::<Vec<_>>(),
                )),
                ToolSpec::Function(_)
                | ToolSpec::ToolSearch { .. }
                | ToolSpec::WebSearch(_)
                | ToolSpec::Freeform(_) => None,
            })
            .collect::<BTreeMap<_, _>>();
        let registered_tool_names = router.registered_tool_names_for_test();
        let registered_names = registered_tool_names
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let exposures = registered_tool_names
            .iter()
            .filter_map(|name| {
                router
                    .tool_exposure_for_test(name)
                    .map(|exposure| (name.to_string(), exposure))
            })
            .collect::<BTreeMap<_, _>>();

        Self {
            visible_specs,
            visible_names,
            namespace_functions,
            registered_names,
            exposures,
            tool_namespaces_info: router.tool_namespaces_info().cloned(),
            code_mode_tool_names: router.code_mode_tool_names().clone(),
            tool_mode: router.tool_mode(),
            requires_code_mode_worker: router.requires_code_mode_worker(),
            has_terminal_controls: router.has_terminal_controls(),
        }
    }

    fn assert_visible_contains(&self, expected: &[&str]) {
        for name in expected {
            assert!(
                self.visible_names.iter().any(|visible| visible == name),
                "expected visible tool `{name}` in {:?}",
                self.visible_names
            );
        }
    }

    fn assert_visible_lacks(&self, expected_absent: &[&str]) {
        for name in expected_absent {
            assert!(
                !self.visible_names.iter().any(|visible| visible == name),
                "expected visible tool `{name}` to be absent from {:?}",
                self.visible_names
            );
        }
    }

    fn assert_registered_contains(&self, expected: &[&str]) {
        for name in expected {
            assert!(
                self.registered_names
                    .iter()
                    .any(|registered| registered == name),
                "expected registered tool `{name}` in {:?}",
                self.registered_names
            );
        }
    }

    fn assert_registered_lacks(&self, expected_absent: &[&str]) {
        for name in expected_absent {
            assert!(
                !self
                    .registered_names
                    .iter()
                    .any(|registered| registered == name),
                "expected registered tool `{name}` to be absent from {:?}",
                self.registered_names
            );
        }
    }

    fn namespace_function_names(&self, namespace: &str) -> &[String] {
        self.namespace_functions
            .get(namespace)
            .map_or(&[], Vec::as_slice)
    }

    fn visible_spec(&self, name: &str) -> &ToolSpec {
        self.visible_specs
            .iter()
            .find(|spec| spec.name() == name)
            .unwrap_or_else(|| panic!("expected visible spec `{name}` in {:?}", self.visible_names))
    }

    fn exposure(&self, name: &str) -> ToolExposure {
        *self
            .exposures
            .get(name)
            .unwrap_or_else(|| panic!("expected registered tool `{name}`"))
    }
}

async fn probe_with(
    configure_turn: impl FnOnce(&mut TurnContext),
    inputs: ToolPlanInputs,
) -> ToolPlanProbe {
    let (_session, mut turn) = make_session_and_context().await;
    // Plans start from direct tool calls, as voice makes them; code-mode cases declare code mode.
    set_tool_mode(&mut turn, ToolMode::Direct);
    configure_turn(&mut turn);
    ToolPlanProbe::from_router(plan_with_model(&turn, turn.model_info(), inputs))
}

fn plan_with_model(
    turn: &TurnContext,
    model_info: &ModelInfo,
    inputs: ToolPlanInputs,
) -> ToolRouter {
    let mcp = codex_mcp::McpBinding::empty(mcp_config_for_test(&turn.config));
    let mut registry = build_core_tool_registry(turn, model_info, &turn.environments, &mcp);
    let hosted_specs = append_source_tools(
        turn,
        model_info,
        &mut registry,
        inputs.tool_runtimes,
        inputs.extension_tool_executors,
        &inputs.dynamic_tools,
    );
    ToolRouter::from_registry(
        turn,
        model_info,
        registry,
        hosted_specs,
        &Default::default(),
    )
}

async fn probe(configure_turn: impl FnOnce(&mut TurnContext)) -> ToolPlanProbe {
    probe_with(configure_turn, ToolPlanInputs::default()).await
}

fn set_feature(turn: &mut TurnContext, feature: Feature, enabled: bool) {
    let mut config = (*turn.config).clone();
    if enabled {
        config
            .features
            .enable(feature)
            .expect("test feature should be enableable in config");
    } else {
        config
            .features
            .disable(feature)
            .expect("test feature should be disableable in config");
    }
    turn.multi_agent_version = MultiAgentVersion::Disabled;
    turn.config = Arc::new(config);
}

fn set_tool_mode(turn: &mut TurnContext, tool_mode: ToolMode) {
    update_turn_settings_for_test(turn, |settings| {
        Arc::make_mut(&mut settings.model_info).tool_mode = Some(tool_mode);
    });
}

/// The full request format, whose hosted tools and search gating the lighter format replaces.
fn use_full_format(turn: &mut TurnContext) {
    update_turn_settings_for_test(turn, |settings| {
        Arc::make_mut(&mut settings.model_info).use_responses_lite = false;
    });
}

fn set_features(turn: &mut TurnContext, features: &[Feature]) {
    for feature in features {
        set_feature(turn, *feature, /*enabled*/ true);
    }
}

fn update_config(turn: &mut TurnContext, update: impl FnOnce(&mut crate::config::Config)) {
    let mut config = (*turn.config).clone();
    update(&mut config);
    turn.config = Arc::new(config);
}

fn set_web_search_mode(turn: &mut TurnContext, mode: WebSearchMode) {
    update_config(turn, |config| {
        config
            .web_search_mode
            .set(mode)
            .expect("test web search mode should be accepted");
    });
}

fn use_chatgpt_auth(turn: &mut TurnContext) {
    turn.auth_manager = Some(AuthManager::from_auth_for_testing(CodexAuth::from_api_key(
        "test-access-token",
    )));
    turn.provider = create_model_provider(
        turn.config.model_provider.clone(),
        turn.auth_manager.clone(),
    );
}

struct TestNamespaceExtensionTool {
    namespace: &'static str,
    tool_name: &'static str,
}

impl<'call> ToolExecutor<ExtensionToolCall<'call>> for TestNamespaceExtensionTool {
    fn tool_name(&self) -> ToolName {
        ToolName::namespaced(self.namespace, self.tool_name)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Namespace(codex_tools::ToolNamespace {
            name: self.namespace.to_string(),
            description: "Test namespace.".to_string(),
            tools: vec![NamespaceTool::Function(FunctionTool {
                name: self.tool_name.to_string(),
                description: "Test namespace tool.".to_string(),
                strict: false,
                deferred: false,
                parameters: codex_tools::JsonSchema::default(),
                output_schema: None,
            })],
        })
    }

    fn handle<'a>(&'a self, _call: ExtensionToolCall<'call>) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async {
            Ok(Box::new(codex_tools::JsonToolOutput::new(json!({}))) as Box<dyn ToolOutput>)
        })
    }
}

struct DeferredExtensionTool;

impl<'call> ToolExecutor<ExtensionToolCall<'call>> for DeferredExtensionTool {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("extension_echo")
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(FunctionTool {
            name: "extension_echo".to_string(),
            description: "Echoes arguments through an extension tool.".to_string(),
            strict: true,
            deferred: false,
            parameters: codex_tools::JsonSchema::object(
                BTreeMap::from([(
                    "message".to_string(),
                    codex_tools::JsonSchema::string(/*description*/ None),
                )]),
                Some(vec!["message".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn exposure(&self) -> ToolExposure {
        ToolExposure::Deferred
    }

    fn handle<'a>(&'a self, _call: ExtensionToolCall<'call>) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async { panic!("spec planning should not execute extension tools") })
    }
}

fn duplicate_primary_environment(turn: &mut TurnContext) {
    let mut second_environment = turn
        .environments
        .primary()
        .expect("primary environment")
        .clone();
    second_environment.selection.environment_id = "secondary".to_string();
    turn.environments
        .environments
        .push(TurnEnvironmentState::Ready(second_environment));
}

fn mcp_tool(server: &str, namespace: &str, name: &str) -> ToolInfo {
    ToolInfo {
        server_name: server.to_string(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: name.to_string(),
        callable_namespace: namespace.to_string(),
        namespace_description: Some(format!("Tools from {server}.")),
        tool: rmcp::model::Tool::new(
            name.to_string(),
            format!("{name} test tool"),
            Arc::new(rmcp::model::object(json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            }))),
        ),
        openai_file_input_optional_fields: Default::default(),
        connector_id: None,
        connector_name: None,
        plugin_display_names: Vec::new(),
    }
}

fn mcp_runtime(
    server: &str,
    namespace: &str,
    name: &str,
    exposure: ToolExposure,
) -> RegisteredTool {
    let handler: Arc<dyn CoreToolRuntime> = Arc::new(
        McpHandler::new(mcp_tool(server, namespace, name)).expect("MCP tool spec should build"),
    );
    RegisteredTool {
        runtime: handler,
        exposure,
    }
}

fn dynamic_tool(namespace: Option<&str>, name: &str, defer_loading: bool) -> DynamicToolSpec {
    let function = codex_protocol::dynamic_tools::DynamicToolFunctionSpec {
        name: name.to_string(),
        description: format!("{name} dynamic tool"),
        input_schema: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false,
        }),
        defer_loading,
    };
    match namespace {
        Some(namespace) => {
            DynamicToolSpec::Namespace(codex_protocol::dynamic_tools::DynamicToolNamespaceSpec {
                name: namespace.to_string(),
                description: format!("{namespace} dynamic tools"),
                tools: vec![
                    codex_protocol::dynamic_tools::DynamicToolNamespaceTool::Function(function),
                ],
            })
        }
        None => DynamicToolSpec::Function(function),
    }
}

fn has_parameter(spec: &ToolSpec, parameter_name: &str) -> bool {
    serde_json::to_value(spec)
        .expect("tool spec should serialize")
        .pointer(&format!("/parameters/properties/{parameter_name}"))
        .is_some()
}

fn apply_patch_accepts_environment_id(spec: &ToolSpec) -> bool {
    match spec {
        ToolSpec::Freeform(tool) if tool.name == "apply_patch" => {
            tool.grammar.definition.contains("Environment ID")
        }
        _ => false,
    }
}

#[tokio::test]
async fn request_user_input_tool_respects_experimental_config_gate() {
    let enabled = probe(|turn| set_features(turn, &[Feature::DefaultModeRequestUserInput])).await;
    enabled.assert_visible_contains(&["request_user_input"]);
    enabled.assert_registered_contains(&["request_user_input"]);
    assert_eq!(
        enabled.exposure("request_user_input"),
        ToolExposure::DirectModelOnly
    );

    let disabled = probe(|turn| {
        update_config(turn, |config| {
            config.experimental_request_user_input_enabled = false;
        });
    })
    .await;
    disabled.assert_visible_lacks(&["request_user_input"]);
    disabled.assert_registered_lacks(&["request_user_input"]);
}

#[tokio::test]
async fn request_user_input_stays_direct_in_code_mode_only() {
    let plan = probe(|turn| {
        set_tool_mode(turn, ToolMode::CodeModeOnly);
        set_features(turn, &[Feature::DefaultModeRequestUserInput]);
    })
    .await;

    plan.assert_visible_contains(&[
        "request_user_input",
        codex_code_mode::PUBLIC_TOOL_NAME,
        codex_code_mode::WAIT_TOOL_NAME,
    ]);
    plan.assert_registered_contains(&["request_user_input"]);
    assert_eq!(
        plan.exposure("request_user_input"),
        ToolExposure::DirectModelOnly
    );

    let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
        panic!("expected code mode exec tool");
    };
    assert!(!exec.description.contains("request_user_input"));
}

#[tokio::test]
async fn shell_family_registers_only_unified_exec_tools() {
    let plan = probe(|turn| {
        set_features(turn, &[Feature::ShellTool]);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).shell_type = ConfigShellToolType::UnifiedExec;
        });
    })
    .await;

    plan.assert_visible_contains(&["exec_command", "write_stdin"]);
    plan.assert_registered_contains(&["exec_command", "write_stdin"]);
    assert!(plan.has_terminal_controls);
    assert!(has_parameter(plan.visible_spec("exec_command"), "shell"));
}

#[tokio::test]
async fn login_shell_parameter_follows_selected_environment() {
    for allow_login_shell in [false, true] {
        let plan = probe(|turn| {
            set_feature(turn, Feature::ShellTool, /*enabled*/ true);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).shell_type =
                    ConfigShellToolType::UnifiedExec;
            });
            update_config(turn, |config| {
                config.permissions.allow_login_shell = !allow_login_shell;
            });
            let TurnEnvironmentState::Ready(environment) = turn
                .environments
                .environments
                .first_mut()
                .expect("primary environment")
            else {
                panic!("primary environment should be ready");
            };
            environment.config_mut().allow_login_shell = allow_login_shell;
        })
        .await;

        assert_eq!(
            has_parameter(plan.visible_spec("exec_command"), "login"),
            allow_login_shell
        );
        assert!(plan.has_terminal_controls);
    }
}

#[tokio::test]
async fn login_shell_parameter_is_available_when_any_environment_allows_it() {
    let plan = probe(|turn| {
        set_features(turn, &[Feature::ShellTool]);
        update_config(turn, |config| {
            config.permissions.allow_login_shell = false;
        });
        duplicate_primary_environment(turn);
        for (index, environment) in turn.environments.environments.iter_mut().enumerate() {
            let TurnEnvironmentState::Ready(environment) = environment else {
                panic!("environment should be ready");
            };
            environment.config_mut().allow_login_shell = index == 1;
        }
    })
    .await;

    assert!(has_parameter(plan.visible_spec("exec_command"), "login"));
}

#[tokio::test]
async fn disabling_shell_tools_disables_command_tools_for_all_environments() {
    let multiple_local_environments = probe(|turn| {
        set_feature(turn, Feature::ShellTool, /*enabled*/ false);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).shell_type = ConfigShellToolType::UnifiedExec;
        });
        duplicate_primary_environment(turn);
    })
    .await;
    multiple_local_environments.assert_visible_lacks(&["exec_command", "write_stdin"]);
    multiple_local_environments.assert_registered_lacks(&["exec_command", "write_stdin"]);
}

#[tokio::test]
async fn dynamic_tools_cannot_reclaim_the_reserved_exec_command_name() {
    let plan = probe_with(
        duplicate_primary_environment,
        ToolPlanInputs {
            dynamic_tools: vec![
                dynamic_tool(
                    /*namespace*/ None,
                    "exec_command",
                    /*defer_loading*/ false,
                ),
                dynamic_tool(Some("client"), "exec_command", /*defer_loading*/ false),
            ],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    plan.assert_visible_contains(&["exec_command"]);
    plan.assert_registered_contains(&["exec_command"]);
    plan.assert_visible_contains(&["client"]);
    plan.assert_registered_contains(&[&ToolName::namespaced("client", "exec_command").to_string()]);
    assert_eq!(
        plan.namespace_function_names("client"),
        &["exec_command".to_string()]
    );
}

#[tokio::test]
async fn environment_count_controls_environment_backed_tools() {
    let no_environment = probe(|turn| {
        turn.environments.environments.clear();
        set_feature(turn, Feature::ShellTool, /*enabled*/ true);
        set_feature(turn, Feature::RequestPermissionsTool, /*enabled*/ true);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).apply_patch_tool_type =
                Some(ApplyPatchToolType::Freeform);
        });
    })
    .await;
    no_environment.assert_visible_lacks(&[
        "exec_command",
        "write_stdin",
        "apply_patch",
        "view_image",
        "request_permissions",
    ]);
    no_environment.assert_registered_lacks(&[
        "exec_command",
        "write_stdin",
        "apply_patch",
        "view_image",
        "request_permissions",
    ]);
    assert!(!no_environment.has_terminal_controls);

    let multiple_environments = probe(|turn| {
        duplicate_primary_environment(turn);
        set_feature(turn, Feature::ShellTool, /*enabled*/ true);
        set_feature(turn, Feature::RequestPermissionsTool, /*enabled*/ true);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).apply_patch_tool_type =
                Some(ApplyPatchToolType::Freeform);
        });
    })
    .await;
    multiple_environments.assert_visible_contains(&[
        "exec_command",
        "apply_patch",
        "view_image",
        "request_permissions",
    ]);
    assert!(multiple_environments.has_terminal_controls);
    assert!(has_parameter(
        multiple_environments.visible_spec("exec_command"),
        "environment_id"
    ));
    assert!(apply_patch_accepts_environment_id(
        multiple_environments.visible_spec("apply_patch")
    ));
    assert!(has_parameter(
        multiple_environments.visible_spec("view_image"),
        "environment_id"
    ));
}

#[tokio::test]
async fn environment_tools_follow_the_step_context() {
    let (_session, mut turn) = make_session_and_context().await;
    update_turn_settings_for_test(&mut turn, |settings| {
        Arc::make_mut(&mut settings.model_info).apply_patch_tool_type =
            Some(ApplyPatchToolType::Freeform);
    });

    let environments = turn.environments.clone();
    turn.environments.environments.clear();
    let turn = Arc::new(turn);
    let mcp = Arc::new(codex_mcp::McpBinding::empty(mcp_config_for_test(
        &turn.config,
    )));

    let plan = ToolPlanProbe::from_router(ToolRouter::from_registry(
        turn.as_ref(),
        turn.model_info(),
        build_core_tool_registry(
            turn.as_ref(),
            turn.model_info(),
            &environments,
            mcp.as_ref(),
        ),
        super::hosted_model_tool_specs(turn.as_ref(), turn.model_info(), &[]),
        &Default::default(),
    ));

    // JT's model offers environment tools inside code mode.
    for tool_name in ["exec_command", "apply_patch", "view_image"] {
        assert!(
            plan.code_mode_tool_names.contains_key(tool_name),
            "code mode should offer {tool_name}: {:?}",
            plan.code_mode_tool_names.keys().collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn mcp_and_tool_search_follow_direct_and_deferred_tool_exposure() {
    let direct_mcp = probe_with(
        |_| {},
        ToolPlanInputs {
            tool_runtimes: vec![mcp_runtime(
                "direct",
                "mcp__direct",
                "lookup",
                ToolExposure::Direct,
            )],
            ..ToolPlanInputs::default()
        },
    )
    .await;
    assert_eq!(
        direct_mcp.namespace_function_names("mcp__direct"),
        &["lookup".to_string()]
    );

    let searchable_mcp = || ToolPlanInputs {
        tool_runtimes: vec![mcp_runtime(
            "searchable",
            "mcp__searchable",
            "lookup",
            ToolExposure::Deferred,
        )],
        ..ToolPlanInputs::default()
    };

    let missing_model_capability = probe_with(
        |turn| {
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = false;
            });
        },
        searchable_mcp(),
    )
    .await;
    missing_model_capability.assert_visible_lacks(&["tool_search"]);

    let missing_deferred_tools = probe(|turn| {
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
        });
    })
    .await;
    missing_deferred_tools.assert_visible_lacks(&["tool_search"]);
    missing_deferred_tools.assert_visible_lacks(&[
        "list_mcp_resources",
        "list_mcp_resource_templates",
        "read_mcp_resource",
    ]);

    let enabled = probe_with(
        |turn| {
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
        },
        searchable_mcp(),
    )
    .await;
    enabled.assert_visible_contains(&["tool_search"]);
    enabled.assert_registered_contains(&[
        "tool_search",
        &ToolName::namespaced("mcp__searchable", "lookup").to_string(),
    ]);

    let reserved_namespace = probe_with(
        |turn| {
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
        },
        ToolPlanInputs {
            tool_runtimes: vec![
                mcp_runtime(
                    "reserved_direct",
                    "tool_search",
                    "inspect",
                    ToolExposure::Direct,
                ),
                mcp_runtime(
                    "reserved_deferred",
                    "tool_search",
                    "tool_search_tool",
                    ToolExposure::Deferred,
                ),
                mcp_runtime(
                    "searchable",
                    "mcp__searchable",
                    "lookup",
                    ToolExposure::Deferred,
                ),
            ],
            ..ToolPlanInputs::default()
        },
    )
    .await;
    reserved_namespace.assert_visible_contains(&["tool_search"]);
    reserved_namespace.assert_registered_contains(&[
        "tool_search",
        &ToolName::namespaced("mcp__searchable", "lookup").to_string(),
    ]);
    reserved_namespace.assert_registered_lacks(&[
        &ToolName::namespaced("tool_search", "inspect").to_string(),
        &ToolName::namespaced("tool_search", "tool_search_tool").to_string(),
    ]);
    assert!(matches!(
        reserved_namespace.visible_spec("tool_search"),
        ToolSpec::ToolSearch { .. }
    ));
}

#[tokio::test]
async fn tool_namespaces_info_is_opt_in_and_tracks_mcp_exposure() {
    for (enabled, use_responses_lite) in [(false, true), (true, false), (true, true)] {
        let plan = probe_with(
            |turn| {
                update_config(turn, |config| {
                    config.tool_registry.turn_metadata_includes_tool_info = enabled;
                });
                set_tool_mode(turn, ToolMode::CodeModeOnly);
                update_turn_settings_for_test(turn, |settings| {
                    Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
                    Arc::make_mut(&mut settings.model_info).use_responses_lite = use_responses_lite;
                });
            },
            ToolPlanInputs {
                tool_runtimes: vec![
                    mcp_runtime("registry", "mcp__registry", "direct", ToolExposure::Direct),
                    mcp_runtime(
                        "registry",
                        "mcp__registry",
                        "deferred",
                        ToolExposure::Deferred,
                    ),
                ],
                ..ToolPlanInputs::default()
            },
        )
        .await;

        let Some(namespaces) = plan.tool_namespaces_info else {
            assert!(
                !enabled || !use_responses_lite,
                "opted-in Responses Lite planning should return namespaces"
            );
            continue;
        };
        assert!(enabled && use_responses_lite);

        let namespace = namespaces
            .get("mcp__registry")
            .expect("MCP namespace should be included");
        assert_eq!(namespace.name, "mcp__registry");
        assert_eq!(
            namespace.functions.get("direct"),
            Some(&TurnToolFunctionInfo {
                // Code-mode-only offers it inside code mode, not directly.
                name: "direct".to_string(),
                direct: false,
                code_mode_name: Some("mcp__registry__direct".to_string()),
                deferred: false,
                source: TurnToolSource::Mcp {
                    server_name: "registry".to_string(),
                },
            })
        );
        assert_eq!(
            namespace.functions.get("deferred"),
            Some(&TurnToolFunctionInfo {
                // Code-mode-only declares it in code mode instead of deferring it.
                name: "deferred".to_string(),
                direct: false,
                code_mode_name: Some("mcp__registry__deferred".to_string()),
                deferred: false,
                source: TurnToolSource::Mcp {
                    server_name: "registry".to_string(),
                },
            })
        );
    }
}

#[tokio::test]
async fn candidate_model_plan_leaves_selected_model_and_inventory_unchanged() {
    let (_session, mut turn) = make_session_and_context().await;
    set_features(&mut turn, &[Feature::ShellTool, Feature::UnifiedExec]);
    update_config(&mut turn, |config| {
        config.tool_registry.turn_metadata_includes_tool_info = true;
    });
    update_turn_settings_for_test(&mut turn, |settings| {
        let model = Arc::make_mut(&mut settings.model_info);
        model.tool_mode = Some(ToolMode::Direct);
        model.use_responses_lite = true;
        model.shell_type = ConfigShellToolType::Disabled;
        model.apply_patch_tool_type = None;
    });
    let selected_model = Arc::clone(turn.model_info());
    let selected = ToolPlanProbe::from_router(plan_with_model(
        &turn,
        turn.model_info(),
        ToolPlanInputs::default(),
    ));

    let mut candidate_model = selected_model.as_ref().clone();
    candidate_model.tool_mode = Some(ToolMode::CodeModeOnly);
    candidate_model.shell_type = ConfigShellToolType::UnifiedExec;
    candidate_model.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    let candidate = ToolPlanProbe::from_router(plan_with_model(
        &turn,
        &candidate_model,
        ToolPlanInputs::default(),
    ));

    candidate.assert_visible_contains(&["exec", "wait"]);
    candidate.assert_visible_lacks(&["exec_command", "write_stdin", "apply_patch"]);
    candidate.assert_registered_contains(&["exec_command", "write_stdin", "apply_patch"]);
    assert_eq!(candidate.tool_mode, ToolMode::CodeModeOnly);
    assert!(candidate.requires_code_mode_worker);
    assert!(candidate.has_terminal_controls);
    assert_eq!(
        candidate
            .tool_namespaces_info
            .as_ref()
            .expect("candidate inventory")["functions"]
            .functions["apply_patch"],
        TurnToolFunctionInfo {
            name: "apply_patch".to_string(),
            direct: false,
            code_mode_name: Some("apply_patch".to_string()),
            deferred: false,
            source: TurnToolSource::Harness,
        }
    );
    assert_eq!(turn.model_info(), &selected_model);
    assert_eq!(
        ToolPlanProbe::from_router(plan_with_model(
            &turn,
            turn.model_info(),
            ToolPlanInputs::default(),
        )),
        selected,
    );
}

#[tokio::test]
async fn strict_namespace_ownership_requires_tool_namespace_inventory_opt_in() {
    for (enabled, second_exposure) in [
        (false, ToolExposure::Direct),
        (true, ToolExposure::Direct),
        (true, ToolExposure::Hidden),
    ] {
        let (_session, mut turn) = make_session_and_context().await;
        update_config(&mut turn, |config| {
            config.tool_registry.error_on_tool_collisions = true;
            config.tool_registry.turn_metadata_includes_tool_info = enabled;
        });
        update_turn_settings_for_test(&mut turn, |settings| {
            Arc::make_mut(&mut settings.model_info).use_responses_lite = true;
        });
        let step_context = StepContext::for_test(Arc::new(turn));
        let mut registry = build_core_tool_registry(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            &step_context.environments,
            step_context.mcp.as_ref(),
        );
        let runtimes = [
            ("first", "lookup", ToolExposure::Direct),
            ("second", "list", second_exposure),
        ]
        .into_iter()
        .map(|(server_name, tool_name, exposure)| {
            let mut tool = mcp_tool(server_name, "shared", tool_name);
            tool.namespace_description = Some("Shared tools.".to_string());
            RegisteredTool {
                runtime: Arc::new(McpHandler::new(tool).expect("MCP tool spec should build")),
                exposure,
            }
        })
        .collect();
        let hosted_specs = append_source_tools(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            &mut registry,
            runtimes,
            Vec::new(),
            &[],
        );
        let result = super::finalize_tool_router(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            registry,
            hosted_specs,
            &Default::default(),
        );

        if enabled && second_exposure != ToolExposure::Hidden {
            let error = result.err().expect("mixed namespace ownership should fail");
            assert!(matches!(
                error.details(),
                CodexErrorDetails::ToolCollision(name) if name == "shared"
            ));
        } else {
            assert!(result.is_ok(), "existing strict behavior should not change");
        }
    }
}

#[tokio::test]
async fn unified_tool_runtimes_preserve_source_order_and_collision_priority() {
    let plan = probe_with(
        |turn| {
            set_features(turn, &[Feature::ShellTool]);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).shell_type =
                    ConfigShellToolType::UnifiedExec;
            });
        },
        ToolPlanInputs {
            tool_runtimes: vec![mcp_runtime(
                "registry",
                "mcp__registry",
                "lookup",
                ToolExposure::Direct,
            )],
            extension_tool_executors: vec![
                Arc::new(TestNamespaceExtensionTool {
                    namespace: "mcp__registry",
                    tool_name: "lookup",
                }),
                Arc::new(TestNamespaceExtensionTool {
                    namespace: "registry_extension",
                    tool_name: "lookup",
                }),
            ],
            dynamic_tools: vec![dynamic_tool(
                Some("registry_dynamic"),
                "lookup",
                /*defer_loading*/ false,
            )],
        },
    )
    .await;

    let expected_source_order = [
        "exec_command",
        "mcp__registry",
        "registry_extension",
        "registry_dynamic",
    ];
    let source_order = plan
        .visible_names
        .iter()
        .map(String::as_str)
        .filter(|name| expected_source_order.contains(name))
        .collect::<Vec<_>>();
    assert_eq!(source_order, expected_source_order);

    let mcp_tool_name = ToolName::namespaced("mcp__registry", "lookup").to_string();
    let extension_tool_name = ToolName::namespaced("registry_extension", "lookup").to_string();
    let dynamic_tool_name = ToolName::namespaced("registry_dynamic", "lookup").to_string();
    plan.assert_registered_contains(&[
        "exec_command",
        &mcp_tool_name,
        &extension_tool_name,
        &dynamic_tool_name,
    ]);
    assert_eq!(
        plan.namespace_function_names("mcp__registry"),
        &["lookup".to_string()]
    );

    let ToolSpec::Namespace(namespace) = plan.visible_spec("mcp__registry") else {
        panic!("expected the MCP namespace to stay visible");
    };
    let [NamespaceTool::Function(tool)] = namespace.tools.as_slice() else {
        panic!("expected exactly one MCP tool after the extension collision");
    };
    assert_eq!(tool.description, "lookup test tool");
}

#[tokio::test]
async fn strict_tool_collisions_reject_external_and_synthetic_duplicates() {
    let cases = [
        (
            "mcp__registry.lookup",
            ToolPlanInputs {
                tool_runtimes: vec![mcp_runtime(
                    "registry",
                    "mcp__registry",
                    "lookup",
                    ToolExposure::Direct,
                )],
                extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
                    namespace: "mcp__registry",
                    tool_name: "lookup",
                })],
                ..ToolPlanInputs::default()
            },
            false,
            false,
        ),
        (
            "functions.view_image",
            ToolPlanInputs {
                dynamic_tools: vec![dynamic_tool(
                    /*namespace*/ None,
                    "view_image",
                    /*defer_loading*/ false,
                )],
                ..ToolPlanInputs::default()
            },
            false,
            false,
        ),
        (
            "functions.exec",
            ToolPlanInputs {
                dynamic_tools: vec![dynamic_tool(
                    /*namespace*/ None,
                    codex_code_mode::PUBLIC_TOOL_NAME,
                    /*defer_loading*/ false,
                )],
                ..ToolPlanInputs::default()
            },
            true,
            false,
        ),
        (
            "functions.tool_search",
            ToolPlanInputs {
                tool_runtimes: vec![mcp_runtime(
                    "registry",
                    "mcp__registry",
                    "lookup",
                    ToolExposure::Deferred,
                )],
                dynamic_tools: vec![dynamic_tool(
                    /*namespace*/ None,
                    codex_tools::TOOL_SEARCH_TOOL_NAME,
                    /*defer_loading*/ false,
                )],
                ..ToolPlanInputs::default()
            },
            false,
            true,
        ),
        (
            "tool_search.tool_search_tool",
            ToolPlanInputs {
                tool_runtimes: vec![mcp_runtime(
                    "reserved",
                    "tool_search",
                    "tool_search_tool",
                    ToolExposure::Deferred,
                )],
                ..ToolPlanInputs::default()
            },
            false,
            true,
        ),
        (
            "tool_search.inspect",
            ToolPlanInputs {
                tool_runtimes: vec![
                    mcp_runtime("reserved", "tool_search", "inspect", ToolExposure::Direct),
                    mcp_runtime(
                        "searchable",
                        "mcp__searchable",
                        "lookup",
                        ToolExposure::Deferred,
                    ),
                ],
                ..ToolPlanInputs::default()
            },
            false,
            true,
        ),
    ];

    let namespace_cases = [
        (ToolExposure::Direct, ToolExposure::Direct, false),
        (ToolExposure::Direct, ToolExposure::Deferred, true),
        (ToolExposure::Deferred, ToolExposure::Deferred, true),
        (ToolExposure::Deferred, ToolExposure::Deferred, false),
    ]
    .map(|(first_exposure, second_exposure, search_enabled)| {
        (
            "shared",
            ToolPlanInputs {
                tool_runtimes: vec![
                    mcp_runtime("first", "shared", "lookup", first_exposure),
                    mcp_runtime("second", "shared", "list", second_exposure),
                ],
                ..ToolPlanInputs::default()
            },
            false,
            search_enabled,
        )
    });

    for (expected_name, inputs, code_mode_enabled, search_enabled) in
        cases.into_iter().chain(namespace_cases)
    {
        let (_session, mut turn) = make_session_and_context().await;
        update_config(&mut turn, |config| {
            config.tool_registry.error_on_tool_collisions = true;
        });
        set_tool_mode(
            &mut turn,
            if code_mode_enabled {
                ToolMode::CodeModeOnly
            } else {
                ToolMode::Direct
            },
        );
        update_turn_settings_for_test(&mut turn, |settings| {
            Arc::make_mut(&mut settings.model_info).supports_search_tool = search_enabled;
        });
        let turn = Arc::new(turn);
        let step_context = StepContext::for_test(Arc::clone(&turn));
        let mut registry = build_core_tool_registry(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            &step_context.environments,
            step_context.mcp.as_ref(),
        );
        let hosted_specs = append_source_tools(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            &mut registry,
            inputs.tool_runtimes,
            inputs.extension_tool_executors,
            &inputs.dynamic_tools,
        );

        let error = super::finalize_tool_router(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            registry,
            hosted_specs,
            &Default::default(),
        )
        .err()
        .expect("strict tool collision should fail tool planning");
        assert!(matches!(
            error.details(),
            CodexErrorDetails::ToolCollision(name) if name == expected_name
        ));
        assert_eq!(
            error.to_string(),
            format!("duplicate tool: {expected_name}")
        );
    }
}

#[tokio::test]
async fn strict_tool_collisions_allow_multiple_tools_in_one_namespace() {
    let mut undocumented_tool = mcp_tool("shared", "shared", "undocumented");
    undocumented_tool.namespace_description = None;
    let plan = probe_with(
        |turn| {
            update_config(turn, |config| {
                config.tool_registry.error_on_tool_collisions = true;
            });
        },
        ToolPlanInputs {
            tool_runtimes: vec![
                RegisteredTool {
                    runtime: Arc::new(
                        McpHandler::new(undocumented_tool).expect("MCP tool spec should build"),
                    ),
                    exposure: ToolExposure::Direct,
                },
                mcp_runtime("shared", "shared", "lookup", ToolExposure::Direct),
                mcp_runtime("shared", "shared", "list", ToolExposure::Direct),
            ],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    assert_eq!(
        plan.namespace_function_names("shared"),
        ["list", "lookup", "undocumented"]
    );
    let ToolSpec::Namespace(namespace) = plan.visible_spec("shared") else {
        panic!("expected the shared namespace to stay visible");
    };
    assert_eq!(namespace.description, "Tools from shared.");
}

#[tokio::test]
async fn relaxed_tool_collisions_preserve_first_nonempty_namespace_description() {
    for (first_description, second_description, expected_description) in [
        (
            Some("First namespace description."),
            Some("Second namespace description."),
            "First namespace description.",
        ),
        (
            None,
            Some("Second namespace description."),
            "Second namespace description.",
        ),
    ] {
        let runtime = |name, description: Option<&str>| {
            let mut tool = mcp_tool("shared", "shared", name);
            tool.namespace_description = description.map(str::to_string);
            RegisteredTool {
                runtime: Arc::new(McpHandler::new(tool).expect("MCP tool spec should build")),
                exposure: ToolExposure::Direct,
            }
        };
        let plan = probe_with(
            |_| {},
            ToolPlanInputs {
                tool_runtimes: vec![
                    runtime("lookup", first_description),
                    runtime("list", second_description),
                ],
                ..ToolPlanInputs::default()
            },
        )
        .await;

        assert_eq!(plan.namespace_function_names("shared"), ["list", "lookup"]);
        let ToolSpec::Namespace(namespace) = plan.visible_spec("shared") else {
            panic!("expected the shared namespace to stay visible");
        };
        assert_eq!(namespace.description, expected_description);
    }
}

#[tokio::test]
async fn strict_tool_collisions_allow_identical_names_in_different_namespaces() {
    let plan = probe_with(
        |turn| {
            update_config(turn, |config| {
                config.tool_registry.error_on_tool_collisions = true;
            });
            set_tool_mode(turn, ToolMode::CodeModeOnly);
        },
        ToolPlanInputs {
            dynamic_tools: vec![
                dynamic_tool(Some("first"), "lookup", /*defer_loading*/ false),
                dynamic_tool(Some("second"), "lookup", /*defer_loading*/ false),
            ],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    plan.assert_registered_contains(&[
        &ToolName::namespaced("first", "lookup").to_string(),
        &ToolName::namespaced("second", "lookup").to_string(),
    ]);
}

#[tokio::test]
async fn code_mode_uses_the_first_normalized_tool_identity() {
    for (winner_exposure, shadow_is_deferred) in [
        (ToolExposure::Direct, true),
        (ToolExposure::Deferred, false),
    ] {
        let plan = probe_with(
            |turn| {
                update_config(turn, |config| {
                    config.tool_registry.turn_metadata_includes_tool_info = true;
                });
                set_tool_mode(turn, ToolMode::CodeModeOnly);
                update_turn_settings_for_test(turn, |settings| {
                    Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
                    Arc::make_mut(&mut settings.model_info).use_responses_lite = true;
                });
            },
            ToolPlanInputs {
                tool_runtimes: vec![mcp_runtime(
                    "winner",
                    "normalized-alias",
                    "lookup",
                    winner_exposure,
                )],
                dynamic_tools: vec![dynamic_tool(
                    Some("normalized_alias"),
                    "lookup",
                    shadow_is_deferred,
                )],
                ..ToolPlanInputs::default()
            },
        )
        .await;

        let winner_name = ToolName::namespaced("normalized-alias", "lookup");
        let shadow_name = ToolName::namespaced("normalized_alias", "lookup");
        plan.assert_registered_contains(&[&winner_name.to_string(), &shadow_name.to_string()]);
        assert_eq!(plan.exposure(&winner_name.to_string()), winner_exposure);
        assert_eq!(
            plan.exposure(&shadow_name.to_string()),
            if shadow_is_deferred {
                ToolExposure::Deferred
            } else {
                ToolExposure::Direct
            },
        );

        let tool_namespaces = plan
            .tool_namespaces_info
            .as_ref()
            .expect("opted-in Responses Lite plan should contain the supported tools");
        assert_eq!(
            plan.code_mode_tool_names.get("normalized_alias__lookup"),
            Some(&winner_name),
        );
        assert_eq!(
            tool_namespaces["normalized-alias"].functions["lookup"]
                .code_mode_name
                .as_deref(),
            Some("normalized_alias__lookup"),
        );
        assert!(
            tool_namespaces
                .get("normalized_alias")
                .and_then(|namespace| namespace.functions.get("lookup"))
                .and_then(|function| function.code_mode_name.as_ref())
                .is_none()
        );

        let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
            panic!("expected code mode exec tool");
        };
        assert!(!exec.description.contains("lookup dynamic tool"));
        assert_eq!(
            exec.description.contains("lookup test tool"),
            winner_exposure == ToolExposure::Direct,
        );
    }
}

#[tokio::test]
async fn deferred_extension_tools_are_discoverable_with_tool_search() {
    let plan = probe_with(
        |turn| {
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
        },
        ToolPlanInputs {
            extension_tool_executors: vec![Arc::new(DeferredExtensionTool)],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    plan.assert_visible_contains(&["tool_search"]);
    plan.assert_visible_lacks(&["extension_echo"]);
    plan.assert_registered_contains(&["extension_echo"]);
    assert_eq!(plan.exposure("extension_echo"), ToolExposure::Deferred);
}

#[tokio::test]
async fn tool_search_cache_rebuilds_when_deferred_sources_change() {
    let cache = ToolSearchHandlerCache::default();

    let (_session, mut first_turn) = make_session_and_context().await;
    set_tool_mode(&mut first_turn, ToolMode::Direct);
    update_turn_settings_for_test(&mut first_turn, |settings| {
        Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
    });
    let first_turn = Arc::new(first_turn);
    let first_step_context = StepContext::for_test(Arc::clone(&first_turn));
    let mut first_registry = build_core_tool_registry(
        first_step_context.turn.as_ref(),
        first_step_context.turn.model_info(),
        &first_step_context.environments,
        first_step_context.mcp.as_ref(),
    );
    let first_tool = mcp_runtime("first", "mcp__first", "lookup", ToolExposure::Deferred);
    first_registry.register_external_with_exposure(first_tool.runtime, first_tool.exposure);
    let first_router = ToolRouter::from_registry(
        first_step_context.turn.as_ref(),
        first_step_context.turn.model_info(),
        first_registry,
        super::hosted_model_tool_specs(
            first_step_context.turn.as_ref(),
            first_step_context.turn.model_info(),
            &[],
        ),
        &cache,
    );
    let first_plan = ToolPlanProbe::from_router(first_router);

    let (_session, mut second_turn) = make_session_and_context().await;
    set_tool_mode(&mut second_turn, ToolMode::Direct);
    update_turn_settings_for_test(&mut second_turn, |settings| {
        Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
    });
    let second_turn = Arc::new(second_turn);
    let second_step_context = StepContext::for_test(Arc::clone(&second_turn));
    let mut second_registry = build_core_tool_registry(
        second_step_context.turn.as_ref(),
        second_step_context.turn.model_info(),
        &second_step_context.environments,
        second_step_context.mcp.as_ref(),
    );
    let second_tool = mcp_runtime("second", "mcp__second", "lookup", ToolExposure::Deferred);
    second_registry.register_external_with_exposure(second_tool.runtime, second_tool.exposure);
    let second_router = ToolRouter::from_registry(
        second_step_context.turn.as_ref(),
        second_step_context.turn.model_info(),
        second_registry,
        super::hosted_model_tool_specs(
            second_step_context.turn.as_ref(),
            second_step_context.turn.model_info(),
            &[],
        ),
        &cache,
    );
    let second_plan = ToolPlanProbe::from_router(second_router);

    let ToolSpec::ToolSearch {
        description: first_description,
        ..
    } = first_plan.visible_spec("tool_search")
    else {
        panic!("expected first tool_search spec");
    };
    assert!(first_description.contains("- first: Tools from first."));
    assert!(!first_description.contains("- second: Tools from second."));

    let ToolSpec::ToolSearch {
        description: second_description,
        ..
    } = second_plan.visible_spec("tool_search")
    else {
        panic!("expected second tool_search spec");
    };
    assert!(second_description.contains("- second: Tools from second."));
    assert!(!second_description.contains("- first: Tools from first."));
}

#[tokio::test]
async fn tool_search_cache_rebuilds_when_deferred_world_state_changes() {
    let cache = ToolSearchHandlerCache::default();

    for world_state_enabled in [false, true, false] {
        let (_session, mut turn) = make_session_and_context().await;
        set_tool_mode(&mut turn, ToolMode::Direct);
        update_turn_settings_for_test(&mut turn, |settings| {
            Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
        });
        set_feature(
            &mut turn,
            Feature::DeferredToolWorldState,
            world_state_enabled,
        );
        let turn = Arc::new(turn);
        let step_context = StepContext::for_test(Arc::clone(&turn));
        let mut registry = build_core_tool_registry(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            &step_context.environments,
            step_context.mcp.as_ref(),
        );
        let tool = mcp_runtime(
            "calendar",
            "mcp__calendar",
            "lookup",
            ToolExposure::Deferred,
        );
        registry.register_external_with_exposure(tool.runtime, tool.exposure);
        let router = ToolRouter::from_registry(
            step_context.turn.as_ref(),
            step_context.turn.model_info(),
            registry,
            super::hosted_model_tool_specs(
                step_context.turn.as_ref(),
                step_context.turn.model_info(),
                &[],
            ),
            &cache,
        );
        let plan = ToolPlanProbe::from_router(router);
        let ToolSpec::ToolSearch { description, .. } = plan.visible_spec("tool_search") else {
            panic!("expected visible tool_search spec");
        };

        assert_eq!(
            description.contains("- calendar: Tools from calendar."),
            !world_state_enabled,
            "tool search cache should follow the deferred world-state feature"
        );
    }
}

#[tokio::test]
async fn code_mode_only_exposes_code_executor_and_hides_nested_tools() {
    let input = ToolPlanInputs {
        dynamic_tools: vec![dynamic_tool(
            Some("codex_app"),
            "lookup",
            /*defer_loading*/ false,
        )],
        ..ToolPlanInputs::default()
    };
    let plain = probe_with(|_| {}, input).await;
    assert_eq!(
        plain.namespace_function_names("codex_app"),
        &["lookup".to_string()]
    );
    plain.assert_visible_lacks(&[
        codex_code_mode::PUBLIC_TOOL_NAME,
        codex_code_mode::WAIT_TOOL_NAME,
    ]);
    assert_eq!(
        (plain.tool_mode, plain.requires_code_mode_worker),
        (ToolMode::Direct, false)
    );

    let code_mode_only = probe_with(
        |turn| {
            set_tool_mode(turn, ToolMode::CodeModeOnly);
        },
        ToolPlanInputs {
            dynamic_tools: vec![dynamic_tool(
                Some("codex_app"),
                "lookup",
                /*defer_loading*/ false,
            )],
            ..ToolPlanInputs::default()
        },
    )
    .await;
    code_mode_only.assert_visible_contains(&[
        codex_code_mode::PUBLIC_TOOL_NAME,
        codex_code_mode::WAIT_TOOL_NAME,
    ]);
    assert_eq!(
        (
            code_mode_only.tool_mode,
            code_mode_only.requires_code_mode_worker
        ),
        (ToolMode::CodeModeOnly, true),
    );
    assert_eq!(
        code_mode_only.namespace_function_names("codex_app"),
        Vec::<String>::new().as_slice()
    );

    let realtime = probe_with(
        |turn| {
            turn.extension_data
                .insert(crate::realtime_tools::RealtimeRuntime {
                    origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
                });
            set_tool_mode(turn, ToolMode::Direct);
            update_config(turn, |config| {
                config
                    .realtime
                    .tool_exposure
                    .insert("jt.lookup".to_string(), true);
            });
        },
        ToolPlanInputs {
            dynamic_tools: vec![dynamic_tool(
                Some("jt"),
                "lookup",
                /*defer_loading*/ false,
            )],
            ..ToolPlanInputs::default()
        },
    )
    .await;
    assert_eq!(
        (realtime.tool_mode, realtime.requires_code_mode_worker),
        (ToolMode::Direct, false)
    );
    assert_eq!(
        realtime.namespace_function_names("jt"),
        &["lookup".to_string()]
    );
    assert_eq!(realtime.registered_names, vec!["jtlookup"]);
}

#[tokio::test]
async fn voice_gets_only_the_time_unless_the_settings_expose_a_tool() {
    let voice_plan = |exposure: &'static [(&'static str, bool)]| {
        probe_with(
            move |turn| {
                turn.extension_data
                    .insert(crate::realtime_tools::RealtimeRuntime {
                        origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
                    });
                update_turn_settings_for_test(turn, |settings| {
                    let model_info = Arc::make_mut(&mut settings.model_info);
                    model_info
                        .experimental_supported_tools
                        .push("clock".to_string());
                    model_info.supports_search_tool = true;
                });
                update_config(turn, |config| {
                    for (name, exposed) in exposure {
                        config
                            .realtime
                            .tool_exposure
                            .insert((*name).to_string(), *exposed);
                    }
                });
            },
            ToolPlanInputs {
                // JT's browser, served over MCP, stays a reasoning tool unless exposed.
                tool_runtimes: vec![mcp_runtime(
                    "browser",
                    "mcp__browser",
                    "browser",
                    ToolExposure::Direct,
                )],
                dynamic_tools: vec![dynamic_tool(
                    Some("jt"),
                    "lookup",
                    /*defer_loading*/ true,
                )],
                ..ToolPlanInputs::default()
            },
        )
    };
    assert_eq!(
        voice_plan(&[]).await.registered_names,
        vec!["clockcurr_time"]
    );
    voice_plan(&[("mcp__browser.browser", true)])
        .await
        .assert_registered_contains(&["clockcurr_time", "mcp__browserbrowser"]);
    assert_eq!(
        voice_plan(&[("exec_command", true), ("clock.curr_time", false)])
            .await
            .registered_names,
        vec!["exec_command"]
    );
    let deferred = voice_plan(&[("jt.lookup", true)]).await;
    deferred.assert_registered_contains(&["clockcurr_time", "jtlookup"]);
    deferred.assert_registered_lacks(&["tool_search"]);
    deferred.assert_visible_lacks(&["tool_search"]);

    let searchable = voice_plan(&[("jt.lookup", true), ("tool_search", true)]).await;
    searchable.assert_registered_contains(&["tool_search"]);
    searchable.assert_visible_contains(&["tool_search"]);

    let disabled_search = voice_plan(&[
        ("jt.lookup", true),
        ("tool_search", true),
        ("functions.tool_search", false),
    ])
    .await;
    disabled_search.assert_registered_lacks(&["tool_search"]);
    disabled_search.assert_visible_lacks(&["tool_search"]);
}

#[tokio::test]
async fn code_mode_config_updates_exec_description() {
    for (configured_yield_time_ms, expected_yield_time_ms) in
        [(None, 30_000), (Some(10_000), 10_000)]
    {
        let plan = probe(|turn| {
            set_tool_mode(turn, ToolMode::CodeModeOnly);
            if let Some(yield_time_ms) = configured_yield_time_ms {
                update_config(turn, |config| {
                    config.code_mode.default_exec_yield_time_ms = yield_time_ms;
                });
            }
        })
        .await;

        let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
            panic!("expected code mode exec tool");
        };
        assert!(
            exec.description
                .contains(&format!("Defaults to {expected_yield_time_ms} ms."))
        );
    }
}

#[tokio::test]
async fn code_mode_only_exposes_configured_dynamic_namespace_directly() {
    let plan = probe_with(
        |turn| {
            set_tool_mode(turn, ToolMode::CodeModeOnly);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
            update_config(turn, |config| {
                config.code_mode.direct_only_tool_namespaces = vec!["direct_only".to_string()];
            });
        },
        ToolPlanInputs {
            dynamic_tools: vec![dynamic_tool(
                Some("direct_only"),
                "lookup",
                /*defer_loading*/ true,
            )],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    plan.assert_visible_contains(&[
        codex_code_mode::PUBLIC_TOOL_NAME,
        codex_code_mode::WAIT_TOOL_NAME,
        "direct_only",
    ]);
    plan.assert_visible_lacks(&["tool_search"]);
    assert_eq!(
        plan.exposure(&ToolName::namespaced("direct_only", "lookup").to_string()),
        ToolExposure::DirectModelOnly
    );
    let ToolSpec::Namespace(namespace) = plan.visible_spec("direct_only") else {
        panic!("expected direct-only namespace spec");
    };
    let NamespaceTool::Function(tool) = &namespace.tools[0] else {
        panic!("expected direct-only namespace function tool");
    };
    assert!(!tool.deferred);
    let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
        panic!("expected code mode exec tool");
    };
    assert!(!exec.description.contains("direct_only_lookup(args:"));
}

#[tokio::test]
async fn code_mode_only_exposes_default_namespace_tools_directly() {
    let plan = probe(|turn| {
        set_tool_mode(turn, ToolMode::CodeModeOnly);
        update_config(turn, |config| {
            config.code_mode.direct_only_tool_namespaces = vec!["functions".to_string()];
        });
    })
    .await;

    plan.assert_visible_contains(&["view_image"]);
    assert_eq!(plan.exposure("view_image"), ToolExposure::DirectModelOnly);

    let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
        panic!("expected code mode exec tool");
    };
    assert!(!exec.description.contains("view_image(args:"));
}

#[tokio::test]
async fn excluded_deferred_namespaces_do_not_enable_nested_tool_guidance() {
    let plan = probe_with(
        |turn| {
            set_tool_mode(turn, ToolMode::CodeModeOnly);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
            update_config(turn, |config| {
                config.code_mode.excluded_tool_namespaces = vec!["excluded".to_string()];
            });
        },
        ToolPlanInputs {
            dynamic_tools: vec![dynamic_tool(
                Some("excluded"),
                "lookup",
                /*defer_loading*/ true,
            )],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
        panic!("expected code mode exec tool");
    };
    assert!(
        !exec
            .description
            .contains("Some deferred nested tools may be omitted")
    );
    plan.assert_registered_contains(&[
        &ToolName::namespaced("excluded", "lookup").to_string(),
        "tool_search",
    ]);
}

#[tokio::test]
async fn code_mode_excludes_default_namespace_tools() {
    let plan = probe(|turn| {
        set_tool_mode(turn, ToolMode::CodeModeOnly);
        update_config(turn, |config| {
            config.code_mode.excluded_tool_namespaces = vec!["functions".to_string()];
        });
    })
    .await;

    plan.assert_registered_contains(&["view_image"]);
    assert_eq!(plan.exposure("view_image"), ToolExposure::Direct);
    // Code-mode-only has no direct surface for a namespace excluded from code mode.
    plan.assert_visible_lacks(&["view_image"]);

    let ToolSpec::Freeform(exec) = plan.visible_spec(codex_code_mode::PUBLIC_TOOL_NAME) else {
        panic!("expected code mode exec tool");
    };
    assert!(!exec.description.contains("view_image(args:"));
}

#[tokio::test]
async fn hosted_web_search_fallback_follows_winning_browser_runtime() {
    let plan = probe_with(
        |turn| {
            use_full_format(turn);
            set_feature(turn, Feature::StandaloneWebSearch, /*enabled*/ true);
            set_web_search_mode(turn, WebSearchMode::Live);
        },
        ToolPlanInputs {
            tool_runtimes: vec![mcp_runtime(
                "browser_collision",
                "web",
                "run",
                ToolExposure::Direct,
            )],
            extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
                namespace: "web",
                tool_name: "run",
            })],
            ..ToolPlanInputs::default()
        },
    )
    .await;

    let ToolSpec::Namespace(namespace) = plan.visible_spec("web") else {
        panic!("expected the winning browser namespace");
    };
    assert_eq!(namespace.description, "Tools from browser_collision.");
    plan.assert_visible_contains(&["web_search"]);
}

#[tokio::test]
async fn web_search_exposed_to_voice_needs_no_feature_flag() {
    let web_run = || ToolPlanInputs {
        extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
            namespace: "web",
            tool_name: "run",
        })],
        ..ToolPlanInputs::default()
    };

    let realtime = probe_with(
        |turn| {
            turn.extension_data
                .insert(crate::realtime_tools::RealtimeRuntime {
                    origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
                });
            update_config(turn, |config| {
                config
                    .realtime
                    .tool_exposure
                    .insert("web.run".to_string(), true);
            });
        },
        web_run(),
    )
    .await;
    assert_eq!(
        realtime.namespace_function_names("web"),
        &["run".to_string()]
    );

    let realtime_search_disabled = probe_with(
        |turn| {
            turn.extension_data
                .insert(crate::realtime_tools::RealtimeRuntime {
                    origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
                });
            update_config(turn, |config| {
                config
                    .realtime
                    .tool_exposure
                    .insert("web.run".to_string(), true);
            });
            set_web_search_mode(turn, WebSearchMode::Disabled);
        },
        web_run(),
    )
    .await;
    assert_eq!(
        realtime_search_disabled.namespace_function_names("web"),
        Vec::<String>::new().as_slice()
    );

    let normal_turn = probe_with(use_full_format, web_run()).await;
    assert_eq!(
        normal_turn.namespace_function_names("web"),
        Vec::<String>::new().as_slice()
    );
}

#[tokio::test]
async fn an_explicit_search_provider_uses_standalone_search_without_the_feature_flag() {
    for mode in [WebSearchMode::Live, WebSearchMode::Disabled] {
        let plan = probe_with(
            |turn| {
                use_full_format(turn);
                set_web_search_mode(turn, mode);
                update_config(turn, |config| {
                    config.service_providers.web_search = Some("search".to_string());
                    config.model_providers.insert(
                        "search".to_string(),
                        codex_model_provider_info::ModelProviderInfo::create_openai_provider(Some(
                            "https://search.example.com/v1".to_string(),
                        )),
                    );
                });
            },
            ToolPlanInputs {
                extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
                    namespace: "web",
                    tool_name: "run",
                })],
                ..ToolPlanInputs::default()
            },
        )
        .await;
        assert_eq!(
            plan.namespace_function_names("web"),
            if mode == WebSearchMode::Disabled {
                Vec::<String>::new()
            } else {
                vec!["run".to_string()]
            }
        );
        plan.assert_visible_lacks(&["web_search"]);
    }
}

#[tokio::test]
async fn a_brain_without_hosted_search_gets_standalone_web_search() {
    let plan = probe_with(
        |turn| {
            turn.provider = create_model_provider(
                codex_model_provider_info::ModelProviderInfo::create_anthropic_provider(),
                turn.auth_manager.clone(),
            );
        },
        ToolPlanInputs {
            extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
                namespace: "web",
                tool_name: "run",
            })],
            ..ToolPlanInputs::default()
        },
    )
    .await;
    plan.assert_registered_contains(&[ToolName::namespaced("web", "run").to_string().as_str()]);
    plan.assert_visible_lacks(&["web_search"]);
}

#[tokio::test]
async fn hosted_web_search_follows_runtime_gates() {
    let live_web_search = probe(|turn| {
        use_full_format(turn);
        set_web_search_mode(turn, WebSearchMode::Live);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).web_search_tool_type =
                WebSearchToolType::TextAndImage;
        });
    })
    .await;
    assert_eq!(
        live_web_search.visible_spec("web_search"),
        &ToolSpec::WebSearch(codex_tools::WebSearchTool {
            access: codex_tools::WebSearchAccess::Live,
            filters: None,
            user_location: None,
            context_size: None,
            images: true,
        })
    );

    let code_mode_only = probe(|turn| {
        use_full_format(turn);
        use_chatgpt_auth(turn);
        set_tool_mode(turn, ToolMode::CodeModeOnly);
        set_web_search_mode(turn, WebSearchMode::Live);
        update_turn_settings_for_test(turn, |settings| {
            Arc::make_mut(&mut settings.model_info).input_modalities = vec![InputModality::Image];
        });
    })
    .await;
    assert_eq!(
        code_mode_only.visible_names,
        vec![
            // Code-mode entrypoints.
            codex_code_mode::PUBLIC_TOOL_NAME,
            codex_code_mode::WAIT_TOOL_NAME,
            // Hosted Responses tools.
            "web_search",
        ]
    );

    let standalone_web_search_without_web_run = probe(|turn| {
        use_full_format(turn);
        set_feature(turn, Feature::StandaloneWebSearch, /*enabled*/ true);
        set_web_search_mode(turn, WebSearchMode::Live);
    })
    .await;
    standalone_web_search_without_web_run.assert_visible_contains(&["web_search"]);

    let standalone_web_search_with_dynamic_web_run = probe_with(
        |turn| {
            use_full_format(turn);
            set_feature(turn, Feature::StandaloneWebSearch, /*enabled*/ true);
            set_web_search_mode(turn, WebSearchMode::Live);
        },
        ToolPlanInputs {
            dynamic_tools: vec![dynamic_tool(
                Some("web"),
                "run",
                /*defer_loading*/ false,
            )],
            ..Default::default()
        },
    )
    .await;
    standalone_web_search_with_dynamic_web_run.assert_visible_contains(&["web", "web_search"]);

    let standalone_web_search_with_mcp_web_run = probe_with(
        |turn| {
            use_full_format(turn);
            set_feature(turn, Feature::StandaloneWebSearch, /*enabled*/ true);
            set_web_search_mode(turn, WebSearchMode::Live);
        },
        ToolPlanInputs {
            tool_runtimes: vec![mcp_runtime(
                "web_server",
                "web",
                "run",
                ToolExposure::Direct,
            )],
            ..Default::default()
        },
    )
    .await;
    standalone_web_search_with_mcp_web_run.assert_visible_contains(&["web", "web_search"]);

    let standalone_web_search = probe_with(
        |turn| {
            use_full_format(turn);
            set_feature(turn, Feature::StandaloneWebSearch, /*enabled*/ true);
            set_web_search_mode(turn, WebSearchMode::Live);
        },
        ToolPlanInputs {
            extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
                namespace: "web",
                tool_name: "run",
            })],
            ..Default::default()
        },
    )
    .await;
    standalone_web_search.assert_visible_lacks(&["web_search"]);
}

fn thinking_mode_inputs() -> ToolPlanInputs {
    ToolPlanInputs {
        // The low-level browser and client tools reach neither mode; the user's own MCP tools
        // reach slow thinking only.
        tool_runtimes: vec![
            mcp_runtime("browser", "mcp__browser", "browser", ToolExposure::Direct),
            mcp_runtime("notes", "mcp__notes", "append", ToolExposure::Direct),
        ],
        dynamic_tools: vec![dynamic_tool(
            Some("jt"),
            "lookup",
            /*defer_loading*/ false,
        )],
        extension_tool_executors: vec![Arc::new(TestNamespaceExtensionTool {
            namespace: "web",
            tool_name: "run",
        })],
    }
}

fn as_voice(turn: &mut TurnContext) {
    turn.extension_data
        .insert(crate::realtime_tools::RealtimeRuntime {
            origin: codex_history::entry::EntryOrigin::unrecorded_voice(),
        });
}

const TURNED_OFF_TOOLS: [&str; 11] = [
    codex_code_mode::PUBLIC_TOOL_NAME,
    codex_code_mode::WAIT_TOOL_NAME,
    "exec_command",
    "write_stdin",
    "shell",
    "shell_command",
    "apply_patch",
    "update_plan",
    "request_user_input",
    "tool_search",
    "mcp__browser",
];

#[tokio::test]
async fn fast_thinking_gets_only_its_fixed_tools() {
    let plan = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            set_features(turn, &[Feature::DefaultModeRequestUserInput]);
            as_voice(turn);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).supports_search_tool = true;
            });
            // The settings cannot add tools to a mode.
            update_config(turn, |config| {
                for name in [
                    "exec_command",
                    "jt.lookup",
                    "mcp__browser.browser",
                    "web.run",
                ] {
                    config.realtime.tool_exposure.insert(name.to_string(), true);
                }
            });
        },
        thinking_mode_inputs(),
    )
    .await;
    let mut registered = plan.registered_names.clone();
    registered.sort();
    assert_eq!(
        registered,
        vec![
            "clockcurr_time",
            "manage_delegation",
            "resolve_request",
            "schedule"
        ]
    );
    plan.assert_visible_lacks(&TURNED_OFF_TOOLS);
    plan.assert_visible_lacks(&["web", "jt", "web_search", "mcp__notes", "delegate"]);
    // A `steer` of fast thinking's goes to slow thinking; it answers no waiting request here.
    let ToolSpec::Function(manage) = plan.visible_spec("manage_delegation") else {
        panic!("manage_delegation is a function");
    };
    let parameters = serde_json::to_value(&manage.parameters).expect("schema serializes");
    assert_eq!(
        parameters["properties"]["action"]["enum"],
        json!([
            "status",
            "steer",
            "stop",
            "pause_everything",
            "resume_everything"
        ])
    );
    // It proposes, keeps, lists and changes schedules; pausing, resuming and removing take
    // thinking deeper.
    let ToolSpec::Function(schedule) = plan.visible_spec("schedule") else {
        panic!("schedule is a function");
    };
    let parameters = serde_json::to_value(&schedule.parameters).expect("schema serializes");
    assert_eq!(
        parameters["properties"]["action"]["enum"],
        json!(["create", "confirm", "list", "update"])
    );
}

#[tokio::test]
async fn slow_thinking_gets_only_its_fixed_tools_as_direct_functions() {
    let plan = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            set_features(turn, &[Feature::DefaultModeRequestUserInput]);
            // Every bundled reasoning model declares code mode.
            set_tool_mode(turn, ToolMode::CodeModeOnly);
            use_full_format(turn);
        },
        thinking_mode_inputs(),
    )
    .await;
    assert_eq!(
        (plan.tool_mode, plan.requires_code_mode_worker),
        (ToolMode::Direct, false)
    );
    let mut registered = plan.registered_names.clone();
    registered.sort();
    let has_web_search = registered.iter().any(|name| name == "webrun")
        || plan.visible_names.iter().any(|name| name == "web_search");
    assert!(
        has_web_search,
        "slow thinking searches the web: {registered:?}"
    );
    registered.retain(|name| name != "webrun");
    assert_eq!(
        registered,
        vec![
            "clockcurr_time",
            "delegate",
            "explain_with_sketch",
            "inbox",
            "manage_delegation",
            "mcp__notesappend",
            "read_file",
            "read_transcript",
            "remain_silent",
            "run_shortcut",
            "schedule",
            "view_image",
            "wait_for_user"
        ]
    );
    plan.assert_visible_lacks(&TURNED_OFF_TOOLS);
    plan.assert_visible_lacks(&["jt"]);
}

#[tokio::test]
async fn slow_thinking_offers_direct_tools_without_provider_namespaces() {
    let plan = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            set_tool_mode(turn, ToolMode::CodeModeOnly);
            turn.provider = create_model_provider(
                codex_model_provider_info::ModelProviderInfo::create_anthropic_provider(),
                turn.auth_manager.clone(),
            );
        },
        thinking_mode_inputs(),
    )
    .await;
    let tools = crate::contract_bridge::contract_tools(&plan.visible_specs);
    let mut names = tools
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        vec![
            "clock__curr_time",
            "delegate",
            "explain_with_sketch",
            "inbox",
            "manage_delegation",
            "mcp__notes__append",
            "read_file",
            "read_transcript",
            "remain_silent",
            "run_shortcut",
            "schedule",
            "view_image",
            "wait_for_user"
        ]
    );
    // Anthropic searches with its own tool, not OpenAI's.
    assert!(tools.web_search, "Anthropic's own search is offered");
}

#[tokio::test]
async fn the_full_tool_set_turns_the_turned_off_tools_on_again() {
    let plan = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, true);
            set_tool_mode(turn, ToolMode::CodeModeOnly);
        },
        ToolPlanInputs::default(),
    )
    .await;
    assert_eq!(plan.tool_mode, ToolMode::CodeModeOnly);
    plan.assert_registered_contains(&["exec_command"]);
    plan.assert_visible_contains(&[codex_code_mode::PUBLIC_TOOL_NAME]);
}

/// On OpenAI slow thinking searches with OpenAI's search on either request format: the hosted
/// tool on the full format, the standalone `web.run` on Responses Lite, which takes no hosted
/// tools.
#[tokio::test]
async fn slow_thinking_searches_with_openai_on_either_request_format() {
    let full = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            use_full_format(turn);
        },
        thinking_mode_inputs(),
    )
    .await;
    assert!(
        full.visible_names.iter().any(|name| name == "web_search")
            || full.registered_names.iter().any(|name| name == "webrun"),
        "full format: {:?} {:?}",
        full.visible_names,
        full.registered_names
    );
    let lite = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            update_turn_settings_for_test(turn, |settings| {
                Arc::make_mut(&mut settings.model_info).use_responses_lite = true;
            });
        },
        thinking_mode_inputs(),
    )
    .await;
    assert!(
        lite.registered_names.iter().any(|name| name == "webrun"),
        "Responses Lite: {:?}",
        lite.registered_names
    );
    assert!(!lite.visible_names.iter().any(|name| name == "web_search"));
}

/// Briefings cannot use hosted search, so full Responses needs the standalone tool too.
#[tokio::test]
async fn a_briefing_has_standalone_search_on_either_openai_request_format() {
    for lite in [false, true] {
        for mode in [WebSearchMode::Live, WebSearchMode::Disabled] {
            let plan = probe_with(
                |turn| {
                    turn.session_source = codex_protocol::protocol::SessionSource::Internal(
                        codex_protocol::protocol::InternalSessionSource::Briefing,
                    );
                    set_feature(turn, Feature::StandaloneWebSearch, false);
                    set_web_search_mode(turn, mode);
                    update_turn_settings_for_test(turn, |settings| {
                        Arc::make_mut(&mut settings.model_info).use_responses_lite = lite;
                    });
                },
                thinking_mode_inputs(),
            )
            .await;
            let mut expected = vec!["briefing_result".to_string()];
            if mode != WebSearchMode::Disabled {
                expected.push(ToolName::namespaced("web", "run").to_string());
            }
            let mut registered = plan.registered_names.clone();
            registered.sort();
            expected.sort();
            assert_eq!(registered, expected, "lite={lite}, mode={mode:?}");
            plan.assert_visible_contains(&["briefing_result"]);
            plan.assert_visible_lacks(&["web_search"]);
        }
    }
}

/// A briefing on Qwen uses its own search unless the user chose a separate search provider.
#[tokio::test]
async fn a_briefing_uses_qwen_search_unless_another_search_provider_is_selected() {
    for search_provider in [None, Some("search")] {
        for mode in [WebSearchMode::Live, WebSearchMode::Disabled] {
            let plan = probe_with(
                |turn| {
                    turn.session_source = codex_protocol::protocol::SessionSource::Internal(
                        codex_protocol::protocol::InternalSessionSource::Briefing,
                    );
                    let mut info =
                        codex_model_provider_info::ModelProviderInfo::create_anthropic_provider();
                    info.id = "qwen".to_string();
                    info.wire_api = codex_model_provider_info::WireApi::ChatCompletions;
                    turn.provider = create_model_provider(info, turn.auth_manager.clone());
                    update_config(turn, |config| {
                        config.service_providers.web_search = search_provider.map(str::to_string);
                    });
                    set_web_search_mode(turn, mode);
                },
                ToolPlanInputs {
                    extension_tool_executors: vec![
                        Arc::new(TestNamespaceExtensionTool {
                            namespace: "web",
                            tool_name: "run",
                        }),
                        Arc::new(TestPlainExtensionTool("web_search")),
                    ],
                    ..ToolPlanInputs::default()
                },
            )
            .await;
            let mut expected = vec!["briefing_result".to_string()];
            if mode != WebSearchMode::Disabled {
                expected.push(if search_provider.is_some() {
                    ToolName::namespaced("web", "run").to_string()
                } else {
                    "web_search".to_string()
                });
            }
            let mut registered = plan.registered_names.clone();
            registered.sort();
            expected.sort();
            assert_eq!(
                registered, expected,
                "provider={search_provider:?}, mode={mode:?}"
            );
        }
    }
}

struct TestPlainExtensionTool(&'static str);

impl<'call> ToolExecutor<ExtensionToolCall<'call>> for TestPlainExtensionTool {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(self.0)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(FunctionTool {
            name: self.0.to_string(),
            description: "Test tool.".to_string(),
            strict: false,
            deferred: false,
            parameters: codex_tools::JsonSchema::default(),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, _call: ExtensionToolCall<'call>) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async {
            Ok(Box::new(codex_tools::JsonToolOutput::new(json!({}))) as Box<dyn ToolOutput>)
        })
    }
}

/// On Qwen Cloud slow thinking searches with Qwen's own search in place of OpenAI's
/// `web.run`; outside the thinking modes Qwen's search tool is not offered.
#[tokio::test]
async fn slow_thinking_on_qwen_searches_with_qwens_own_search() {
    let inputs = || ToolPlanInputs {
        extension_tool_executors: vec![
            Arc::new(TestNamespaceExtensionTool {
                namespace: "web",
                tool_name: "run",
            }),
            Arc::new(TestPlainExtensionTool("web_search")),
        ],
        ..ToolPlanInputs::default()
    };
    let on_qwen = |turn: &mut TurnContext| {
        let mut info = codex_model_provider_info::ModelProviderInfo::create_anthropic_provider();
        info.id = "qwen".to_string();
        info.wire_api = codex_model_provider_info::WireApi::ChatCompletions;
        turn.provider = create_model_provider(info, turn.auth_manager.clone());
    };
    let slow = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, false);
            on_qwen(turn);
        },
        inputs(),
    )
    .await;
    assert!(
        slow.registered_names
            .iter()
            .any(|name| name == "web_search"),
        "{:?}",
        slow.registered_names
    );
    assert!(!slow.registered_names.iter().any(|name| name == "webrun"));
    let full = probe_with(
        |turn| {
            set_feature(turn, Feature::FullToolSet, true);
            on_qwen(turn);
        },
        inputs(),
    )
    .await;
    assert!(
        !full
            .registered_names
            .iter()
            .any(|name| name == "web_search")
    );
}
