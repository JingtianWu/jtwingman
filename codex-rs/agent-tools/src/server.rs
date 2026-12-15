//! The `jt` MCP server: Streamable HTTP on 127.0.0.1 only. Every request is refused if it carries
//! an `Origin` header (no browser page may call it), then unless it carries a live grant's
//! bearer token, before any MCP work. The grant rides with the request to the tools.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::Weak;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::extract::State;
use axum::middleware;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use http::Method;
use http::StatusCode;
use http::header::AUTHORIZATION;
use http::header::CONTENT_TYPE;
use http::header::ORIGIN;
use rmcp::ErrorData as McpError;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::model::CallToolRequestParams;
use rmcp::model::CallToolResponse;
use rmcp::model::CancelledNotificationParam;
use rmcp::model::Implementation;
use rmcp::model::ListToolsResult;
use rmcp::model::PaginatedRequestParams;
use rmcp::model::ProgressNotificationParam;
use rmcp::model::ProgressToken;
use rmcp::model::ProtocolVersion;
use rmcp::model::RequestId;
use rmcp::model::ServerCapabilities;
use rmcp::model::ServerInfo;
use rmcp::service::NotificationContext;
use rmcp::service::RequestContext;
use rmcp::transport::StreamableHttpServerConfig;
use rmcp::transport::StreamableHttpService;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::calls::Calls;
use crate::calls::HostFuture;
use crate::calls::Progress;
use crate::calls::StartTicket;
use crate::calls::TaskHost;
use crate::grants::GrantScope;
use crate::grants::Grants;
use crate::tools;
use crate::tools::ToolCall;

/// The server's name, as each executor's MCP settings declare it.
pub const SERVER_NAME: &str = "jt";
/// An SSE comment every 15 s keeps idle HTTP timeouts from cutting a long call.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const SESSION_ID: &str = "mcp-session-id";
/// The revisions spoken: those in which a dropped connection is not a cancellation.
const PROTOCOL_VERSIONS: [ProtocolVersion; 3] = [
    ProtocolVersion::V_2025_03_26,
    ProtocolVersion::V_2025_06_18,
    ProtocolVersion::V_2025_11_25,
];

/// The grant a request was authenticated with.
#[derive(Clone)]
struct Caller(Arc<GrantScope>);

#[derive(Clone)]
struct Guard {
    grants: Grants,
    /// Session ids route messages; only the grant that initialized one may use it.
    sessions: Arc<Mutex<HashMap<String, Weak<GrantScope>>>>,
}

/// A running `jt` server; it stops when dropped.
pub struct AgentToolsServer {
    address: SocketAddr,
    stop: CancellationToken,
}

impl AgentToolsServer {
    /// Starts the server on a free loopback port, serving `host`'s tasks under `grants`.
    pub async fn start(grants: Grants, host: Arc<dyn TaskHost>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let stop = CancellationToken::new();
        let calls = Arc::new(Calls::new(host));
        let service: StreamableHttpService<JtTools, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(JtTools::new(Arc::clone(&calls))),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default()
                    .with_sse_keep_alive(Some(KEEP_ALIVE))
                    .with_cancellation_token(stop.child_token()),
            );
        let router =
            Router::new()
                .nest_service("/mcp", service)
                .layer(middleware::from_fn_with_state(
                    Guard {
                        grants,
                        sessions: Arc::default(),
                    },
                    guard,
                ));
        let shutdown = stop.clone();
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, router)
                .with_graceful_shutdown(async move { shutdown.cancelled_owned().await })
                .await
            {
                tracing::warn!("JT's agent tools server stopped: {err}");
            }
        });
        Ok(Self { address, stop })
    }

    /// Where executors reach the server.
    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.address)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for AgentToolsServer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn refused(status: StatusCode, error: &str) -> Response {
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        format!("{{\"error\":\"{error}\"}}"),
    )
        .into_response()
}

/// Refuses a browser's request first, then one without a live grant; otherwise passes the
/// grant on with the request.
async fn guard(State(guard): State<Guard>, mut request: Request<Body>, next: Next) -> Response {
    if request.headers().contains_key(ORIGIN) {
        return refused(StatusCode::FORBIDDEN, "forbidden");
    }
    let scope = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| guard.grants.resolve(token));
    let Some(scope) = scope else {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let session = request.headers().get(SESSION_ID).cloned();
    {
        let mut sessions = guard
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, owner| owner.strong_count() > 0);
        if let Some(session) = &session {
            let owner = session
                .to_str()
                .ok()
                .and_then(|session| sessions.get(session))
                .and_then(Weak::upgrade);
            match owner {
                Some(owner) if Arc::ptr_eq(&owner, &scope) => {}
                Some(_) => return refused(StatusCode::FORBIDDEN, "forbidden"),
                None => return refused(StatusCode::NOT_FOUND, "session not found"),
            }
        }
    }
    let deleting = request.method() == Method::DELETE;
    request.extensions_mut().insert(Caller(Arc::clone(&scope)));
    let response = next.run(request).await;
    let mut sessions = guard
        .sessions
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(session) = session.as_ref().and_then(|session| session.to_str().ok()) {
        if (deleting && response.status().is_success())
            || response.status() == StatusCode::NOT_FOUND
        {
            sessions.remove(session);
        }
    } else if response.status().is_success()
        && let Some(session) = response
            .headers()
            .get(SESSION_ID)
            .and_then(|id| id.to_str().ok())
    {
        sessions.insert(session.to_string(), Arc::downgrade(&scope));
    }
    response
}

/// Progress for a call whose client gave a progress token.
struct ClientProgress {
    peer: rmcp::Peer<RoleServer>,
    token: ProgressToken,
}

impl Progress for ClientProgress {
    fn report(&self, progress: u32, message: String) -> HostFuture<'_, ()> {
        Box::pin(async move {
            let param = ProgressNotificationParam::new(self.token.clone(), f64::from(progress))
                .with_message(message);
            if let Err(err) = self.peer.notify_progress(param).await {
                tracing::debug!("a progress report did not reach the caller: {err}");
            }
        })
    }
}

/// One MCP session's handler.
#[derive(Clone)]
struct JtTools {
    calls: Arc<Calls>,
    /// Starts whose handle has not been returned, by request id.
    starts: Arc<Mutex<HashMap<RequestId, StartTicket>>>,
}

impl JtTools {
    fn new(calls: Arc<Calls>) -> Self {
        Self {
            calls,
            starts: Arc::default(),
        }
    }

    fn starts(&self) -> std::sync::MutexGuard<'_, HashMap<RequestId, StartTicket>> {
        self.starts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn caller(context: &RequestContext<RoleServer>) -> Option<Arc<GrantScope>> {
    let parts = context.extensions.get::<http::request::Parts>()?;
    parts
        .extensions
        .get::<Caller>()
        .map(|caller| Arc::clone(&caller.0))
}

impl ServerHandler for JtTools {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_protocol_version(ProtocolVersion::V_2025_06_18)
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&PROTOCOL_VERSIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools::definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(scope) = caller(&context) else {
            return Err(McpError::invalid_request("no grant", None));
        };
        let call = match tools::parse(&request.name, request.arguments) {
            Ok(call) => call,
            Err(refusal) => return Ok(tools::refusal(refusal).into()),
        };
        let progress = context
            .meta
            .get_progress_token()
            .map(|token| ClientProgress {
                peer: context.peer.clone(),
                token,
            });
        let progress = progress.as_ref().map(|progress| progress as &dyn Progress);
        let outcome = match call {
            ToolCall::Start(task) => {
                let ticket = StartTicket::default();
                self.starts().insert(context.id.clone(), ticket.clone());
                let outcome = self
                    .calls
                    .start(&scope, task, &ticket, &context.ct, progress)
                    .await;
                if outcome != crate::calls::CallOutcome::Interrupted {
                    self.starts().remove(&context.id);
                }
                outcome
            }
            ToolCall::Wait(task) => self.calls.wait(&scope, task, &context.ct, progress).await,
            ToolCall::Cancel(task) => self.calls.cancel(&scope, task, &context.ct).await,
        };
        Ok(tools::result(outcome).into())
    }

    async fn on_cancelled(
        &self,
        notification: CancelledNotificationParam,
        _context: NotificationContext<RoleServer>,
    ) {
        let ticket = notification
            .request_id
            .and_then(|id| self.starts().remove(&id));
        if let Some(ticket) = ticket {
            self.calls.start_cancelled(&ticket).await;
        }
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
