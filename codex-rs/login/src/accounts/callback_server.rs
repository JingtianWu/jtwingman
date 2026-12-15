//! The short-lived local server a browser sign-in returns to: it binds a loopback port (asking an
//! earlier sign-in's server to stop when the port is taken, then trying the fallback port), accepts
//! the provider's callback only with the sign-in's state, hands the code to the provider's exchange
//! and shows the browser JT's success or error page.

use std::future::Future;
use std::io;
use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpStream;
use std::pin::Pin;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tiny_http::Request;
use tiny_http::Server;
use tiny_http::StatusCode;
use tracing::info;
use tracing::warn;

use super::pages;
use crate::oauth::CallbackError;
use crate::oauth::CallbackParameters;

/// What the provider's exchange makes of a callback's code: `Ok` once the sign-in is stored,
/// else the message the browser and JT show.
pub type CodeExchange =
    Box<dyn FnOnce(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send>;

/// Where the callback server listens.
#[derive(Debug, Clone)]
pub struct CallbackServerOptions {
    pub port: u16,
    /// The other port the provider's client accepts, tried when `port` stays taken.
    pub fallback_port: Option<u16>,
    pub callback_path: String,
    /// The loopback host registered for the return address. `localhost` binds IPv4;
    /// `[::1]` binds IPv6.
    pub redirect_host: String,
    /// The provider's name on JT's pages.
    pub provider_name: String,
}

/// A bound callback server, before the sign-in starts.
pub struct BoundCallbackServer {
    server: Arc<Server>,
    port: u16,
    options: CallbackServerOptions,
}

/// A running sign-in's callback server.
pub struct CallbackServer {
    task: tokio::task::JoinHandle<io::Result<()>>,
    shutdown: Arc<tokio::sync::Notify>,
}

impl BoundCallbackServer {
    /// Binds the options' port, else its fallback.
    pub fn bind(options: CallbackServerOptions) -> io::Result<Self> {
        let host = if options.redirect_host == "[::1]" {
            "[::1]"
        } else {
            "127.0.0.1"
        };
        let server = bind_server(host, options.port, options.fallback_port)?;
        let port = server
            .server_addr()
            .to_ip()
            .map(|address| address.port())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::AddrInUse, "the sign-in port is unknown")
            })?;
        Ok(Self {
            server: Arc::new(server),
            port,
            options,
        })
    }

    /// The URI the provider sends the browser back to, on the loopback address the server
    /// binds.
    pub fn redirect_uri(&self) -> String {
        format!(
            "http://{}:{}{}",
            self.options.redirect_host, self.port, self.options.callback_path
        )
    }

    /// Serves callbacks until one with `state` completes or fails, or the sign-in is
    /// cancelled.
    pub fn serve(self, state: String, exchange: CodeExchange) -> CallbackServer {
        let (sender, mut receiver) = tokio::sync::mpsc::channel::<Request>(16);
        {
            let server = Arc::clone(&self.server);
            thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    if sender.blocking_send(request).is_err() {
                        break;
                    }
                }
            });
        }
        let shutdown = Arc::new(tokio::sync::Notify::new());
        let notified = Arc::clone(&shutdown);
        let server = self.server;
        let options = self.options;
        let task = tokio::spawn(async move {
            let mut exchange = Some(exchange);
            let result = loop {
                tokio::select! {
                    () = notified.notified() => {
                        break Err(io::Error::new(io::ErrorKind::Interrupted, "Sign-in was cancelled"));
                    }
                    request = receiver.recv() => {
                        let Some(request) = request else {
                            break Err(io::Error::other("Sign-in was not completed"));
                        };
                        if let Some(result) = handle(request, &state, &options, &mut exchange).await {
                            break result;
                        }
                    }
                }
            };
            server.unblock();
            result
        });
        CallbackServer { task, shutdown }
    }
}

impl CallbackServer {
    /// Waits for the sign-in to finish.
    pub async fn wait(self) -> io::Result<()> {
        self.task
            .await
            .map_err(|error| io::Error::other(format!("the sign-in server stopped: {error}")))?
    }

    /// Stops waiting for the browser.
    pub fn cancel_handle(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shutdown)
    }
}

/// One request; `Some` ends the sign-in with its result.
async fn handle(
    request: Request,
    state: &str,
    options: &CallbackServerOptions,
    exchange: &mut Option<CodeExchange>,
) -> Option<io::Result<()>> {
    let Ok(url) = url::Url::parse(&format!("http://localhost{}", request.url())) else {
        respond(request, 400, pages::text("Bad request")).await;
        return None;
    };
    match url.path() {
        "/cancel" => {
            respond(request, 200, pages::text("Sign-in cancelled")).await;
            Some(Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Sign-in was cancelled",
            )))
        }
        path if path == options.callback_path => {
            let params = CallbackParameters::from_url(&url);
            let code = match params.validate(state) {
                Ok(code) => code.to_string(),
                Err(CallbackError::StateMismatch) => {
                    warn!("sign-in callback state mismatch");
                    respond(request, 400, pages::text("State mismatch")).await;
                    return None;
                }
                Err(CallbackError::Provider { code, description }) => {
                    let message = match description.filter(|text| !text.trim().is_empty()) {
                        Some(description) => format!(
                            "{} refused the sign-in: {description}",
                            options.provider_name
                        ),
                        None => format!("{} refused the sign-in ({code}).", options.provider_name),
                    };
                    respond(request, 200, pages::error(&options.provider_name, &message)).await;
                    return Some(Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        message,
                    )));
                }
                Err(CallbackError::MissingCode) => {
                    let message = "The sign-in returned no authorization code.".to_string();
                    respond(request, 200, pages::error(&options.provider_name, &message)).await;
                    return Some(Err(io::Error::new(io::ErrorKind::InvalidData, message)));
                }
            };
            let Some(exchange) = exchange.take() else {
                respond(request, 409, pages::text("Sign-in already completed")).await;
                return None;
            };
            info!(provider = %options.provider_name, "received sign-in callback");
            match exchange(code).await {
                Ok(()) => {
                    respond(request, 200, pages::success(&options.provider_name)).await;
                    Some(Ok(()))
                }
                Err(message) => {
                    respond(request, 200, pages::error(&options.provider_name, &message)).await;
                    Some(Err(io::Error::other(message)))
                }
            }
        }
        _ => {
            respond(request, 404, pages::text("Not found")).await;
            None
        }
    }
}

/// Writes directly because tiny_http filters `Connection` out of its responses. Telling
/// the browser to close prevents the next sign-in from reusing this server's connection.
async fn respond(request: Request, status: u16, page: pages::Page) {
    let result = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let mut writer = request.into_writer();
        write!(
            writer,
            "HTTP/1.1 {status} {}\r\nContent-Type: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            StatusCode(status).default_reason_phrase(),
            page.content_type,
            page.body.len(),
        )?;
        writer.write_all(page.body.as_bytes())?;
        writer.flush()
    })
    .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => warn!("failed to answer the sign-in browser: {error}"),
        Err(error) => warn!("the sign-in response task failed: {error}"),
    }
}

/// Asks an earlier sign-in's server at `address` to stop.
fn send_cancel_request(address: &str) -> io::Result<()> {
    let address: SocketAddr = address
        .parse()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(
        format!("GET /cancel HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    )?;
    let mut buffer = [0_u8; 64];
    let _ = stream.read(&mut buffer);
    Ok(())
}

fn bind_server(host: &str, port: u16, fallback_port: Option<u16>) -> io::Result<Server> {
    const MAX_ATTEMPTS: u32 = 10;
    const RETRY_DELAY: Duration = Duration::from_millis(200);
    let mut ports = vec![port];
    ports.extend(fallback_port.filter(|fallback| *fallback != port && port != 0));
    let mut last_error = None;
    for (index, port) in ports.into_iter().enumerate() {
        let address = format!("{host}:{port}");
        for attempt in 0..MAX_ATTEMPTS {
            match Server::http(&address) {
                Ok(server) => return Ok(server),
                Err(error) => {
                    let in_use = error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::AddrInUse);
                    if !in_use {
                        return Err(io::Error::other(error));
                    }
                    if index == 0
                        && attempt == 0
                        && let Err(error) = send_cancel_request(&address)
                    {
                        warn!("failed to stop an earlier sign-in server: {error}");
                    }
                    last_error = Some(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("Port {address} is already in use"),
                    ));
                    thread::sleep(RETRY_DELAY);
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("no sign-in port to bind")))
}

#[cfg(test)]
#[path = "callback_server_tests.rs"]
mod tests;
