use crate::client::ToolSpecBytes;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Instant;

use crate::function_tool::FunctionCallError;
use crate::mcp_tool_call::handle_mcp_tool_call;
use crate::original_image_detail::can_request_original_image_detail;
use crate::session::session::Session;
use crate::tools::authority::McpToolGrant;
use crate::tools::context::McpToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::flat_tool_name;
use crate::tools::lifecycle::notify_tool_start;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use crate::tools::registry::ToolTelemetryTags;
use crate::tools::thinking_modes::BROWSER_SERVER;
use crate::tools::thinking_modes::CUA_DRIVER_SERVER;
use crate::tools::thinking_modes::ThinkingMode;
use crate::tools::thinking_modes::WorkerProfile;
use crate::tools::worker_browser;
use crate::tools::worker_gate;
use codex_executor::ActionOutcome;
use codex_extension_api::McpToolContext;
use codex_mcp::ToolInfo;
use codex_tools::NamespaceTool;
use codex_tools::ToolName;
use codex_tools::ToolNamespace;
use codex_tools::ToolSearchInfo;
use codex_tools::ToolSearchSourceInfo;
use codex_tools::ToolSpec;
use codex_tools::agent_plugin_mcp_function_tool;
use codex_tools::mcp_function_tool;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_string::take_bytes_at_char_boundary;
use futures::future::BoxFuture;

const MAX_AGENT_PLUGIN_MCP_NAMESPACE_DESCRIPTION_BYTES: usize = 1_000;
const MAX_MCP_NAMESPACE_DESCRIPTION_BYTES: usize = 512 * 1024;

pub struct McpHandler {
    tool_info: ToolInfo,
    spec: Arc<ToolSpec>,
    code_mode_tool_definitions: OnceLock<Vec<codex_code_mode::ToolDefinition>>,
}

impl McpHandler {
    pub fn new(tool_info: ToolInfo) -> Result<Self, serde_json::Error> {
        Self::with_agent_plugin(tool_info, /*agent_plugin*/ false)
    }

    pub fn new_agent_plugin(tool_info: ToolInfo) -> Result<Self, serde_json::Error> {
        Self::with_agent_plugin(tool_info, /*agent_plugin*/ true)
    }

    fn with_agent_plugin(
        mut tool_info: ToolInfo,
        agent_plugin: bool,
    ) -> Result<Self, serde_json::Error> {
        // The desktop driver's `initialize` instructions are about its own protocol; a
        // `computer_use` task follows JT's instructions instead.
        if tool_info.server_name == CUA_DRIVER_SERVER {
            tool_info.namespace_description = None;
        }
        if agent_plugin {
            tool_info.namespace_description =
                tool_info
                    .namespace_description
                    .as_deref()
                    .map(|description| {
                        take_bytes_at_char_boundary(
                            description,
                            MAX_AGENT_PLUGIN_MCP_NAMESPACE_DESCRIPTION_BYTES,
                        )
                        .to_string()
                    });
        }
        let spec = Arc::new(create_tool_spec(&tool_info, agent_plugin)?);
        Ok(Self {
            tool_info,
            spec,
            code_mode_tool_definitions: OnceLock::new(),
        })
    }

    /// The tool's size in the request, as the brain adapter's `measure` counts it.
    pub(crate) fn model_spec_bytes(
        &self,
        measure: ToolSpecBytes,
    ) -> Result<usize, serde_json::Error> {
        measure(self.spec.as_ref())
    }
}

impl ToolExecutor<ToolInvocation> for McpHandler {
    fn shows_own_item(&self) -> bool {
        true
    }

    fn tool_name(&self) -> ToolName {
        self.tool_info.canonical_tool_name()
    }

    fn spec(&self) -> ToolSpec {
        self.spec.as_ref().clone()
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        // Correctly implemented MCP servers should tolerate parallel calls to
        // tools that advertise themselves as read-only.
        self.tool_info.supports_parallel_tool_calls
            || self
                .tool_info
                .tool
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.read_only_hint)
                .unwrap_or(false)
    }

    fn search_info(&self) -> Option<ToolSearchInfo> {
        let source_name = self
            .tool_info
            .connector_name
            .as_deref()
            .map(str::trim)
            .filter(|connector_name| !connector_name.is_empty())
            .unwrap_or_else(|| self.tool_info.server_name.trim());
        let source_info = (!source_name.is_empty()).then(|| ToolSearchSourceInfo {
            name: source_name.to_string(),
            description: self
                .tool_info
                .namespace_description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_string),
        });

        ToolSearchInfo::from_spec(
            build_mcp_search_text(&self.tool_info),
            self.spec(),
            source_info,
        )
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl McpHandler {
    async fn handle_call(
        &self,
        mut invocation: ToolInvocation,
    ) -> Result<Box<dyn crate::tools::context::ToolOutput>, FunctionCallError> {
        let server = self.tool_info.server_name.as_str();
        let tool = self.tool_info.tool.name.as_ref();
        let driver_call = server == CUA_DRIVER_SERVER
            && ThinkingMode::of(&invocation.turn)
                == Some(ThinkingMode::Worker(WorkerProfile::ComputerUse));
        let browser_call = server == BROWSER_SERVER
            && ThinkingMode::of(&invocation.turn)
                == Some(ThinkingMode::Worker(WorkerProfile::BrowserUse));
        // A background agent's action is in its task's journal before it is sent.
        let action = if driver_call || browser_call {
            worker_gate::JournaledAction::of(&invocation, server, tool).await
        } else {
            None
        };
        let (prepared_mcp_call, grant) =
            match self.check(&mut invocation, driver_call, browser_call).await {
                Ok(checked) => checked,
                Err(error) => {
                    // Refused before it was sent: it failed.
                    if let Some(action) = &action {
                        action.ended(ActionOutcome::Failed);
                    }
                    return Err(error);
                }
            };
        if let Some(action) = &action {
            // Not sent while paused, nor after a resume before a look: nothing was done.
            worker_gate::before_action(&invocation, server).await?;
            action.sending()?;
        }
        // A call to the driver JT.app runs can be cut off when JT.app goes.
        let jt_app_driver =
            driver_call && worker_gate::drives_through_jt_app(&invocation.turn.config);
        let mcp_tool = prepared_mcp_call.as_ref().map(|call| {
            McpToolContext::from_prepared_call(
                call,
                invocation
                    .turn
                    .config
                    .mcp_servers
                    .get()
                    .get(call.server_name()),
            )
        });
        notify_tool_start(&invocation, mcp_tool.as_ref()).await;

        let originating_item_id = invocation.originating_item_id().await;
        let ToolInvocation {
            session,
            step_context,
            call_id,
            payload,
            ..
        } = invocation;
        let payload = match payload {
            ToolPayload::Function { arguments } => arguments,
            _ => {
                return Err(FunctionCallError::RespondToModel(
                    "mcp handler received unsupported payload".to_string(),
                ));
            }
        };

        // Capture presentation policy from the same config snapshot used for execution.
        let truncation_policy = prepared_mcp_call
            .as_ref()
            .and_then(codex_mcp::PreparedMcpCall::output_token_limit)
            .map(TruncationPolicy::Tokens)
            .unwrap_or(step_context.settings.model_info.truncation_policy.into());
        let started = Instant::now();
        let mut result = handle_mcp_tool_call(
            Arc::clone(&session),
            &step_context,
            call_id.clone(),
            originating_item_id,
            &self.tool_info,
            prepared_mcp_call,
            grant,
            payload.clone(),
        )
        .await;
        if jt_app_driver {
            worker_gate::after_jt_app_driver_call(&session, tool, &payload, &mut result.result);
        }
        if let Some(action) = &action {
            let error = result
                .result
                .content
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            action.ended(worker_gate::action_outcome(
                server,
                result.result.is_error == Some(true),
                &error,
            ));
        }
        if browser_call {
            worker_browser::after_call(&session, &payload, &result.result).await;
        }
        if driver_call {
            worker_gate::after_driver_call(&session, tool, &payload, &mut result.result).await;
        }

        Ok(boxed_tool_output(McpToolOutput {
            result: result.result,
            wall_time: started.elapsed(),
            original_image_detail_supported: can_request_original_image_detail(
                &step_context.settings.model_info,
            ),
            truncation_policy,
        }))
    }

    /// JT's checks on a call before it runs: a background agent's own checks, then the call's
    /// approval.
    async fn check(
        &self,
        invocation: &mut ToolInvocation,
        driver_call: bool,
        browser_call: bool,
    ) -> Result<(Option<codex_mcp::PreparedMcpCall>, Option<McpToolGrant>), FunctionCallError> {
        // A `computer_use` task's driver calls pass JT's own checks first.
        if driver_call {
            worker_gate::before_driver_call(invocation, self.tool_info.tool.name.as_ref()).await?;
        }
        // A `browser_use` task's browser calls too.
        if browser_call {
            worker_browser::before_call(invocation).await?;
        }
        let prepared_mcp_call = invocation
            .session
            .prepare_mcp_call(
                &self.tool_info.server_name,
                self.tool_info.tool.name.as_ref(),
            )
            .await;
        let grant = match &prepared_mcp_call {
            Some(call) => {
                crate::tools::authority::authorize_mcp_tool_call(
                    invocation,
                    &self.tool_name(),
                    call,
                )
                .await?
            }
            None => None,
        };
        // Either JT's confirmation or MCP approval may have waited while JT.app closed.
        if driver_call
            && let worker_gate::Gate::Refuse(reason) = worker_gate::check_driver_reachable(
                worker_gate::drives_through_jt_app(&invocation.turn.config),
                crate::desktop_driver::socket().is_some(),
            )
        {
            return Err(FunctionCallError::RespondToModel(reason));
        }
        Ok((prepared_mcp_call, grant))
    }
}

impl CoreToolRuntime for McpHandler {
    fn immutable_spec(&self) -> Option<&Arc<ToolSpec>> {
        Some(&self.spec)
    }

    fn cached_code_mode_definitions(&self) -> Option<&[codex_code_mode::ToolDefinition]> {
        Some(
            self.code_mode_tool_definitions
                .get_or_init(|| {
                    let mut definitions = codex_tools::collect_code_mode_tool_definitions(
                        std::iter::once(self.spec.as_ref()),
                    );
                    for definition in &mut definitions {
                        definition.input_schema = None;
                        definition.output_schema = None;
                    }
                    definitions
                })
                .as_slice(),
        )
    }

    fn wait_until_ready<'a>(&'a self, session: &'a Arc<Session>) -> Option<BoxFuture<'a, ()>> {
        Some(Box::pin(async move {
            session
                .wait_for_mcp_server(&self.tool_info.server_name)
                .await;
        }))
    }

    fn mcp_server_name(&self) -> Option<&str> {
        Some(&self.tool_info.server_name)
    }

    fn on_tool_result_accepted(&self, invocation: &ToolInvocation, result: &dyn ToolOutput) {
        // Direct calls also record sources, before the Code Mode-only evidence path below.
        if let Some(recorder) = invocation.session.services.executed_tool_calls.as_ref()
            && let Some(sources) = result.tool_result_sources()
        {
            recorder.record_tool_result_sources(&invocation.source, &invocation.call_id, sources);
        }
    }

    fn telemetry_tags(&self, _invocation: &ToolInvocation) -> ToolTelemetryTags {
        let mut tags = vec![("mcp_server", self.tool_info.server_name.clone())];
        if let Some(origin) = &self.tool_info.server_origin {
            tags.push(("mcp_server_origin", origin.clone()));
        }
        tags
    }
}

fn create_tool_spec(
    tool_info: &ToolInfo,
    agent_plugin: bool,
) -> Result<ToolSpec, serde_json::Error> {
    let tool_name = tool_info.canonical_tool_name();
    let tool = if agent_plugin {
        agent_plugin_mcp_function_tool(&tool_name, &tool_info.tool)?
    } else {
        mcp_function_tool(&tool_name, &tool_info.tool)?
    };
    let description = tool_info
        .namespace_description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tool_info
                .connector_name
                .as_deref()
                .map(str::trim)
                .filter(|connector_name| !connector_name.is_empty())
                .map(|connector_name| format!("Tools for working with {connector_name}."))
        })
        .unwrap_or_default();

    Ok(ToolSpec::Namespace(ToolNamespace {
        name: tool_info.callable_namespace.clone(),
        description: take_bytes_at_char_boundary(&description, MAX_MCP_NAMESPACE_DESCRIPTION_BYTES)
            .to_string(),
        tools: vec![NamespaceTool::Function(tool)],
    }))
}

fn build_mcp_search_text(info: &ToolInfo) -> String {
    let tool_name = info.canonical_tool_name();
    let mut schema_properties = info
        .tool
        .input_schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .map(|map| map.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    schema_properties.sort();
    let mut parts = vec![
        flat_tool_name(&tool_name).into_owned(),
        info.callable_name.clone(),
        info.tool.name.to_string(),
        info.server_name.clone(),
    ];
    if let Some(title) = info.tool.title.as_deref().map(str::trim)
        && !title.is_empty()
    {
        parts.push(title.to_string());
    }
    if let Some(description) = info.tool.description.as_deref().map(str::trim)
        && !description.is_empty()
    {
        parts.push(description.to_string());
    }
    if let Some(connector_name) = info.connector_name.as_deref().map(str::trim)
        && !connector_name.is_empty()
    {
        parts.push(connector_name.to_string());
    }
    if let Some(namespace_description) = info.namespace_description.as_deref().map(str::trim)
        && !namespace_description.is_empty()
    {
        parts.push(namespace_description.to_string());
    }
    parts.extend(
        info.plugin_display_names
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|display_name| !display_name.is_empty())
            .map(str::to_string),
    );
    parts.extend(schema_properties);
    parts.join(" ")
}

#[cfg(test)]
#[path = "mcp_search_tests.rs"]
mod search_tests;

#[cfg(test)]
mod tests {
    use super::*;

    use pretty_assertions::assert_eq;

    #[test]
    fn mcp_code_mode_definitions_are_cached_lazily() {
        let handler = McpHandler::new(tool_info("filesystem", "mcp__filesystem", "read_file"))
            .expect("MCP tool spec should build");

        assert!(handler.code_mode_tool_definitions.get().is_none());
        assert!(Arc::ptr_eq(
            handler
                .immutable_spec()
                .expect("MCP spec should be immutable"),
            &handler.spec,
        ));

        let first = handler
            .cached_code_mode_definitions()
            .expect("MCP definitions should be cached");
        assert_eq!(first.len(), 1);
        assert!(first[0].input_schema.is_none());
        assert!(first[0].output_schema.is_none());

        let second = handler
            .cached_code_mode_definitions()
            .expect("MCP definitions should be cached");
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn mcp_read_only_hint_supports_parallel_calls_without_server_opt_in() {
        let mut read_only_info = tool_info("foo", "mcp__foo__", "read");
        read_only_info.tool.annotations = Some(rmcp::model::ToolAnnotations::new().read_only(true));

        assert!(
            McpHandler::new(read_only_info)
                .expect("MCP tool spec should build")
                .supports_parallel_tool_calls()
        );
    }

    #[test]
    fn mcp_parallel_calls_require_read_only_hint_or_server_opt_in() {
        let missing_hint_info = tool_info("foo", "mcp__foo__", "unannotated");
        assert!(
            !McpHandler::new(missing_hint_info)
                .expect("MCP tool spec should build")
                .supports_parallel_tool_calls()
        );

        let mut writable_info = tool_info("foo", "mcp__foo__", "write");
        writable_info.tool.annotations = Some(rmcp::model::ToolAnnotations::new().read_only(false));
        assert!(
            !McpHandler::new(writable_info)
                .expect("MCP tool spec should build")
                .supports_parallel_tool_calls()
        );

        let mut server_opt_in_info = tool_info("foo", "mcp__foo__", "server_opt_in");
        server_opt_in_info.supports_parallel_tool_calls = true;
        assert!(
            McpHandler::new(server_opt_in_info)
                .expect("MCP tool spec should build")
                .supports_parallel_tool_calls()
        );
    }

    fn tool_info(server_name: &str, callable_namespace: &str, tool_name: &str) -> ToolInfo {
        ToolInfo {
            server_name: server_name.to_string(),
            supports_parallel_tool_calls: false,
            server_origin: None,
            callable_name: tool_name.to_string(),
            callable_namespace: callable_namespace.to_string(),
            namespace_description: None,
            tool: rmcp::model::Tool::new_with_raw(
                tool_name.to_string(),
                None,
                Arc::new(rmcp::model::object(serde_json::json!({
                    "type": "object",
                }))),
            ),
            openai_file_input_optional_fields: Default::default(),
            connector_id: None,
            connector_name: None,
            plugin_display_names: Vec::new(),
        }
    }
}
