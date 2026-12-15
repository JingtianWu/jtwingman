//! JSON-RPC 2.0 with an agent over its stdio, one JSON message per line. The agent runs in a
//! process group of its own, which ends with the connection, so a launcher such as `npx` takes
//! its children with it: its input closes, then its group has SIGTERM, then SIGKILL, each
//! after a grace.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use tracing::warn;

use crate::AgentLaunch;
use crate::InProcessAgent;

/// How much of the agent's stderr is kept to explain an exit.
const STDERR_TAIL_BYTES: usize = 16 * 1024;
const METHOD_NOT_FOUND: i64 = -32601;
/// How long an agent has to exit once its input closes, before SIGTERM.
const STDIN_CLOSE_GRACE: Duration = Duration::from_millis(100);
/// How long an agent's group has after SIGTERM, before SIGKILL.
const TERM_GRACE: Duration = Duration::from_millis(1_500);
/// How long an agent has to exit after SIGKILL.
const KILL_GRACE: Duration = Duration::from_millis(1_000);

/// An error the agent answered with, or the connection's end.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    #[error("{message} ({code})")]
    Agent { code: i64, message: String },
    #[error("the agent's reply could not be read: {0}")]
    Malformed(String),
    #[error("the agent's connection ended")]
    Closed,
}

/// What the agent sends JT unasked.
#[derive(Debug)]
pub(crate) enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// A reply to one of JT's requests, delivered in order with the agent's other messages.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// The agent's output ended; `error` holds why when it did not exit cleanly.
    Closed {
        error: Option<String>,
    },
}

/// `None` means the connection has closed and cannot accept another request.
pub(crate) type Pending =
    Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>>;

pub(crate) struct Connection {
    outgoing: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    /// Ends the agent: its input closes, and the reader ends what is left of it.
    closing: CancellationToken,
    _process: Arc<ProcessGroup>,
    _tasks: Vec<AbortOnDropHandle<()>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.closing.cancel();
    }
}

/// The agent's process group, killed when dropped as a last resort, if the agent was not
/// reaped yet.
struct ProcessGroup {
    pid: Option<u32>,
    /// The agent has been reaped: its group's id may since name another group.
    reaped: AtomicBool,
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(rustix::process::Signal::KILL);
    }
}

impl ProcessGroup {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            reaped: AtomicBool::new(false),
        }
    }

    /// The agent was reaped: its group is never signalled again.
    fn reaped(&self) {
        self.reaped.store(true, Ordering::SeqCst);
    }

    /// Signals the agent's group while the agent is not reaped, so its id is still the group's:
    /// an exited agent's pid stays taken until it is reaped.
    fn signal(&self, signal: rustix::process::Signal) {
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok())
            && let Some(pid) = rustix::process::Pid::from_raw(pid)
            && let Err(error) = rustix::process::kill_process_group(pid, signal)
            && error != rustix::io::Errno::SRCH
        {
            warn!("could not signal the agent's processes: {error}");
        }
    }
}

/// Whether the agent has exited, without reaping it, so its group's id stays its own until the
/// reader reaps it.
fn watch_exit(pid: Option<u32>) -> watch::Receiver<bool> {
    let (exited, watch) = watch::channel(false);
    let Some(pid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(rustix::process::Pid::from_raw)
    else {
        return watch;
    };
    tokio::task::spawn_blocking(move || {
        while let Err(rustix::io::Errno::INTR) = rustix::process::waitid(
            rustix::process::WaitId::Pid(pid),
            rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
        ) {}
        exited.send_replace(true);
    });
    watch
}

/// Whether the agent exits within `grace`.
async fn exits_within(exited: &mut watch::Receiver<bool>, grace: Duration) -> bool {
    tokio::time::timeout(grace, exited.wait_for(|exited| *exited))
        .await
        .is_ok_and(|exited| exited.is_ok())
}

/// Ends the agent: its input closes, then its group has SIGTERM, then SIGKILL, each after a
/// grace. Its group has SIGTERM even when the agent exits on its own, for what it left
/// running.
async fn end_agent(
    process: &ProcessGroup,
    exited: &mut watch::Receiver<bool>,
    closing: &CancellationToken,
) {
    closing.cancel();
    exits_within(exited, STDIN_CLOSE_GRACE).await;
    process.signal(rustix::process::Signal::TERM);
    // The launcher can exit before its children, and children need not hold stdout open.
    // Keep its pid reserved for the group's full grace, then end whatever is still there.
    tokio::time::sleep(TERM_GRACE).await;
    process.signal(rustix::process::Signal::KILL);
    exits_within(exited, KILL_GRACE).await;
}

impl Connection {
    /// Starts the agent; what it sends unasked goes to `incoming`.
    pub(crate) fn spawn(
        launch: AgentLaunch,
        incoming: mpsc::UnboundedSender<Incoming>,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .env_clear()
            .envs(&launch.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()?;
        let process = Arc::new(ProcessGroup::new(child.id()));
        let mut exited = watch_exit(child.id());
        let closing = CancellationToken::new();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (Some(mut stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            return Err(std::io::Error::other(
                "the agent's stdio could not be opened",
            ));
        };
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (outgoing, mut outgoing_rx) = mpsc::unbounded_channel::<String>();
        let writer = {
            let closing = closing.clone();
            tokio::spawn(async move {
                loop {
                    let line = tokio::select! {
                        // The agent's input closes as stdin drops.
                        _ = closing.cancelled() => return,
                        line = outgoing_rx.recv() => match line {
                            Some(line) => line,
                            None => return,
                        },
                    };
                    let written = tokio::select! {
                        _ = closing.cancelled() => return,
                        written = async {
                            stdin.write_all(line.as_bytes()).await?;
                            stdin.write_all(b"\n").await?;
                            stdin.flush().await
                        } => written,
                    };
                    if written.is_err() {
                        // A failed write ends the transport too; the reader reports
                        // closure and resolves requests after draining the agent's output.
                        closing.cancel();
                        return;
                    }
                }
            })
        };
        let stderr_tail = Arc::new(Mutex::new(VecDeque::<u8>::new()));
        let stderr_reader = {
            let stderr_tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = stderr_tail.lock().unwrap_or_else(PoisonError::into_inner);
                    tail.extend(line.bytes().chain(std::iter::once(b'\n')));
                    let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                    tail.drain(..excess);
                }
            })
        };
        // The reader outlives the connection: it ends the agent and reaps it.
        {
            let outgoing = outgoing.clone();
            let process = Arc::clone(&process);
            let closing = closing.clone();
            tokio::spawn(async move {
                let messages = read_messages(stdout, &outgoing, &incoming);
                tokio::pin!(messages);
                // EOF ends the transport even if the agent is still alive. A launcher may
                // exit while children still hold its pipes, and JT may end the agent.
                let output_ended = tokio::select! {
                    _ = &mut messages => true,
                    _ = exited.wait_for(|exited| *exited) => false,
                    _ = closing.cancelled() => false,
                };
                let ending = end_agent(&process, &mut exited, &closing);
                tokio::pin!(ending);
                // Keep reading during the grace so an agent flushing its final output can exit.
                let output_ended = output_ended
                    || tokio::select! {
                        _ = &mut messages => true,
                        _ = &mut ending => false,
                    };
                if output_ended {
                    ending.await;
                }
                // Drain the replies already in stdout after ending the group.
                if !output_ended
                    && tokio::time::timeout(KILL_GRACE, &mut messages)
                        .await
                        .is_err()
                {
                    warn!("the agent's output stayed open after its processes were ended");
                }
                let status = child.wait().await.ok();
                process.reaped();
                let error = exit_error(status, stderr_reader, &stderr_tail).await;
                if incoming.send(Incoming::Closed { error }).is_err() {
                    // JT no longer listens to this agent.
                }
            });
        }
        Ok(Self {
            outgoing,
            pending,
            next_id: AtomicU64::new(1),
            closing,
            _process: process,
            _tasks: vec![AbortOnDropHandle::new(writer)],
        })
    }

    /// Connects to an agent JT serves itself: one message per string each way.
    pub(crate) fn in_process(
        agent: &dyn InProcessAgent,
        incoming: mpsc::UnboundedSender<Incoming>,
    ) -> Self {
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (outgoing, outgoing_rx) = mpsc::unbounded_channel::<String>();
        let (agent_tx, mut agent_rx) = mpsc::unbounded_channel::<String>();
        let serve = agent.serve(outgoing_rx, agent_tx);
        let reader = {
            let responder = Responder {
                outgoing: outgoing.clone(),
            };
            tokio::spawn(async move {
                // The agent ends when JT drops the connection or its own work ends.
                let read = async {
                    while let Some(line) = agent_rx.recv().await {
                        if !place_message(&line, &responder, &incoming) {
                            return;
                        }
                    }
                };
                tokio::join!(serve, read);
                if incoming.send(Incoming::Closed { error: None }).is_err() {
                    // JT no longer listens to this agent.
                }
            })
        };
        Self {
            outgoing,
            pending,
            next_id: AtomicU64::new(1),
            closing: CancellationToken::new(),
            _process: Arc::new(ProcessGroup::new(None)),
            _tasks: vec![AbortOnDropHandle::new(reader)],
        }
    }

    fn send_line(&self, message: Value) -> Result<(), RpcError> {
        if self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
        {
            return Err(RpcError::Closed);
        }
        if self.outgoing.send(message.to_string()).is_err() {
            close_all(&self.pending);
            return Err(RpcError::Closed);
        }
        Ok(())
    }

    pub(crate) async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, RpcError> {
        let value = self.request_value(method, params).await?;
        serde_json::from_value(value).map_err(|error| RpcError::Malformed(error.to_string()))
    }

    pub(crate) async fn request_value(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<Value, RpcError> {
        let params =
            serde_json::to_value(params).map_err(|error| RpcError::Malformed(error.to_string()))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .ok_or(RpcError::Closed)?
            .insert(id, reply);
        self.send_line(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        answer.await.unwrap_or(Err(RpcError::Closed))
    }

    pub(crate) fn notify(&self, method: &str, params: impl Serialize) -> Result<(), RpcError> {
        let params =
            serde_json::to_value(params).map_err(|error| RpcError::Malformed(error.to_string()))?;
        self.send_line(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    /// JT's requests waiting for replies, which the reader of `Incoming` resolves.
    pub(crate) fn pending(&self) -> Pending {
        Arc::clone(&self.pending)
    }

    /// The handle that answers the agent's requests.
    pub(crate) fn responder(&self) -> Responder {
        Responder {
            outgoing: self.outgoing.clone(),
        }
    }
}

/// Answers the agent's requests, from wherever JT decides them.
#[derive(Clone)]
pub(crate) struct Responder {
    outgoing: mpsc::UnboundedSender<String>,
}

impl Responder {
    pub(crate) fn respond(&self, id: Value, result: impl Serialize) {
        let result = serde_json::to_value(result).unwrap_or(Value::Null);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn respond_error(&self, id: Value, code: i64, message: String) {
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    fn send(&self, message: Value) {
        if self.outgoing.send(message.to_string()).is_err() {
            warn!("an answer to the agent was dropped: its connection ended");
        }
    }
}

async fn read_messages(
    stdout: tokio::process::ChildStdout,
    outgoing: &mpsc::UnboundedSender<String>,
    incoming: &mpsc::UnboundedSender<Incoming>,
) {
    let responder = Responder {
        outgoing: outgoing.clone(),
    };
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !place_message(&line, &responder, incoming) {
            return;
        }
    }
}

/// Hands one message of the agent to JT; false once JT no longer listens.
fn place_message(
    line: &str,
    responder: &Responder,
    incoming: &mpsc::UnboundedSender<Incoming>,
) -> bool {
    if line.trim().is_empty() {
        return true;
    }
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        warn!("the agent sent a line that is not JSON");
        return true;
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let id = message.get("id").cloned().filter(|id| !id.is_null());
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match (method, id) {
        (Some(method), Some(id)) => {
            if incoming
                .send(Incoming::Request {
                    id: id.clone(),
                    method: method.clone(),
                    params,
                })
                .is_err()
            {
                responder.respond_error(id, METHOD_NOT_FOUND, format!("{method} is not handled"));
            }
        }
        (Some(method), None) => {
            if incoming
                .send(Incoming::Notification { method, params })
                .is_err()
            {
                return false;
            }
        }
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else {
                return true;
            };
            let result = match (message.get("result"), message.get("error")) {
                (_, Some(error)) => Err(RpcError::Agent {
                    code: error
                        .get("code")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("the agent refused the request")
                        .to_string(),
                }),
                (Some(result), None) => Ok(result.clone()),
                (None, None) => Ok(Value::Null),
            };
            if incoming.send(Incoming::Response { id, result }).is_err() {
                return false;
            }
        }
        (None, None) => warn!("the agent sent a message JT cannot place"),
    }
    true
}

/// Why the agent's process ended, when it did not exit cleanly.
async fn exit_error(
    status: Option<std::process::ExitStatus>,
    stderr_reader: tokio::task::JoinHandle<()>,
    stderr_tail: &Mutex<VecDeque<u8>>,
) -> Option<String> {
    let _ = stderr_reader.await;
    if status.is_some_and(|status| status.success()) {
        return None;
    }
    let tail = stderr_tail.lock().unwrap_or_else(PoisonError::into_inner);
    let stderr = String::from_utf8_lossy(&tail.iter().copied().collect::<Vec<_>>())
        .trim()
        .to_string();
    let status = status.map_or_else(
        || "an unknown status".to_string(),
        |status| status.to_string(),
    );
    Some(if stderr.is_empty() {
        format!("the agent exited with {status}")
    } else {
        format!("the agent exited with {status}: {stderr}")
    })
}

/// Resolves JT's waiting request `id`.
pub(crate) fn resolve(pending: &Pending, id: u64, result: Result<Value, RpcError>) {
    let waiter = pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .and_then(|requests| requests.remove(&id));
    if let Some(waiter) = waiter
        && waiter.send(result).is_err()
    {
        // JT stopped waiting for this reply.
    }
}

/// Ends every waiting request: the connection is gone.
pub(crate) fn close_all(pending: &Pending) {
    let requests = pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .unwrap_or_default();
    for (_, waiter) in requests {
        if waiter.send(Err(RpcError::Closed)).is_err() {
            // JT stopped waiting for this reply.
        }
    }
}

impl Incoming {
    pub(crate) fn method_not_found(responder: &Responder, id: Value, method: &str) {
        responder.respond_error(id, METHOD_NOT_FOUND, format!("{method} is not handled"));
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
