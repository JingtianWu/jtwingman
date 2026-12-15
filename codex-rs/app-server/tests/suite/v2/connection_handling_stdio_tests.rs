//! Stdio shutdown: SIGTERM runs connection cleanup, and a stalled cleanup is
//! bounded by the shutdown watchdog.

use anyhow::Context;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_command_execution_sse_response;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_mock_responses_server_sequence_unchecked;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::LocalClientRequest as ClientRequest;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::SandboxPolicy;
use codex_app_server_protocol::TurnStartResponse;
use codex_app_server_protocol::UserInput as V2UserInput;
use codex_features::Feature;
use codex_utils_cargo_bin::cargo_bin;
use core_test_support::skip_if_no_network;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::process::Command;
use std::process::Stdio;
use std::time::Instant;
use tempfile::TempDir;
use test_case::test_case;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::time::Duration;
use tokio::time::sleep;
use tokio::time::timeout;

#[tokio::test]
async fn stdio_sigterm_exits_with_open_pipes() -> Result<()> {
    let mut app = TestAppServer::builder().build_initialized().await?;

    app.send_sigterm()?;
    // wait_for_exit leaves both pipes open and does not drain stdout. Success catches an
    // unhandled SIGTERM, which exits before any cleanup can run.
    let status = timeout(Duration::from_secs(10), app.wait_for_exit())
        .await
        .context("app-server did not exit after SIGTERM")??;
    assert!(
        status.success(),
        "app-server did not exit cleanly: {status}"
    );
    Ok(())
}

#[tokio::test]
async fn stdio_sigterm_times_out_with_blocked_stderr() -> Result<()> {
    // TestAppServer drains stderr, so keep this subprocess's stderr pipe unread.
    let codex_home = TempDir::new()?;
    let mut process = tokio::process::Command::new(cargo_bin("codex-app-server")?)
        .env("CODEX_HOME", codex_home.path())
        .env(
            "CODEX_APP_SERVER_SYSTEM_REQUIREMENTS_PATH",
            codex_home.path().join("requirements.toml"),
        )
        .env("RUST_LOG", "codex_app_server_transport=error")
        .current_dir(codex_home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = process.stdin.take().context("app-server has no stdin")?;
    let mut stdout =
        BufReader::new(process.stdout.take().context("app-server has no stdout")?).lines();
    let initialize = json!({
        "id": 1,
        "method": "initialize",
        "params": { "clientInfo": { "name": "stdio-stderr-test", "version": "1" } }
    });
    stdin
        .write_all(format!("{initialize}\n").as_bytes())
        .await?;
    let response = timeout(Duration::from_secs(10), stdout.next_line())
        .await??
        .context("app-server did not initialize")?;
    assert!(matches!(
        serde_json::from_str::<JSONRPCMessage>(&response)?,
        JSONRPCMessage::Response(_)
    ));

    // Invalid JSON logs synchronously in the reader. Fill stderr until the
    // transport stops consuming stdin, then keep all three pipes open.
    let invalid_input = b"{\n".repeat(1024 * 1024);
    assert!(
        timeout(Duration::from_secs(2), stdin.write_all(&invalid_input))
            .await
            .is_err(),
        "expected unread stderr to block the transport"
    );
    let signalled_at = Instant::now();
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(process.id().context("app-server has no pid")?.to_string())
        .status()?;
    assert!(status.success(), "failed to signal app-server: {status}");
    let status = timeout(Duration::from_secs(55), process.wait())
        .await
        .context("blocked stderr prevented SIGTERM shutdown")??;
    assert_eq!(status.code(), Some(1));
    assert!(signalled_at.elapsed() >= Duration::from_secs(45));
    drop(stdin);
    Ok(())
}

#[derive(Clone, Copy)]
enum Shutdown {
    Eof,
    Sigterm,
}

#[test_case(Shutdown::Eof; "eof")]
#[test_case(Shutdown::Sigterm; "sigterm")]
#[tokio::test]
async fn stdio_shutdown_terminates_thread_commands_and_children(shutdown: Shutdown) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let workspace = TempDir::new()?;
    let script = r#"sleep 120 & child=$!; printf '%s %s\n' "$$" "$child" > pids; wait "$child""#;
    let responses = vec![
        create_command_execution_sse_response(
            vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()],
            Some(workspace.path()),
            Some(500),
            "uexec-shutdown",
        )?,
        create_final_assistant_message_sse_response("started")?,
    ];
    // Shutdown may come before the follow-up request; only the command matters here.
    let server = create_mock_responses_server_sequence_unchecked(responses).await;
    let codex_home = TempDir::new()?;
    MockResponsesConfig::new(&server.uri())
        .with_sandbox_mode("danger-full-access")
        .enable_feature(Feature::UnifiedExec)
        .write(codex_home.path())?;
    let mut app = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized()
        .await?;

    let ThreadStartResponse { thread, .. } = app
        .start_thread(ThreadStartParams {
            model: Some("gpt-5.6-terra".to_string()),
            ..Default::default()
        })
        .await?;
    let TurnStartResponse { .. } = app
        .request(|request_id| ClientRequest::TurnStart {
            request_id,
            params: TurnStartParams {
                thread_id: thread.id.clone(),
                client_user_message_id: None,
                input: vec![V2UserInput::Text {
                    text: "start a long command".to_string(),
                    text_elements: Vec::new(),
                }],
                sandbox_policy: Some(SandboxPolicy::DangerFullAccess),
                ..Default::default()
            },
        })
        .await?;

    let mut children = ProcessCleanup(Vec::new());
    timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(pids) = tokio::fs::read_to_string(workspace.path().join("pids")).await {
                let pids = pids
                    .split_whitespace()
                    .map(str::parse::<u32>)
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if pids.len() == 2 {
                    children.0 = pids;
                    break;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("command did not start")??;
    children.0.sort_unstable();
    assert_eq!(running_process_ids(&children.0)?, children.0);

    let status = match shutdown {
        Shutdown::Eof => timeout(Duration::from_secs(10), app.shutdown_gracefully()).await??,
        Shutdown::Sigterm => {
            app.send_sigterm()?;
            timeout(Duration::from_secs(10), app.wait_for_exit())
                .await
                .context("app-server did not exit after SIGTERM")??
        }
    };
    assert!(
        status.success(),
        "app-server did not exit cleanly: {status}"
    );

    timeout(Duration::from_secs(5), async {
        loop {
            if running_process_ids(&children.0)?.is_empty() {
                children.0.clear();
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("command or its child survived app-server shutdown")??;
    Ok(())
}

fn running_process_ids(pids: &[u32]) -> Result<Vec<u32>> {
    let output = Command::new("ps")
        .args(["-o", "pid=,stat=", "-p"])
        .arg(
            pids.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        )
        .output()?;
    anyhow::ensure!(
        output.status.success() || output.status.code() == Some(1),
        "ps failed: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    let mut running = Vec::new();
    for line in String::from_utf8(output.stdout)?.lines() {
        let mut fields = line.split_whitespace();
        let pid = fields.next().context("missing process id")?.parse()?;
        let state = fields.next().context("missing process state")?;
        // An orphaned zombie has exited but may not yet have been reaped.
        if !state.starts_with('Z') {
            running.push(pid);
        }
    }
    running.sort_unstable();
    Ok(running)
}

struct ProcessCleanup(Vec<u32>);

impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        for pid in &self.0 {
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg(pid.to_string())
                .output();
        }
    }
}
