//! The desktop helper (`jt-desktop`, built from the HUD's Swift package), spoken to with one JSON
//! object per line each way, answered by id. JT.app runs it, as it runs the desktop driver, so
//! macOS counts what it does as JT's own and any permission it needs is asked for as JT; the
//! backend reaches it on the socket the attached JT.app named. The backend itself, which macOS
//! holds responsible for whatever it starts, never starts the helper JT carries: only one that
//! `JT_DESKTOP_HELPER` names, as in development, over stdio.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use codex_core::ScreenContext;
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

/// Names the helper to run instead of the carried one, as in development.
pub(crate) const HELPER_ENV: &str = "JT_DESKTOP_HELPER";
/// The helper JT carries, beside its executable.
const CARRIED_HELPER: &str = "jt-desktop";
/// The helper's key when JT raises an app for the user: no thread's catalog, so each time the
/// app is checked against the apps installed then.
const RAISE_KEY: &str = "take-control";

/// How long a helper JT.app has just started may take to listen.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_INTERVAL: Duration = Duration::from_millis(50);

/// Who runs the helper while no attached JT.app has named one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HelperSource {
    /// The backend starts this program.
    Program(PathBuf),
    /// JT carries the helper, and only JT.app runs it.
    JtApp,
}

impl From<PathBuf> for HelperSource {
    fn from(program: PathBuf) -> Self {
        Self::Program(program)
    }
}

/// The helper: the one `JT_DESKTOP_HELPER` names (empty counts as unset), else the one carried
/// beside `self_exe`; `None` when JT has neither, and always off macOS.
pub(crate) fn location(self_exe: Option<&Path>) -> Option<HelperSource> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(helper) = std::env::var_os(HELPER_ENV).filter(|helper| !helper.is_empty()) {
        return Some(HelperSource::Program(PathBuf::from(helper)));
    }
    let carried = self_exe?.parent()?.join(CARRIED_HELPER);
    carried.is_file().then_some(HelperSource::JtApp)
}

/// One answer from the helper. A call's `images`, such as a look's window, come beside its
/// `output`; a capture of the displays answers with `displays`.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) id: u64,
    pub(crate) output: Option<String>,
    #[serde(default)]
    pub(crate) images: Vec<Image>,
    pub(crate) invalid_arguments: Option<String>,
    pub(crate) context: Option<String>,
    pub(crate) displays: Option<Displays>,
    pub(crate) error: Option<String>,
}

/// A capture of every display: the screenshots taken, each under its monitor. A display that
/// failed has none, and why stays out of prompts.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct Displays {
    #[serde(default)]
    pub(crate) captured: Vec<CapturedDisplay>,
}

/// One display's screenshot.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct CapturedDisplay {
    pub(crate) monitor: Monitor,
    pub(crate) image: Image,
}

/// A display's stable number and label.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Monitor {
    pub(crate) number: u32,
    pub(crate) label: String,
}

/// An image in an answer: base64 data with its media type.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) mime_type: String,
    pub(crate) data: String,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum HelperError {
    #[error("the desktop helper could not start: {0}")]
    Start(std::io::Error),
    /// Shown to the model, which explains it to the user.
    #[error(
        "JT's app isn't open, and JT reaches the user's apps, screen, files, Reminders and Notes \
         only through it. Nothing was done. Ask the user to open JT, then try again."
    )]
    JtAppClosed,
    #[error("the desktop helper stopped")]
    Stopped,
}

type Pending = Arc<StdMutex<HashMap<u64, oneshot::Sender<Response>>>>;

struct Running {
    /// The helper the backend started; none for JT.app's.
    _child: Option<Child>,
    requests: mpsc::UnboundedSender<String>,
    pending: Pending,
    alive: Arc<AtomicBool>,
}

/// Cancelling the caller also cancels its action in the shared helper. The writer keeps
/// request and cancellation lines in order even when a caller is dropped during a write.
struct PendingRequest {
    id: u64,
    pending: Pending,
    requests: mpsc::UnboundedSender<String>,
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        if self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id)
            .is_some()
        {
            let _ = self
                .requests
                .send(format!("{}\n", json!({"id": self.id, "op": "cancel"})));
        }
    }
}

/// `request` naming JT.app's process, `host`, as the attached JT.app named itself, so a look and
/// a capture leave the HUD's windows out; as it is while no JT.app is attached.
fn with_host(
    mut request: serde_json::Value,
    host: Option<&codex_core::desktop_driver::Host>,
) -> serde_json::Value {
    if let Some(host) = host {
        request["host_pid"] = json!(host.pid);
    }
    request
}

pub(crate) struct DesktopHelper {
    source: HelperSource,
    next_id: AtomicU64,
    running: Mutex<Option<Running>>,
}

impl DesktopHelper {
    pub(crate) fn new(source: impl Into<HelperSource>) -> Self {
        Self {
            source: source.into(),
            next_id: AtomicU64::new(1),
            running: Mutex::new(None),
        }
    }

    /// Calls `tool` with the model's `arguments`, for `thread`.
    pub(crate) async fn call(
        &self,
        thread: &str,
        tool: &str,
        arguments: &str,
    ) -> Result<Response, HelperError> {
        self.request(json!({"op": "call", "thread": thread, "tool": tool, "arguments": arguments}))
            .await
    }

    /// Brings the app `bundle_id` to the front through `open_app`, for the user who takes control
    /// of a task working in it. Nothing is kept for the next time; an app that is not installed,
    /// or that `open_app` could not bring forward, is refused with the helper's message.
    pub(crate) async fn activate(&self, bundle_id: &str) -> Result<(), String> {
        let arguments = json!({"bundle_id": bundle_id}).to_string();
        let response = self.call(RAISE_KEY, "open_app", &arguments).await;
        self.forget(RAISE_KEY).await;
        let response = response.map_err(|err| err.to_string())?;
        if let Some(message) = response.invalid_arguments {
            return Err(message);
        }
        let result = response
            .output
            .and_then(|output| serde_json::from_str::<serde_json::Value>(&output).ok())
            .unwrap_or_default();
        if result["state"] == "completed" {
            return Ok(());
        }
        Err(result["message"]
            .as_str()
            .unwrap_or("The app was not brought to the front.")
            .to_string())
    }

    /// The context for `thread`'s step offering the desktop tools; with screen context on, it
    /// names the displays of the thread's last capture.
    pub(crate) async fn context(
        &self,
        thread: &str,
        screens: ScreenContext,
    ) -> Result<Response, HelperError> {
        let mut request = json!({"op": "context", "thread": thread});
        if screens == ScreenContext::On {
            request["screen_context"] = json!(true);
        }
        self.request(request).await
    }

    /// Captures every display for `thread`, numbered as that thread's earlier captures were.
    pub(crate) async fn displays(&self, thread: &str) -> Result<Response, HelperError> {
        self.request(json!({"op": "displays", "thread": thread}))
            .await
    }

    /// Tells a running helper that `thread` ended, so it drops what it kept for it.
    pub(crate) async fn forget(&self, thread: &str) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let line = format!("{}\n", json!({"id": id, "op": "forget", "thread": thread}));
        if let Some(running) = self.running.lock().await.as_ref()
            && running.alive.load(Ordering::SeqCst)
            && running.requests.send(line).is_err()
        {
            // The helper stopped, and what it kept went with it.
        }
    }

    async fn request(&self, request: serde_json::Value) -> Result<Response, HelperError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut request = with_host(request, codex_core::desktop_driver::host().as_ref());
        request["id"] = json!(id);
        let mut line = request.to_string();
        line.push('\n');
        let (tx, rx) = oneshot::channel();
        let _pending_request = {
            let mut running = self.running.lock().await;
            if running
                .as_ref()
                .is_none_or(|running| !running.alive.load(Ordering::SeqCst))
            {
                *running = Some(self.start().await?);
            }
            let Some(current) = running.as_mut() else {
                return Err(HelperError::Stopped);
            };
            current
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, tx);
            // The helper may have stopped after the check, its waiters already dropped.
            if !current.alive.load(Ordering::SeqCst) {
                *running = None;
                return Err(HelperError::Stopped);
            }
            if current.requests.send(line).is_err() {
                *running = None;
                return Err(HelperError::Stopped);
            }
            PendingRequest {
                id,
                pending: Arc::clone(&current.pending),
                requests: current.requests.clone(),
            }
        };
        rx.await.map_err(|_| HelperError::Stopped)
    }

    /// Connects to the attached JT.app's helper, or starts the program standing in for it.
    async fn start(&self) -> Result<Running, HelperError> {
        if let Some(socket) = codex_core::desktop_driver::helper_socket() {
            let (output, input) = connect(&socket).await?.into_split();
            return Ok(Running::new(/*child*/ None, input, output));
        }
        let program = match &self.source {
            HelperSource::Program(program) => program,
            HelperSource::JtApp => return Err(HelperError::JtAppClosed),
        };
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(HelperError::Start)?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(HelperError::Stopped);
        };
        Ok(Running::new(Some(child), stdin, stdout))
    }
}

/// Connects to the helper on `socket`, which JT.app may have started only just now.
async fn connect(socket: &str) -> Result<UnixStream, HelperError> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(socket).await {
            Ok(stream) => return Ok(stream),
            Err(err) if Instant::now() >= deadline => return Err(HelperError::Start(err)),
            Err(_) => tokio::time::sleep(CONNECT_INTERVAL).await,
        }
    }
}

impl Running {
    /// Serves requests over the helper's `input` and `output` until either closes.
    fn new(
        child: Option<Child>,
        mut input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
    ) -> Self {
        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (requests, mut request_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn({
            let pending = Arc::clone(&pending);
            let alive = Arc::clone(&alive);
            async move {
                while let Some(line) = request_rx.recv().await {
                    if input.write_all(line.as_bytes()).await.is_err()
                        || input.flush().await.is_err()
                    {
                        break;
                    }
                }
                alive.store(false, Ordering::SeqCst);
                pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
            }
        });
        tokio::spawn({
            let pending = Arc::clone(&pending);
            let alive = Arc::clone(&alive);
            async move {
                let mut lines = BufReader::new(output).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(response) = serde_json::from_str::<Response>(&line) else {
                        tracing::warn!("unreadable line from the desktop helper");
                        continue;
                    };
                    let waiter = pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&response.id);
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(response);
                    }
                }
                alive.store(false, Ordering::SeqCst);
                // Waiters left get an error as their senders drop.
                pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
            }
        });
        Self {
            _child: child,
            requests,
            pending,
            alive,
        }
    }
}

#[cfg(test)]
#[path = "helper_tests.rs"]
mod tests;
