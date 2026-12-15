use pretty_assertions::assert_eq;

use super::*;

#[test]
fn a_task_reaches_the_huds_daemon_through_the_drivers_client() {
    let config = server_config(
        Path::new("/JT.app/codex/bin/cua-driver"),
        "/tmp/jt/cua.sock",
    );
    assert_eq!(
        (
            config.transport,
            config.disabled_tools,
            config.enabled,
            config.default_tools_approval_mode,
        ),
        (
            McpServerTransportConfig::Stdio {
                command: "/JT.app/codex/bin/cua-driver".to_string(),
                args: ["mcp", "--embedded", "--socket", "/tmp/jt/cua.sock"]
                    .map(str::to_string)
                    .to_vec(),
                env: Some(HashMap::from([
                    (
                        "CUA_DRIVER_RS_TELEMETRY_ENABLED".to_string(),
                        "false".to_string()
                    ),
                    (
                        "CUA_DRIVER_RS_UPDATE_CHECK".to_string(),
                        "false".to_string()
                    ),
                ])),
                env_vars: Vec::new(),
                cwd: None,
            },
            None,
            true,
            Some(AppToolApproval::Approve),
        )
    );
}

/// The tools of cua-driver 0.76.3 that act, or change what a task may do, in ways JT's rules do
/// not allow. A driver's new tool belongs here or in `TASK_TOOLS`.
#[test]
fn a_task_never_gets_a_tool_jt_has_not_allowed() {
    let offered: Vec<&str> = [
        "run_script",
        "agent_display",
        "browser_click",
        "browser_dialog",
        "browser_download",
        "browser_motion_policy",
        "browser_navigate",
        "browser_pointer",
        "browser_prepare",
        "browser_select",
        "browser_set_input_files",
        "browser_type",
        "check_for_update",
        "clipboard_write",
        "get_browser_state",
        "get_config",
        "get_recording_state",
        "install_extension",
        "install_ffmpeg",
        "kill_app",
        "page",
        "replay_trajectory",
        "set_agent_cursor_badge",
        "set_agent_cursor_enabled",
        "set_agent_cursor_motion",
        "set_agent_cursor_theme",
        "set_config",
        "start_recording",
        "stop_recording",
        "a_tool_of_a_later_driver",
    ]
    .into_iter()
    .filter(|tool| {
        server_config(Path::new("/cua-driver"), "/tmp/cua.sock")
            .enabled_tools
            .is_none_or(|tools| tools.iter().any(|enabled| enabled == tool))
    })
    .collect();
    assert_eq!(offered, Vec::<&str>::new());
}
