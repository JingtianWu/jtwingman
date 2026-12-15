//! One running ACP agent and JT's side of the protocol: the agent is spawned with its stderr
//! kept, initialized, authenticated when JT holds a credential for a method it offers, and
//! driven through sessions. Its session updates and permission requests reach JT as events; a
//! permission request JT drops, or one for a turn JT cancelled, is answered as cancelled.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use tracing::warn;

use crate::acp::Connection;
use crate::acp::Incoming;
use crate::acp::Pending;
use crate::acp::Responder;
use crate::acp::RpcError;
use crate::acp::close_all;
use crate::acp::protocol::AUTHENTICATE;
use crate::acp::protocol::AuthenticateRequest;
use crate::acp::protocol::ContentBlock;
use crate::acp::protocol::ExistingSessionRequest;
use crate::acp::protocol::ExistingSessionResponse;
use crate::acp::protocol::INITIALIZE;
use crate::acp::protocol::Implementation;
use crate::acp::protocol::InitializeRequest;
use crate::acp::protocol::InitializeResponse;
use crate::acp::protocol::NewSessionRequest;
use crate::acp::protocol::NewSessionResponse;
use crate::acp::protocol::PROTOCOL_VERSION;
use crate::acp::protocol::PromptRequest;
use crate::acp::protocol::PromptResponse;
use crate::acp::protocol::RequestPermissionRequest;
use crate::acp::protocol::RequestPermissionResponse;
use crate::acp::protocol::SESSION_CANCEL;
use crate::acp::protocol::SESSION_LOAD;
use crate::acp::protocol::SESSION_NEW;
use crate::acp::protocol::SESSION_PROMPT;
use crate::acp::protocol::SESSION_REQUEST_PERMISSION;
use crate::acp::protocol::SESSION_RESUME;
use crate::acp::protocol::SESSION_SET_CONFIG_OPTION;
use crate::acp::protocol::SESSION_SET_MODE;
use crate::acp::protocol::SESSION_UPDATE;
use crate::acp::protocol::SessionId;
use crate::acp::protocol::SessionNotification;
use crate::acp::protocol::SessionScoped;
use crate::acp::protocol::SessionUpdate;
use crate::acp::protocol::SetSessionConfigOptionRequest;
use crate::acp::protocol::SetSessionConfigOptionResponse;
use crate::acp::protocol::SetSessionModeRequest;
use crate::acp::protocol::StopReason;
use crate::acp::resolve;

/// How JT names itself to agents.
const CLIENT_NAME: &str = "jt";

/// The command that starts an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// An agent JT serves itself, reached as any other agent is: it reads JT's messages from
/// `from_client` and writes its own to `to_client`, one JSON-RPC message per string, until its
/// work ends or JT drops the connection.
pub trait InProcessAgent: Send + Sync {
    fn serve(
        &self,
        from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
}

/// An agent JT serves itself, as a delegation's launch.
#[derive(Clone)]
pub struct InProcessLaunch(pub Arc<dyn InProcessAgent>);

impl std::fmt::Debug for InProcessLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InProcessLaunch")
    }
}

/// What the agent tells JT outside replies to JT's requests.
#[derive(Debug)]
pub enum AgentEvent {
    Update(SessionNotification),
    Permission(PermissionRequest),
    /// A turn JT prompted ended, after every update the agent sent during it; `result` is
    /// why it stopped, or why it failed.
    TurnEnded {
        session_id: SessionId,
        result: std::result::Result<StopReason, String>,
    },
    /// The agent's process or connection ended; `error` holds why, with its stderr's tail.
    Closed {
        error: Option<String>,
    },
}

/// A permission request waiting for JT's answer; dropping it answers cancelled.
#[derive(Debug)]
pub struct PermissionRequest {
    pub request: RequestPermissionRequest,
    reply: oneshot::Sender<RequestPermissionResponse>,
}

impl PermissionRequest {
    /// Waits until the turn ends or is cancelled and the client no longer needs an answer.
    pub(crate) async fn cancelled(&mut self) {
        self.reply.closed().await;
    }

    pub fn respond(self, response: RequestPermissionResponse) {
        if self.reply.send(response).is_err() {
            warn!("the agent's permission request ended before JT answered it");
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AcpClientError {
    #[error("the agent did not start: {0}")]
    Start(String),
    #[error(transparent)]
    Protocol(#[from] RpcError),
}

pub type Result<T> = std::result::Result<T, AcpClientError>;

type TurnCancellations = Arc<Mutex<HashMap<SessionId, Arc<CancellationToken>>>>;

/// A connected, initialized agent.
pub struct AcpClient {
    connection: Connection,
    initialize: InitializeResponse,
    turn_cancellations: TurnCancellations,
    events: mpsc::UnboundedSender<AgentEvent>,
    _pump: AbortOnDropHandle<()>,
}

impl AcpClient {
    /// The `_meta` key of `session/new` naming the delegation an agent JT serves itself works
    /// for.
    pub const DELEGATION_ID_META: &str = "delegationId";

    /// Starts the agent and initializes it, authenticating with the first method it offers
    /// that `credentials` names; with none, the agent is left to handle its own sign-in.
    pub async fn start(
        launch: AgentLaunch,
        credentials: &BTreeMap<String, String>,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Result<Self> {
        let mut launch = launch;
        for (method, credential) in credentials {
            if credential.trim().is_empty() {
                continue;
            }
            let normalized = auth_env_key(method);
            for key in [method.as_str(), normalized.as_str()] {
                if !key.is_empty() && !key.contains(['=', '\0']) {
                    launch.env.insert(key.to_string(), credential.clone());
                }
            }
        }
        let (incoming_tx, incoming) = mpsc::unbounded_channel();
        let connection = Connection::spawn(launch, incoming_tx)
            .map_err(|error| AcpClientError::Start(error.to_string()))?;
        Self::initialize(connection, incoming, credentials, events).await
    }

    /// Connects to an agent JT serves itself and initializes it.
    pub async fn start_in_process(
        agent: &dyn InProcessAgent,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Result<Self> {
        let (incoming_tx, incoming) = mpsc::unbounded_channel();
        let connection = Connection::in_process(agent, incoming_tx);
        Self::initialize(connection, incoming, &BTreeMap::new(), events).await
    }

    async fn initialize(
        connection: Connection,
        incoming: mpsc::UnboundedReceiver<Incoming>,
        credentials: &BTreeMap<String, String>,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Result<Self> {
        let turn_cancellations = TurnCancellations::default();
        let pump = AbortOnDropHandle::new(tokio::spawn(pump_events(
            incoming,
            connection.responder(),
            connection.pending(),
            events.clone(),
            Arc::clone(&turn_cancellations),
        )));
        let initialize: InitializeResponse = connection
            .request(
                INITIALIZE,
                InitializeRequest {
                    protocol_version: PROTOCOL_VERSION,
                    client_capabilities: client_capabilities(),
                    client_info: Implementation {
                        name: CLIENT_NAME.to_string(),
                        version: Some(env!("CARGO_PKG_VERSION").to_string()),
                    },
                },
            )
            .await?;
        if let Some(method) = initialize.auth_methods.iter().find(|method| {
            credentials
                .get(&method.id)
                .or_else(|| credentials.get(&auth_env_key(&method.id)))
                .is_some_and(|credential| !credential.trim().is_empty())
        }) {
            connection
                .request_value(
                    AUTHENTICATE,
                    AuthenticateRequest {
                        method_id: method.id.clone(),
                    },
                )
                .await?;
        }
        Ok(Self {
            connection,
            initialize,
            turn_cancellations,
            events,
            _pump: pump,
        })
    }

    pub fn initialize_response(&self) -> &InitializeResponse {
        &self.initialize
    }

    pub fn supports_load_session(&self) -> bool {
        self.initialize.agent_capabilities.load_session
    }

    pub fn supports_resume_session(&self) -> bool {
        self.initialize
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some()
    }

    /// Starts a session with the MCP servers `mcp_servers`, as ACP's server entries.
    pub async fn new_session(
        &self,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
    ) -> Result<NewSessionResponse> {
        Ok(self
            .connection
            .request(
                SESSION_NEW,
                NewSessionRequest {
                    cwd,
                    mcp_servers,
                    meta: None,
                },
            )
            .await?)
    }

    /// Starts a session on an agent JT serves itself, telling it in `_meta` the delegation
    /// `delegation_id` it works for, so its work is counted under it.
    pub async fn new_delegated_session(
        &self,
        cwd: PathBuf,
        delegation_id: &str,
    ) -> Result<NewSessionResponse> {
        let mut meta = serde_json::Map::new();
        meta.insert(Self::DELEGATION_ID_META.to_string(), json!(delegation_id));
        Ok(self
            .connection
            .request(
                SESSION_NEW,
                NewSessionRequest {
                    cwd,
                    mcp_servers: Vec::new(),
                    meta: Some(meta),
                },
            )
            .await?)
    }

    /// Takes up an earlier session; its history comes back as updates before the reply. The
    /// session gets `mcp_servers` again, as a new one would.
    pub async fn load_session(
        &self,
        session_id: SessionId,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
    ) -> Result<ExistingSessionResponse> {
        self.existing_session(SESSION_LOAD, session_id, cwd, mcp_servers)
            .await
    }

    /// Takes up an earlier session without its history, with `mcp_servers` again.
    pub async fn resume_session(
        &self,
        session_id: SessionId,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
    ) -> Result<ExistingSessionResponse> {
        self.existing_session(SESSION_RESUME, session_id, cwd, mcp_servers)
            .await
    }

    async fn existing_session(
        &self,
        method: &str,
        session_id: SessionId,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
    ) -> Result<ExistingSessionResponse> {
        let response = self
            .connection
            .request_value(
                method,
                ExistingSessionRequest {
                    session_id,
                    cwd,
                    mcp_servers,
                },
            )
            .await?;
        Ok(serde_json::from_value(response).unwrap_or_default())
    }

    /// Sends a prompt and waits for the turn to end.
    pub async fn prompt(
        &self,
        session_id: SessionId,
        content: Vec<ContentBlock>,
    ) -> Result<PromptResponse> {
        let cancelled = Arc::new(CancellationToken::new());
        if let Some(previous) = self
            .turn_cancellations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id.clone(), Arc::clone(&cancelled))
        {
            previous.cancel();
        }
        let response = self
            .connection
            .request(
                SESSION_PROMPT,
                PromptRequest {
                    session_id: session_id.clone(),
                    prompt: content,
                },
            )
            .await;
        {
            let mut turns = self
                .turn_cancellations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if turns
                .get(&session_id)
                .is_some_and(|current| Arc::ptr_eq(current, &cancelled))
            {
                turns.remove(&session_id);
            }
        }
        cancelled.cancel();
        let ended = AgentEvent::TurnEnded {
            session_id,
            result: response
                .as_ref()
                .map(|response: &PromptResponse| response.stop_reason)
                .map_err(ToString::to_string),
        };
        if self.events.send(ended).is_err() {
            warn!("a turn ended after JT stopped listening");
        }
        Ok(response?)
    }

    /// Asks the agent to stop the session's turn; the prompt then ends as cancelled, and the
    /// turn's open permission requests are answered cancelled.
    pub fn cancel(&self, session_id: SessionId) -> Result<()> {
        self.connection.notify(
            SESSION_CANCEL,
            SessionScoped {
                session_id: session_id.clone(),
            },
        )?;
        self.turn_cancellations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(session_id)
            .or_default()
            .cancel();
        Ok(())
    }

    pub async fn set_mode(&self, session_id: SessionId, mode_id: String) -> Result<()> {
        self.connection
            .request_value(
                SESSION_SET_MODE,
                SetSessionModeRequest {
                    session_id,
                    mode_id,
                },
            )
            .await?;
        Ok(())
    }

    /// Sets a session option to a value the agent offers (a select id or a boolean).
    pub async fn set_config_option(
        &self,
        session_id: SessionId,
        config_id: String,
        value: impl Into<Value>,
    ) -> Result<SetSessionConfigOptionResponse> {
        Ok(self
            .connection
            .request(
                SESSION_SET_CONFIG_OPTION,
                SetSessionConfigOptionRequest {
                    session_id,
                    config_id,
                    value: value.into(),
                },
            )
            .await?)
    }

    /// An extension method the agent advertised, such as `_session/goal`.
    pub async fn extension(&self, method: &str, params: Value) -> Result<Value> {
        Ok(self.connection.request_value(method, params).await?)
    }
}

/// Turns what the agent sends unasked into JT's events, answering its permission requests.
async fn pump_events(
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    responder: Responder,
    pending: Pending,
    events: mpsc::UnboundedSender<AgentEvent>,
    turn_cancellations: TurnCancellations,
) {
    while let Some(message) = incoming.recv().await {
        match message {
            Incoming::Notification { method, params } => {
                if method != SESSION_UPDATE {
                    continue;
                }
                let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                let notification = SessionNotification::from_json(
                    SessionId::new(session_id),
                    params.get("update").cloned().unwrap_or(Value::Null),
                );
                // Native turns can outlive the RPC that started them. Rotate their
                // permission scope in wire order, before accepting the next request.
                {
                    let mut turns = turn_cancellations
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    match native_thread_status(&notification.update) {
                        Some("idle" | "systemError") => {
                            if let Some(cancelled) = turns.remove(&notification.session_id) {
                                cancelled.cancel();
                            }
                        }
                        Some("active") => {
                            let current = turns.entry(notification.session_id.clone()).or_default();
                            if current.is_cancelled() {
                                *current = Arc::new(CancellationToken::new());
                            }
                        }
                        _ => {}
                    }
                }
                if events.send(AgentEvent::Update(notification)).is_err() {
                    warn!("an agent update arrived after JT stopped listening");
                }
            }
            Incoming::Request { id, method, params } => {
                if method != SESSION_REQUEST_PERMISSION {
                    Incoming::method_not_found(&responder, id, &method);
                    continue;
                }
                match serde_json::from_value::<RequestPermissionRequest>(params) {
                    Ok(request) => {
                        handle_permission(id, request, &responder, &events, &turn_cancellations);
                    }
                    Err(error) => {
                        warn!("the agent's permission request could not be read: {error}");
                        responder.respond(id, RequestPermissionResponse::cancelled());
                    }
                }
            }
            Incoming::Response { id, result } => resolve(&pending, id, result),
            Incoming::Closed { error } => {
                close_all(&pending);
                if events.send(AgentEvent::Closed { error }).is_err() {
                    warn!("the agent closed after JT stopped listening");
                }
                return;
            }
        }
    }
}

fn handle_permission(
    id: Value,
    request: RequestPermissionRequest,
    responder: &Responder,
    events: &mpsc::UnboundedSender<AgentEvent>,
    turn_cancellations: &TurnCancellations,
) {
    let cancelled = turn_cancellations
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(request.session_id.clone())
        .or_default()
        .clone();
    if cancelled.is_cancelled() {
        responder.respond(id, RequestPermissionResponse::cancelled());
        return;
    }
    let (reply, answer) = oneshot::channel();
    if events
        .send(AgentEvent::Permission(PermissionRequest { request, reply }))
        .is_err()
    {
        responder.respond(id, RequestPermissionResponse::cancelled());
        return;
    }
    let responder = responder.clone();
    tokio::spawn(async move {
        let response = tokio::select! {
            biased;
            _ = cancelled.cancelled() => RequestPermissionResponse::cancelled(),
            answer = answer => answer.unwrap_or_else(|_| RequestPermissionResponse::cancelled()),
        };
        responder.respond(id, response);
    });
}

/// JT reads and writes no files and runs no terminals for agents: an executor keeps its own
/// file and shell work.
fn client_capabilities() -> Value {
    json!({
        "fs": { "readTextFile": false, "writeTextFile": false },
        "terminal": false,
    })
}

fn auth_env_key(method: &str) -> String {
    method
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_uppercase()
}

/// Codex's native turn lifecycle, also used for turns started through control extensions.
pub(crate) fn native_thread_status(update: &SessionUpdate) -> Option<&str> {
    let SessionUpdate::SessionInfo {
        meta: Some(meta), ..
    } = update
    else {
        return None;
    };
    meta.get("codex")
        .and_then(|codex| codex.get("threadStatus"))
        .and_then(|status| status.get("type"))
        .and_then(Value::as_str)
}

#[cfg(test)]
#[path = "acp_client_tests.rs"]
mod tests;
