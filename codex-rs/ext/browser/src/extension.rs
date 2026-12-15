use std::collections::HashMap;
use std::sync::Arc;

use codex_config::AppToolApproval;
use codex_config::DEFAULT_MCP_SERVER_ENVIRONMENT_ID;
use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;
use codex_core::config::Config;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpServerContribution;
use codex_extension_api::McpServerContributionContext;
use codex_extension_api::McpServerContributor;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;

use crate::location;
use crate::service;
use crate::service::Endpoint;

/// The MCP server the browser tool is served from.
pub const SERVER_NAME: &str = "browser";

/// Installs JT's browser: the `browser` MCP server, served by the data folder's browser service.
pub fn install(builder: &mut ExtensionRegistryBuilder<Config>) {
    builder.mcp_server_contributor(Arc::new(BrowserMcpContributor));
}

struct BrowserMcpContributor;

impl McpServerContributor<Config> for BrowserMcpContributor {
    fn id(&self) -> &'static str {
        "browser"
    }

    fn contribute<'a>(
        &'a self,
        context: McpServerContributionContext<'a, Config>,
    ) -> ExtensionFuture<'a, Vec<McpServerContribution>> {
        Box::pin(async move {
            let config = context.config();
            let Some(dir) = location::service_dir(config.codex_self_exe.as_deref()) else {
                return Vec::new();
            };
            // A browser_use task's own checks and confirmations decide what it does; any other
            // thread's browser calls go through JT's gate, which asks.
            let approval = (context.session_source()
                == Some(&SessionSource::Internal(InternalSessionSource::BrowserUse)))
            .then_some(AppToolApproval::Approve);
            match service::ensure(config.codex_home.as_path(), &dir, location::user_node()).await {
                Ok(Some(endpoint)) => vec![McpServerContribution::Set {
                    name: SERVER_NAME.to_string(),
                    config: Box::new(server_config(&endpoint, approval)),
                }],
                Ok(None) => Vec::new(),
                Err(err) => {
                    tracing::warn!("JT's browser is unavailable: {err}");
                    Vec::new()
                }
            }
        })
    }
}

/// The service's MCP endpoint on loopback, with the backend's token, and the approval its tools
/// get without asking.
fn server_config(endpoint: &Endpoint, approval: Option<AppToolApproval>) -> McpServerConfig {
    McpServerConfig {
        transport: McpServerTransportConfig::StreamableHttp {
            url: endpoint.mcp_url(),
            bearer_token_env_var: None,
            http_headers: Some(HashMap::from([(
                "Authorization".to_string(),
                format!("Bearer {}", endpoint.token),
            )])),
            env_http_headers: None,
            http_headers_helper: None,
        },
        environment_id: DEFAULT_MCP_SERVER_ENVIRONMENT_ID.to_string(),
        enabled: true,
        required: false,
        supports_parallel_tool_calls: false,
        omit_tools_from: None,
        disabled_reason: None,
        startup_timeout_sec: None,
        tool_timeout_sec: None,
        default_tools_approval_mode: approval,
        enabled_tools: None,
        disabled_tools: None,
        scopes: None,
        oauth: None,
        oauth_resource: None,
        tools: HashMap::new(),
    }
}

#[cfg(test)]
#[path = "extension_tests.rs"]
mod tests;
