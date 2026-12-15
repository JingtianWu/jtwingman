use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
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

/// The MCP server the driver's tools are served from.
pub const SERVER_NAME: &str = "cua_driver";

/// Names the driver to run instead of the carried one, as in development.
const DRIVER_ENV: &str = "JT_CUA_DRIVER";
/// The driver JT carries, beside its executable.
const CARRIED_DRIVER: &str = "cua-driver";

/// The driver's tools a task gets: looking at apps and windows, launching and operating them, and
/// the driver's own sessions, guide and diagnostics. JT's gate knows each one, and a tool a newer
/// driver adds stays out of reach until it is listed here. Web pages are `browser_use`'s work.
const TASK_TOOLS: &[&str] = &[
    "list_apps",
    "list_windows",
    "get_window_state",
    "get_accessibility_tree",
    "get_desktop_state",
    "get_screen_size",
    "get_cursor_position",
    "zoom",
    "parse_visual_regions",
    "verify_state",
    "clipboard_read",
    "launch_app",
    "bring_to_front",
    "set_window_frame",
    "run_steps",
    "click",
    "double_click",
    "right_click",
    "drag",
    "scroll",
    "move_cursor",
    "type_text",
    "press_key",
    "hotkey",
    "set_value",
    "invoke_menu",
    "start_session",
    "get_session",
    "list_sessions",
    "end_session",
    "get_guide",
    "check_permissions",
    "health_report",
];

/// Installs the `cua_driver` MCP server for `computer_use` tasks.
pub fn install(builder: &mut ExtensionRegistryBuilder<Config>) {
    builder.mcp_server_contributor(Arc::new(CuaMcpContributor));
}

struct CuaMcpContributor;

impl McpServerContributor<Config> for CuaMcpContributor {
    fn id(&self) -> &'static str {
        "cua"
    }

    fn contribute<'a>(
        &'a self,
        context: McpServerContributionContext<'a, Config>,
    ) -> ExtensionFuture<'a, Vec<McpServerContribution>> {
        Box::pin(async move {
            // Only a `computer_use` task drives the desktop; no other thread starts a client.
            if context.session_source()
                != Some(&SessionSource::Internal(InternalSessionSource::ComputerUse))
            {
                return Vec::new();
            }
            // The daemon the attached JT.app runs; none while JT.app is closed.
            let Some(socket) = codex_core::desktop_driver::socket() else {
                return Vec::new();
            };
            let Some(driver) = location(context.config().codex_self_exe.as_deref()) else {
                return Vec::new();
            };
            vec![McpServerContribution::Set {
                name: SERVER_NAME.to_string(),
                config: Box::new(server_config(&driver, &socket)),
            }]
        })
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|value| !value.is_empty())
}

/// The driver: the one `JT_CUA_DRIVER` names, else the one carried beside `self_exe`; `None`
/// when JT has neither, and always off macOS.
fn location(self_exe: Option<&Path>) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(driver) = non_empty_env(DRIVER_ENV) {
        return Some(PathBuf::from(driver));
    }
    let carried = self_exe?.parent()?.join(CARRIED_DRIVER);
    carried.is_file().then_some(carried)
}

/// The driver's MCP client on the HUD's daemon, with its curated tools. Its `initialize`
/// instructions are not shown to the model (JT's core leaves them out). Approval is JT's
/// worker's: its checks and confirmations decide, so JT's gate approves the driver's tools
/// rather than asking about each action.
fn server_config(driver: &Path, socket: &str) -> McpServerConfig {
    McpServerConfig {
        transport: McpServerTransportConfig::Stdio {
            command: driver.display().to_string(),
            args: vec![
                "mcp".to_string(),
                "--embedded".to_string(),
                "--socket".to_string(),
                socket.to_string(),
            ],
            env: Some(HashMap::from([
                (
                    "CUA_DRIVER_RS_TELEMETRY_ENABLED".to_string(),
                    "false".to_string(),
                ),
                (
                    "CUA_DRIVER_RS_UPDATE_CHECK".to_string(),
                    "false".to_string(),
                ),
            ])),
            env_vars: Vec::new(),
            cwd: None,
        },
        environment_id: DEFAULT_MCP_SERVER_ENVIRONMENT_ID.to_string(),
        enabled: true,
        required: false,
        supports_parallel_tool_calls: false,
        omit_tools_from: None,
        disabled_reason: None,
        startup_timeout_sec: None,
        tool_timeout_sec: None,
        default_tools_approval_mode: Some(AppToolApproval::Approve),
        enabled_tools: Some(TASK_TOOLS.iter().map(ToString::to_string).collect()),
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
