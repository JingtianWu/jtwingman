//! The backend as JT's background agent: what it does when launchd, not the HUD, starts it.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use app_test_support::create_final_assistant_message_sse_response;
use codex_app_server::app_server_control_socket_path;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::UserInput as V2UserInput;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::io::Lines;
use tokio::process::Child;
use tokio::process::ChildStdin;
use tokio::process::ChildStdout;
use tokio::process::Command;
use tokio::time::Instant;
use tokio::time::sleep;
use tokio::time::timeout;
use wiremock::Mock;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::method;
use wiremock::matchers::path_regex;

const TIMEOUT: Duration = Duration::from_secs(30);
/// The agent plist's label, which launchd passes to its job as `XPC_SERVICE_NAME`.
const LAUNCH_AGENT_LABEL: &str = "com.jtwingman.jt.backend";
/// The plist's `ExitTimeOut` less a margin: launchd kills the backend at `ExitTimeOut`.
const LAUNCH_AGENT_STOP_WITHIN: Duration = Duration::from_secs(15);
const MODEL: &str = "gpt-5.6-terra";

/// The data folder and the home folder of a backend launchd would start, under `/tmp`: a socket
/// path must stay within 104 bytes on macOS, and the per-user temporary folder is long.
struct Folders {
    data: TempDir,
    home: TempDir,
}

impl Folders {
    fn new(server_uri: &str) -> Result<Self> {
        let folders = Self {
            data: TempDir::new_in("/tmp")?,
            home: TempDir::new_in("/tmp")?,
        };
        std::fs::write(
            folders.data.path().join("config.toml"),
            format!(
                r#"
model = "{MODEL}"
approval_policy = "never"
sandbox_mode = "read-only"

model_provider = "mock_provider"

[model_providers.mock_provider]
name = "Mock provider for test"
base_url = "{server_uri}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
"#
            ),
        )?;
        Ok(folders)
    }

    fn log(&self) -> std::path::PathBuf {
        self.data.path().join("log").join("backend.err.log")
    }
}

fn command(data: &Path, args: &[&str]) -> Result<Command> {
    let program = codex_utils_cargo_bin::cargo_bin("codex-app-server")
        .context("should find the app-server binary")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env("CODEX_HOME", data)
        .env(
            "CODEX_APP_SERVER_SYSTEM_REQUIREMENTS_PATH",
            data.join("requirements.toml"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

/// A backend started as launchd starts the agent: the job's label in `XPC_SERVICE_NAME`, the
/// root as its working folder and no terminal for its stderr. Returned once its socket answers.
async fn start_backend_as_launchd(folders: &Folders) -> Result<Child> {
    let backend = command(folders.data.path(), &["--listen", "unix://"])?
        .current_dir("/")
        .env("HOME", folders.home.path())
        .env("XPC_SERVICE_NAME", LAUNCH_AGENT_LABEL)
        .env("RUST_LOG", "info")
        .stderr(Stdio::null())
        .spawn()?;
    let socket_path = app_server_control_socket_path(folders.data.path())?;
    timeout(TIMEOUT, async {
        while std::os::unix::net::UnixStream::connect(socket_path.as_path()).is_err() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("the backend's socket never answered")?;
    Ok(backend)
}

struct Relay {
    _process: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl Relay {
    async fn attach(data: &Path) -> Result<Self> {
        let mut process = command(data, &["attach"])?
            .env("RUST_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = process.stdin.take().context("the relay's stdin")?;
        let stdout = process.stdout.take().context("the relay's stdout")?;
        let mut relay = Self {
            _process: process,
            stdin,
            stdout: BufReader::new(stdout).lines(),
        };
        relay
            .request(
                /*id*/ 1,
                "initialize",
                json!({ "clientInfo": { "name": "launch-agent-test", "version": "0.1.0" } }),
            )
            .await?;
        relay.send(json!({ "method": "initialized" })).await?;
        Ok(relay)
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        self.stdin
            .write_all(format!("{message}\n").as_bytes())
            .await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// The result of request `id`; notifications are passed over.
    async fn request(&mut self, id: i64, method: &str, params: Value) -> Result<Value> {
        self.send(json!({ "id": id, "method": method, "params": params }))
            .await?;
        timeout(TIMEOUT, async {
            loop {
                let line = self
                    .stdout
                    .next_line()
                    .await?
                    .context("the relay closed stdout")?;
                let mut message: Value = serde_json::from_str(&line)?;
                if message.get("id") == Some(&json!(id)) {
                    if let Some(error) = message.get("error") {
                        bail!("{method} failed: {error}");
                    }
                    return Ok(message["result"].take());
                }
            }
        })
        .await
        .with_context(|| format!("no answer to {method}"))?
    }

    async fn start_thread(&mut self, id: i64) -> Result<ThreadStartResponse> {
        let result = self
            .request(
                id,
                "thread/start",
                serde_json::to_value(ThreadStartParams {
                    model: Some(MODEL.to_string()),
                    ..Default::default()
                })?,
            )
            .await?;
        Ok(serde_json::from_value(result)?)
    }
}

/// The log's text without the terminal colours the log lines carry.
fn log_text(path: &Path) -> Result<String> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("the backend wrote no log at {}", path.display()))?;
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        text.push(ch);
    }
    Ok(text)
}

async fn wait_for_turn_request(server: &wiremock::MockServer) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let requests = server
            .received_requests()
            .await
            .context("failed to read mock server requests")?;
        if requests.iter().any(|request| {
            request.method == "POST"
                && request.url.path().ends_with("/responses")
                && request
                    .body_json::<Value>()
                    .is_ok_and(|body| body["model"] == MODEL)
        }) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("the turn never asked the model");
        }
        sleep(Duration::from_millis(10)).await;
    }
}

fn send_sigterm(process: &Child) -> Result<()> {
    let pid = process.id().context("the backend has no pid")?;
    let status = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .context("failed to invoke kill")?;
    if !status.success() {
        bail!("kill -TERM exited with {status}");
    }
    Ok(())
}

#[tokio::test]
async fn started_by_launchd_the_backend_works_in_the_home_folder_and_logs_in_the_data_folder()
-> Result<()> {
    let server = responses::start_mock_server().await;
    let folders = Folders::new(&server.uri())?;
    let _backend = start_backend_as_launchd(&folders).await?;
    let mut relay = Relay::attach(folders.data.path()).await?;

    let thread = relay.start_thread(/*id*/ 2).await?;
    assert_eq!(
        thread.cwd.as_path(),
        std::fs::canonicalize(folders.home.path())?.as_path()
    );
    assert!(
        !log_text(&folders.log())?.trim().is_empty(),
        "the backend's log is empty"
    );
    Ok(())
}

#[tokio::test]
async fn a_stop_from_launchd_ends_running_work_and_shuts_down_gracefully_before_the_exit_timeout()
-> Result<()> {
    let server = responses::start_mock_server().await;
    // The turn's answer comes long after launchd would have killed the backend.
    Mock::given(method("POST"))
        .and(path_regex(".*/responses$"))
        .and(body_partial_json(json!({ "model": MODEL })))
        .respond_with(
            responses::sse_response(create_final_assistant_message_sse_response("Done")?)
                .set_delay(Duration::from_secs(30)),
        )
        .mount(&server)
        .await;
    let folders = Folders::new(&server.uri())?;
    let mut backend = start_backend_as_launchd(&folders).await?;
    let mut relay = Relay::attach(folders.data.path()).await?;
    let thread = relay.start_thread(/*id*/ 2).await?;
    relay
        .request(
            /*id*/ 3,
            "turn/start",
            serde_json::to_value(TurnStartParams {
                thread_id: thread.thread.id,
                client_user_message_id: None,
                input: vec![V2UserInput::Text {
                    text: "Hello".to_string(),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            })?,
        )
        .await?;
    wait_for_turn_request(&server).await?;

    send_sigterm(&backend)?;
    let status = timeout(LAUNCH_AGENT_STOP_WITHIN, backend.wait())
        .await
        .context("the backend was still running when launchd would kill it")??;
    assert!(status.success(), "the backend exited with {status}");
    // The graceful path, which writes the usage still queued, not the forced one.
    let log = log_text(&folders.log())?;
    assert!(
        log.contains("processor task exited") && log.contains("shutdown_forced=false"),
        "no graceful shutdown in the log:\n{log}"
    );
    Ok(())
}
