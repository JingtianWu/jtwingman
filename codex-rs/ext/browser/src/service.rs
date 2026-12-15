//! The browser service of each data folder: started when a conversation first resolves its MCP
//! servers, started again once it has exited, and stopped with the backend, whose exit closes
//! the service's stdin.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;

use rand::RngCore;
use serde_json::Value;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncRead;
use tokio::io::BufReader;
use tokio::io::Lines;
use tokio::process::Child;
use tokio::process::ChildStdout;
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::location;
use crate::location::LaunchError;

/// The service's home in the data folder: its settings (`config.json`), its state and the
/// managed profiles.
const SERVICE_FOLDER: &str = "browser";
const HOME_ENV: &str = "JT_BROWSER_HOME";
const TOKEN_ENV: &str = "JT_BROWSER_TOKEN";
const CONTROL_PORT_ENV: &str = "JT_BROWSER_CONTROL_PORT";
/// Where the service's home keeps its control port, so a data folder keeps the ports its
/// browser profiles were made with.
const CONTROL_PORT_FILE: &str = "control-port";
/// The service's own default control port, the first a data folder is offered.
const FIRST_CONTROL_PORT: u16 = 19791;
/// The ports one service takes from its control port: the port itself and its Chrome's hundred
/// CDP ports from nine above it, so services a block apart never share one.
const PORT_BLOCK: u16 = 110;
/// The first CDP port above the control port, the default profile's.
const CDP_OFFSET: u16 = 9;
/// How long the service may take to print its ready line.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long after a failed start JT waits before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// How long the service may take to close a conversation's tabs.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the service may take to find a conversation's tab and bring it to the front.
const FOCUS_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the backend reaches a running service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub(crate) port: u16,
    pub(crate) token: String,
}

impl Endpoint {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub(crate) fn mcp_url(&self) -> String {
        self.url("/mcp")
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ServiceError {
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error("could not start the browser service: {0}")]
    Spawn(std::io::Error),
    #[error("the browser service exited before it was ready")]
    Exited,
    #[error("the browser service was not ready within {READY_TIMEOUT:?}")]
    NotReady,
    #[error("the browser service failed to start recently; it is tried again in {0:?}")]
    Waiting(Duration),
}

struct Running {
    child: Child,
    port: u16,
}

struct Slot {
    /// One token for the backend's lifetime, so a restarted service matches its registration.
    token: String,
    running: Option<Running>,
    failed_at: Option<Instant>,
}

type Slots = std::sync::Mutex<HashMap<PathBuf, Arc<Mutex<Slot>>>>;

fn slots() -> &'static Slots {
    static SLOTS: OnceLock<Slots> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

fn slot(codex_home: &Path) -> Arc<Mutex<Slot>> {
    let mut slots = slots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(slots.entry(codex_home.to_path_buf()).or_insert_with(|| {
        Arc::new(Mutex::new(Slot {
            token: new_token(),
            running: None,
            failed_at: None,
        }))
    }))
}

fn existing_slot(codex_home: &Path) -> Option<Arc<Mutex<Slot>>> {
    slots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(codex_home)
        .map(Arc::clone)
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut token, byte| {
            let _ = write!(token, "{byte:02x}");
            token
        })
}

fn service_home(codex_home: &Path) -> PathBuf {
    codex_home.join(SERVICE_FOLDER)
}

/// False when the service's settings turn the browser off (`browser.enabled`, on by default).
/// Settings the service cannot read are left for it to report.
fn enabled(home: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(home.join("config.json")) else {
        return true;
    };
    let Ok(settings) = serde_json::from_str::<Value>(&text) else {
        return true;
    };
    settings
        .pointer("/browser/enabled")
        .and_then(Value::as_bool)
        != Some(false)
}

/// The running service of `codex_home`, started from `dir` if it is not running; `None` when
/// the browser is turned off.
#[expect(
    clippy::await_holding_invalid_type,
    reason = "conversations resolving their servers together wait for the one start"
)]
pub(crate) async fn ensure(
    codex_home: &Path,
    dir: &Path,
    user_node: Option<PathBuf>,
) -> Result<Option<Endpoint>, ServiceError> {
    let home = service_home(codex_home);
    if !enabled(&home) {
        return Ok(None);
    }
    let slot = slot(codex_home);
    let mut slot = slot.lock().await;
    let alive = match slot.running.as_mut() {
        Some(running) => matches!(running.child.try_wait(), Ok(None)),
        None => false,
    };
    if alive && let Some(running) = slot.running.as_ref() {
        return Ok(Some(Endpoint {
            port: running.port,
            token: slot.token.clone(),
        }));
    }
    if slot.running.take().is_some() {
        tracing::warn!("the browser service exited; starting it again");
    }
    if let Some(failed_at) = slot.failed_at {
        let waited = failed_at.elapsed();
        if waited < RETRY_AFTER {
            return Err(ServiceError::Waiting(RETRY_AFTER - waited));
        }
    }
    match start(&home, dir, user_node, &slot.token).await {
        Ok(running) => {
            let endpoint = Endpoint {
                port: running.port,
                token: slot.token.clone(),
            };
            slot.running = Some(running);
            slot.failed_at = None;
            Ok(Some(endpoint))
        }
        Err(err) => {
            slot.failed_at = Some(Instant::now());
            Err(err)
        }
    }
}

async fn start(
    home: &Path,
    dir: &Path,
    user_node: Option<PathBuf>,
    token: &str,
) -> Result<Running, ServiceError> {
    let dir = std::path::absolute(dir).map_err(ServiceError::Spawn)?;
    let launch = location::launch(&dir, user_node)?;
    std::fs::create_dir_all(home).map_err(ServiceError::Spawn)?;
    let port = control_port(home).map_err(ServiceError::Spawn)?;
    // The service's stdin stays open while the backend holds the child; the backend's exit
    // closes it and the service stops.
    let mut child = Command::new(&launch.program)
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .env(HOME_ENV, home)
        .env(TOKEN_ENV, token)
        .env(CONTROL_PORT_ENV, port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(ServiceError::Spawn)?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(log_lines(BufReader::new(stderr).lines()));
    }
    let Some(stdout) = child.stdout.take() else {
        return Err(ServiceError::Exited);
    };
    let mut stdout = BufReader::new(stdout).lines();
    let port = tokio::time::timeout(READY_TIMEOUT, ready_port(&mut stdout))
        .await
        .map_err(|_| ServiceError::NotReady)??;
    tokio::spawn(log_lines(stdout));
    tracing::info!(port, "the browser service is ready");
    Ok(Running { child, port })
}

/// The control port of the service whose home is `home`: the one it keeps, while no other
/// process holds it; else the first block of ports from the service's default whose control and
/// first CDP ports are free on loopback, kept for its next start. Each data folder's service so
/// gets ports of its own, and a second backend beside the first still has a browser.
fn control_port(home: &Path) -> std::io::Result<u16> {
    let file = home.join(CONTROL_PORT_FILE);
    if let Some(port) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .filter(|port| *port > 0 && free(*port))
    {
        return Ok(port);
    }
    let port = (FIRST_CONTROL_PORT..=u16::MAX - PORT_BLOCK)
        .step_by(usize::from(PORT_BLOCK))
        .find(|port| free(*port) && free(port + CDP_OFFSET))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "no free loopback ports for the browser service",
            )
        })?;
    std::fs::write(&file, port.to_string())?;
    Ok(port)
}

/// Whether nothing listens on loopback `port`.
fn free(port: u16) -> bool {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// Reads the service's stdout up to its ready line, `{"ready":true,"port":N}`.
async fn ready_port(stdout: &mut Lines<BufReader<ChildStdout>>) -> Result<u16, ServiceError> {
    while let Ok(Some(line)) = stdout.next_line().await {
        let port = serde_json::from_str::<Value>(&line).ok().and_then(|ready| {
            (ready.get("ready") == Some(&Value::Bool(true)))
                .then(|| ready.get("port").and_then(Value::as_u64))
                .flatten()
                .and_then(|port| u16::try_from(port).ok())
        });
        match port {
            Some(port) => return Ok(port),
            None => tracing::info!("browser service: {line}"),
        }
    }
    Err(ServiceError::Exited)
}

async fn log_lines<R: AsyncRead + Unpin>(mut lines: Lines<BufReader<R>>) {
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::info!("browser service: {line}");
    }
}

/// The endpoint of `codex_home`'s service when it is running; never starts it.
async fn running_endpoint(codex_home: &Path) -> Option<Endpoint> {
    let slot = existing_slot(codex_home)?;
    let mut slot = slot.lock().await;
    let running = slot.running.as_mut()?;
    if !matches!(running.child.try_wait(), Ok(None)) {
        return None;
    }
    Some(Endpoint {
        port: running.port,
        token: slot.token.clone(),
    })
}

/// Tells the running service of `codex_home` that `conversations` were archived or deleted, so
/// it closes their tabs. Nothing is started for this: a service that is not running has no tabs
/// open.
pub async fn close_conversations(codex_home: &Path, conversations: &[String]) {
    if conversations.is_empty() {
        return;
    }
    let Some(endpoint) = running_endpoint(codex_home).await else {
        return;
    };
    let response = reqwest::Client::new()
        .post(endpoint.url("/conversations/close"))
        .bearer_auth(&endpoint.token)
        .timeout(CLOSE_TIMEOUT)
        .json(&serde_json::json!({ "conversations": conversations }))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    if let Err(err) = response {
        tracing::warn!("the browser service did not close the conversations' tabs: {err}");
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BrowserRequestError {
    #[error("JT's browser is not running")]
    NotRunning,
    /// The service refused, as for a conversation with no open tab or a tab in the user's own
    /// Chrome.
    #[error("{message}")]
    Refused { status: u16, message: String },
    #[error("could not reach the browser service: {0}")]
    Request(#[from] reqwest::Error),
    #[error("the browser service answered without what was asked")]
    Malformed,
}

/// Posts `body` to `path` of the running service of `codex_home` and returns its JSON answer;
/// nothing is started for it. A refusal keeps the service's status and message.
async fn post_to_running(
    codex_home: &Path,
    path: &str,
    body: Value,
    timeout: Duration,
) -> Result<Value, BrowserRequestError> {
    let endpoint = running_endpoint(codex_home)
        .await
        .ok_or(BrowserRequestError::NotRunning)?;
    let response = reqwest::Client::new()
        .post(endpoint.url(path))
        .bearer_auth(&endpoint.token)
        .timeout(timeout)
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    let answer = response.json::<Value>().await.unwrap_or_default();
    if !status.is_success() {
        return Err(BrowserRequestError::Refused {
            status: status.as_u16(),
            message: answer
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("the browser service answered {status}")),
        });
    }
    Ok(answer)
}

/// Brings the tab `conversation` used last to the front of JT's own browser, for the user who
/// takes control of the task working in it; returns the tab's id. Nothing is started for this.
pub async fn focus_tab(
    codex_home: &Path,
    conversation: &str,
) -> Result<String, BrowserRequestError> {
    let answer = post_to_running(
        codex_home,
        "/tabs/focus",
        serde_json::json!({ "conversation": conversation }),
        FOCUS_TIMEOUT,
    )
    .await?;
    answer
        .get("targetId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or(BrowserRequestError::Malformed)
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
