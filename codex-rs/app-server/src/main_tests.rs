use super::AppServerArgs;
use super::is_launch_agent_job;
use clap::Parser;
use pretty_assertions::assert_eq;
use toml::Value as TomlValue;

#[test]
fn app_server_accepts_cli_config_overrides() {
    let args = AppServerArgs::try_parse_from([
        "codex-app-server",
        "-c",
        "model=\"gpt-5-codex\"",
        "--config",
        "sandbox_mode=\"read-only\"",
        "--listen",
        "stdio://",
    ])
    .expect("parse app-server args");

    let parsed_overrides = args
        .config_overrides
        .parse_overrides()
        .expect("parse config overrides");

    assert_eq!(
        parsed_overrides,
        vec![
            (
                "model".to_string(),
                TomlValue::String("gpt-5-codex".to_string()),
            ),
            (
                "sandbox_mode".to_string(),
                TomlValue::String("read-only".to_string()),
            ),
        ]
    );
}

#[test]
fn only_jts_background_agent_counts_as_started_by_launchd() {
    assert!(is_launch_agent_job(Some("com.jtwingman.jt.backend")));
    // Started from a terminal, or by JT.app in development, the backend keeps its stderr and
    // working folder.
    for other in [
        None,
        Some("0"),
        Some("application.com.apple.Terminal.12345.67890"),
        Some("com.jtwingman.jt"),
    ] {
        assert!(!is_launch_agent_job(other), "{other:?}");
    }
}
