//! `codex-app-server attach`: a client's JSON-RPC lines relayed to the backend already running
//! on the data folder's control socket.

use std::path::Path;
use std::process::ExitStatus;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use codex_app_server::app_server_control_socket_path;
use codex_app_server_protocol::JSONRPCResponse;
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
use tokio::time::sleep;
use tokio::time::timeout;

const TIMEOUT: Duration = Duration::from_secs(30);

/// A data folder under `/tmp`: a socket path must stay within 104 bytes on macOS, and the
/// per-user temporary folder is long.
fn data_folder() -> Result<TempDir> {
    Ok(TempDir::new_in("/tmp")?)
}

fn command(codex_home: &Path, args: &[&str]) -> Result<Command> {
    let program = codex_utils_cargo_bin::cargo_bin("codex-app-server")
        .context("should find the app-server binary")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(codex_home)
        .env("CODEX_HOME", codex_home)
        .env("RUST_LOG", "warn")
        .env(
            "CODEX_APP_SERVER_SYSTEM_REQUIREMENTS_PATH",
            codex_home.join("requirements.toml"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    Ok(command)
}

/// A backend on the data folder's control socket, once the socket answers.
async fn start_backend(codex_home: &Path) -> Result<Child> {
    let backend = command(codex_home, &["--listen", "unix://"])?.spawn()?;
    let socket_path = app_server_control_socket_path(codex_home)?;
    timeout(TIMEOUT, async {
        while std::os::unix::net::UnixStream::connect(socket_path.as_path()).is_err() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("the backend's socket never answered")?;
    Ok(backend)
}

async fn exit_status(process: &mut Child) -> Result<ExitStatus> {
    Ok(timeout(TIMEOUT, process.wait())
        .await
        .context("the process did not exit")??)
}

struct Relay {
    process: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl Relay {
    fn start(codex_home: &Path) -> Result<Self> {
        let mut process = command(codex_home, &["attach"])?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = process.stdin.take().context("the relay's stdin")?;
        let stdout = process.stdout.take().context("the relay's stdout")?;
        Ok(Self {
            process,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout).lines(),
        })
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin is closed")?;
        stdin.write_all(format!("{message}\n").as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// The response to request `id`, each line one JSON-RPC message; notifications are passed
    /// over.
    async fn response(&mut self, id: i64) -> Result<JSONRPCResponse> {
        timeout(TIMEOUT, async {
            loop {
                let line = self
                    .stdout
                    .next_line()
                    .await?
                    .context("the relay closed stdout")?;
                let message: Value = serde_json::from_str(&line)?;
                if message.get("id") == Some(&json!(id)) && message.get("result").is_some() {
                    return Ok(serde_json::from_value(message)?);
                }
            }
        })
        .await
        .context("no response")?
    }

    async fn initialize(&mut self, name: &str) -> Result<JSONRPCResponse> {
        self.send(json!({
            "id": 1,
            "method": "initialize",
            "params": { "clientInfo": { "name": name, "version": "0.1.0" } },
        }))
        .await?;
        let response = self.response(/*id*/ 1).await?;
        self.send(json!({ "method": "initialized" })).await?;
        Ok(response)
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }
}

#[tokio::test]
async fn two_clients_attach_to_one_backend_at_once() -> Result<()> {
    let codex_home = data_folder()?;
    let _backend = start_backend(codex_home.path()).await?;
    let mut first = Relay::start(codex_home.path())?;
    let mut second = Relay::start(codex_home.path())?;

    // Both ask before either reads its answer.
    for (relay, name) in [(&mut first, "first"), (&mut second, "second")] {
        relay
            .send(json!({
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": name, "version": "0.1.0" } },
            }))
            .await?;
    }
    let first_home = first.response(/*id*/ 1).await?.result["codexHome"].clone();
    let second_home = second.response(/*id*/ 1).await?.result["codexHome"].clone();
    assert_eq!(first_home, second_home);
    assert!(first_home.is_string());

    for relay in [&mut first, &mut second] {
        relay.send(json!({ "method": "initialized" })).await?;
        relay
            .send(json!({ "id": 2, "method": "delegation/list", "params": {} }))
            .await?;
    }
    for relay in [&mut first, &mut second] {
        assert_eq!(
            relay.response(/*id*/ 2).await?.result,
            json!({ "data": [], "nextCursor": null })
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_relay_ends_with_its_client_and_the_backend_keeps_serving() -> Result<()> {
    let codex_home = data_folder()?;
    let mut backend = start_backend(codex_home.path()).await?;
    let mut leaving = Relay::start(codex_home.path())?;
    leaving.initialize("leaving").await?;

    leaving.close_stdin();
    assert!(exit_status(&mut leaving.process).await?.success());

    assert!(backend.try_wait()?.is_none(), "the backend stopped");
    let mut next = Relay::start(codex_home.path())?;
    next.initialize("next").await?;
    Ok(())
}

#[tokio::test]
async fn the_relay_ends_when_the_backend_goes() -> Result<()> {
    let codex_home = data_folder()?;
    let mut backend = start_backend(codex_home.path()).await?;
    let mut relay = Relay::start(codex_home.path())?;
    relay.initialize("client").await?;

    backend.kill().await?;
    // The relay ends although its client's stdin stays open.
    exit_status(&mut relay.process).await?;
    Ok(())
}

#[tokio::test]
async fn attaching_with_no_backend_fails() -> Result<()> {
    let codex_home = data_folder()?;
    let mut relay = Relay::start(codex_home.path())?;
    assert!(!exit_status(&mut relay.process).await?.success());
    Ok(())
}

#[tokio::test]
async fn a_second_backend_on_the_same_data_folder_is_refused() -> Result<()> {
    let codex_home = data_folder()?;
    let mut first = start_backend(codex_home.path()).await?;

    let mut second = command(codex_home.path(), &["--listen", "unix://"])?.spawn()?;
    assert!(!exit_status(&mut second).await?.success());

    assert!(first.try_wait()?.is_none(), "the first backend stopped");
    let mut relay = Relay::start(codex_home.path())?;
    relay.initialize("client").await?;
    Ok(())
}

/// The mode settings a backend on `codex_home` reports, and those a new conversation gets without
/// naming any.
async fn configured_mode(codex_home: &Path) -> Result<(Value, Value)> {
    let mut backend = start_backend(codex_home).await?;
    let mut relay = Relay::start(codex_home)?;
    relay.initialize("modes").await?;
    relay
        .send(json!({ "id": 2, "method": "config/read", "params": {} }))
        .await?;
    let config = relay.response(/*id*/ 2).await?.result["config"].clone();
    relay
        .send(json!({ "id": 3, "method": "thread/start", "params": {} }))
        .await?;
    let thread = relay.response(/*id*/ 3).await?.result;
    // Ended before the folder's next backend starts.
    backend.kill().await?;
    Ok((
        json!([
            config["approval_policy"],
            config["approvals_reviewer"],
            config["sandbox_mode"],
            config["default_permissions"],
        ]),
        json!([
            thread["approvalPolicy"],
            thread["approvalsReviewer"],
            thread["sandbox"]["type"],
        ]),
    ))
}

/// Someone who never chose a mode gets Guarded in a new data folder, and keeps it once there are
/// conversations. A folder that had conversations before is left as it was, unset, which the page
/// takes as Full Access; a saved choice stands.
#[tokio::test]
async fn only_a_new_data_folder_is_given_guarded() -> Result<()> {
    let guarded = json!(["on-request", "user", null, ":workspace"]);
    let unset = json!([null, null, null, null]);
    let keep_a_conversation = |folder: &Path| -> Result<()> {
        let day = folder.join("sessions/2026/01/02");
        std::fs::create_dir_all(&day)?;
        Ok(std::fs::write(day.join("rollout-old.jsonl"), "")?)
    };

    let new = data_folder()?;
    // Another setting is no choice of a mode, and stays.
    std::fs::write(new.path().join("config.toml"), "model = \"gpt-6-sol\"\n")?;
    assert_eq!(
        configured_mode(new.path()).await?,
        (
            guarded.clone(),
            json!(["on-request", "user", "workspaceWrite"])
        )
    );
    assert!(std::fs::read_to_string(new.path().join("config.toml"))?.contains("gpt-6-sol"));
    keep_a_conversation(new.path())?;
    assert_eq!(configured_mode(new.path()).await?.0, guarded);

    let used = data_folder()?;
    keep_a_conversation(used.path())?;
    assert_eq!(configured_mode(used.path()).await?.0, unset);

    let chosen = data_folder()?;
    std::fs::write(
        chosen.path().join("config.toml"),
        "sandbox_mode = \"read-only\"\n",
    )?;
    assert_eq!(
        configured_mode(chosen.path()).await?.0,
        json!([null, null, "read-only", null])
    );
    Ok(())
}
