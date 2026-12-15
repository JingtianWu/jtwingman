#![recursion_limit = "256"]

use anyhow::Context;
use clap::Parser;
use codex_app_server::AppServerRuntimeOptions;
use codex_app_server::AppServerTransport;
use codex_app_server::AppServerWebsocketAuthArgs;
use codex_app_server::app_server_control_socket_path;
use codex_app_server::run_main_with_transport_options;
use codex_app_server::set_build_id;
use codex_app_server::stamped_build_id;
use codex_app_server::version_text;
use codex_arg0::Arg0DispatchPaths;
use codex_arg0::arg0_dispatch_or_else;
use codex_config::LoaderOverrides;
use codex_core::config::find_codex_home;
use codex_protocol::protocol::SessionSource;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_cli::CliConfigOverrides;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

mod attach;

// Debug-only test hook: lets integration tests point the server at a temporary
// system requirements file without writing to /etc.
const SYSTEM_REQUIREMENTS_PATH_ENV_VAR: &str = "CODEX_APP_SERVER_SYSTEM_REQUIREMENTS_PATH";
const DISABLE_MANAGED_CONFIG_ENV_VAR: &str = "CODEX_APP_SERVER_DISABLE_MANAGED_CONFIG";

/// The background agent JT.app registers to run the backend; launchd gives the job's process
/// this label as `XPC_SERVICE_NAME`.
const LAUNCH_AGENT_LABEL: &str = "com.jtwingman.jt.backend";
/// The agent plist's `ExitTimeOut`: launchd kills the backend this long after its SIGTERM.
const LAUNCH_AGENT_EXIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Kept back from launchd's deadline, so the backend has exited before it.
const LAUNCH_AGENT_EXIT_MARGIN: Duration = Duration::from_secs(5);
/// Kept for the shutdown after the drain: closing connections and conversations, and writing
/// the usage still queued.
const LAUNCH_AGENT_SHUTDOWN_RESERVE: Duration = Duration::from_secs(10);
/// How long a stop from launchd waits for running turns before ending them.
const LAUNCH_AGENT_SHUTDOWN_DRAIN_TIMEOUT: Duration = LAUNCH_AGENT_EXIT_TIMEOUT
    .saturating_sub(LAUNCH_AGENT_EXIT_MARGIN)
    .saturating_sub(LAUNCH_AGENT_SHUTDOWN_RESERVE);
/// The backend's log in the data folder's `log` folder when launchd runs it.
const LAUNCH_AGENT_LOG_FILE: &str = "backend.err.log";
/// The build identifier the packaging script stamps into this executable; development builds
/// have none. Read here rather than in the library, so a new stamp rebuilds only the binary.
const BUILD_ID_STAMP: Option<&str> = option_env!("JT_BUILD_ID");
/// `--version`'s text, which names the same build as `initialize`.
static VERSION: LazyLock<String> =
    LazyLock::new(|| version_text(env!("CARGO_PKG_VERSION"), stamped_build_id(BUILD_ID_STAMP)));

#[derive(Debug, Parser)]
#[command(version = VERSION.as_str(), args_conflicts_with_subcommands = true)]
struct AppServerArgs {
    /// Omit to run the backend.
    #[command(subcommand)]
    command: Option<AppServerCommand>,

    #[command(flatten)]
    config_overrides: CliConfigOverrides,

    /// Transport endpoint URL. Supported values: `stdio://` (default),
    /// `unix://`, `unix://PATH`, `ws://IP:PORT`.
    #[arg(
        long = "listen",
        value_name = "URL",
        default_value = AppServerTransport::DEFAULT_LISTEN_URL
    )]
    listen: AppServerTransport,

    /// Session source used to derive product restrictions and metadata.
    #[arg(
        long = "session-source",
        value_name = "SOURCE",
        default_value = "hud",
        value_parser = SessionSource::from_startup_arg
    )]
    session_source: SessionSource,

    #[command(flatten)]
    auth: AppServerWebsocketAuthArgs,

    /// Fail if config.toml contains unknown configuration fields.
    #[arg(long = "strict-config", default_value_t = false)]
    strict_config: bool,
}

#[derive(Debug, clap::Subcommand)]
enum AppServerCommand {
    /// Relay JSON-RPC lines on stdin and stdout to the backend already running on the data
    /// folder's control socket (`--listen unix://`), as one connection that ends with stdin.
    Attach(AttachArgs),
}

#[derive(Debug, clap::Args)]
struct AttachArgs {
    /// The control socket to attach to; the data folder's when omitted.
    #[arg(long = "socket", value_name = "SOCKET_PATH", value_parser = parse_socket_path)]
    socket_path: Option<AbsolutePathBuf>,
}

fn main() -> anyhow::Result<()> {
    set_build_id(BUILD_ID_STAMP);
    arg0_dispatch_or_else(move |arg0_paths: Arg0DispatchPaths| async move {
        let AppServerArgs {
            command,
            config_overrides,
            listen,
            session_source,
            auth,
            strict_config,
        } = AppServerArgs::parse();
        if let Some(AppServerCommand::Attach(AttachArgs { socket_path })) = command {
            let socket_path = match socket_path {
                Some(socket_path) => socket_path,
                None => app_server_control_socket_path(find_codex_home()?.as_path())?,
            };
            return attach::run(socket_path).await;
        }
        // Not before the arg0 dispatch: the helpers the backend runs as itself inherit its
        // environment and work in the folder they were started in.
        let launched_by_launchd =
            is_launch_agent_job(std::env::var("XPC_SERVICE_NAME").ok().as_deref());
        if launched_by_launchd {
            start_as_launch_agent()?;
        }
        let loader_overrides = if disable_managed_config_from_debug_env() {
            LoaderOverrides::without_managed_config_for_tests()
        } else {
            system_requirements_path_from_debug_env()
                .map(LoaderOverrides::with_system_requirements_path_for_tests)
                .unwrap_or_default()
        };
        let transport = listen;
        let auth = auth.try_into_settings()?;
        let runtime_options = AppServerRuntimeOptions {
            shutdown_drain_timeout: launched_by_launchd
                .then_some(LAUNCH_AGENT_SHUTDOWN_DRAIN_TIMEOUT),
            ..Default::default()
        };

        run_main_with_transport_options(
            arg0_paths,
            config_overrides,
            loader_overrides,
            strict_config,
            transport,
            session_source,
            auth,
            runtime_options,
        )
        .await?;
        Ok(())
    })
}

/// Whether this process is the job of JT's background agent.
fn is_launch_agent_job(xpc_service_name: Option<&str>) -> bool {
    xpc_service_name.map(str::trim) == Some(LAUNCH_AGENT_LABEL)
}

/// What launchd cannot set from a plist inside JT.app, which cannot name the user's folders:
/// JT works in the home folder, as when the HUD starts it, and its stderr goes to a log in the
/// data folder rather than nowhere.
fn start_as_launch_agent() -> anyhow::Result<()> {
    let home = std::env::home_dir().context("the home folder is unknown")?;
    std::env::set_current_dir(&home)
        .with_context(|| format!("could not work in {}", home.display()))?;
    let log_dir = find_codex_home()?.join("log");
    std::fs::create_dir_all(&log_dir)
        .with_context(|| format!("could not create {}", log_dir.display()))?;
    let log_path = log_dir.join(LAUNCH_AGENT_LOG_FILE);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("could not open {}", log_path.display()))?;
    redirect_stderr(&log).with_context(|| format!("could not log to {}", log_path.display()))
}

#[cfg(unix)]
fn redirect_stderr(log: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    // SAFETY: both descriptors are open for the duration of the call; dup2 replaces stderr
    // with a copy of the log's descriptor, which outlives `log`.
    if unsafe { libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
fn redirect_stderr(_log: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

fn parse_socket_path(raw: &str) -> Result<AbsolutePathBuf, String> {
    AbsolutePathBuf::relative_to_current_dir(raw)
        .map_err(|err| format!("failed to resolve socket path `{raw}`: {err}"))
}

fn disable_managed_config_from_debug_env() -> bool {
    #[cfg(debug_assertions)]
    {
        if let Ok(value) = std::env::var(DISABLE_MANAGED_CONFIG_ENV_VAR) {
            return matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "YES");
        }
    }

    false
}

fn system_requirements_path_from_debug_env() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        if let Ok(value) = std::env::var(SYSTEM_REQUIREMENTS_PATH_ENV_VAR) {
            return if value.is_empty() {
                None
            } else {
                Some(PathBuf::from(value))
            };
        }
    }

    None
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
