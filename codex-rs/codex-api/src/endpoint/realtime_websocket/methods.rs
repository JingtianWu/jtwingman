use crate::endpoint::realtime_websocket::keepalive::REALTIME_KEEPALIVE;
use crate::endpoint::realtime_websocket::keepalive::RealtimeKeepalive;
use crate::endpoint::realtime_websocket::keepalive::WebSocketPongWatchdog;
use crate::endpoint::realtime_websocket::keepalive::keepalive_timeout_error;
use crate::endpoint::realtime_websocket::keepalive::write_timeout_error;
use crate::endpoint::realtime_websocket::methods_common::session_update_message;
use crate::endpoint::realtime_websocket::methods_common::websocket_intent;
use crate::endpoint::realtime_websocket::protocol::RealtimeEventParser;
use crate::endpoint::realtime_websocket::protocol::RealtimeSessionConfig;
use crate::endpoint::realtime_websocket::protocol::RealtimeSessionMode;
use crate::endpoint::realtime_websocket::protocol::parse_realtime_event;
use crate::error::ApiError;
use crate::provider::Provider;
use codex_http_client::maybe_build_rustls_client_config_with_custom_ca;
#[cfg(test)]
use codex_protocol::protocol::RealtimeOutputModality;
use codex_utils_rustls_provider::ensure_rustls_crypto_provider;
use codex_voice::VoiceError;
use codex_voice::VoiceEvent;
use futures::SinkExt;
use futures::StreamExt;
use futures::stream::SplitSink;
use http::HeaderMap;
use http::HeaderValue;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio::time::MissedTickBehavior;
use tokio::time::interval_at;
use tokio::time::sleep_until;
use tokio::time::timeout_at;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tracing::debug;
use tracing::error;
use tracing::info;
use tracing::trace;
use tracing::warn;
use tungstenite::protocol::WebSocketConfig;
use url::Url;

const REALTIME_WIRE_LOG_TARGET: &str = "codex_api::realtime_websocket::wire";

struct WsStream {
    tx_command: mpsc::Sender<WsCommand>,
    pump_task: tokio::task::JoinHandle<()>,
}

enum WsCommand {
    Send {
        message: Message,
        tx_result: oneshot::Sender<Result<(), WsError>>,
    },
    Close {
        tx_result: oneshot::Sender<Result<(), WsError>>,
    },
}

type WsSink = SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
/// A write ends with the sink back, or without it once its deadline has passed.
type WsWriteFuture = Pin<Box<dyn Future<Output = Option<(WsSink, Result<(), WsError>)>> + Send>>;

/// What a finished write settles. One write runs at a time, so writes keep their order.
enum WsWriteOwner {
    /// A caller's message or close, answered with its result.
    Command {
        tx_result: oneshot::Sender<Result<(), WsError>>,
        closes: bool,
    },
    /// A keepalive ping: its pong is awaited once it is written.
    Ping,
    /// The answer to the server's ping.
    Pong,
}

/// Every write is bounded, so a peer that stops reading cannot hold the connection open.
fn send_message(mut sink: WsSink, message: Message, deadline: Instant) -> WsWriteFuture {
    Box::pin(async move {
        let result = timeout_at(deadline, sink.send(message)).await.ok()?;
        Some((sink, result))
    })
}

fn send_close(mut sink: WsSink, deadline: Instant) -> WsWriteFuture {
    Box::pin(async move {
        let result = timeout_at(deadline, sink.close()).await.ok()?;
        Some((sink, result))
    })
}

impl WsStream {
    /// `secret` is the connection's key, kept out of what the provider's close is logged with.
    fn new(
        inner: WebSocketStream<MaybeTlsStream<TcpStream>>,
        keepalive: RealtimeKeepalive,
        secret: Option<String>,
    ) -> (Self, async_channel::Receiver<Result<Message, WsError>>) {
        let (tx_command, mut rx_command) = mpsc::channel::<WsCommand>(32);
        let (tx_message, rx_message) = async_channel::unbounded::<Result<Message, WsError>>();

        let pump_task = tokio::spawn(async move {
            // Reading goes on while a write is in flight, so pongs and events are never held
            // behind a slow write.
            let (sink, mut stream) = inner.split();
            let mut sink = Some(sink);
            let mut write: Option<(WsWriteFuture, WsWriteOwner)> = None;
            let mut pending_pong = None;
            let mut keepalive_ticks =
                interval_at(Instant::now() + keepalive.interval, keepalive.interval);
            keepalive_ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut pong_watchdog = WebSocketPongWatchdog::new(keepalive.timeout);
            loop {
                if write.is_none()
                    && let Some(payload) = pending_pong.take()
                    && let Some(idle_sink) = sink.take()
                {
                    let deadline = pong_watchdog.write_deadline(Instant::now());
                    write = Some((
                        send_message(idle_sink, Message::Pong(payload), deadline),
                        WsWriteOwner::Pong,
                    ));
                }
                let pong_deadline = pong_watchdog.deadline();
                tokio::select! {
                    written = async {
                        match write.as_mut() {
                            Some((future, _)) => future.as_mut().await,
                            None => std::future::pending().await,
                        }
                    }, if write.is_some() => {
                        let Some((_, owner)) = write.take() else {
                            break;
                        };
                        let Some((idle_sink, result)) = written else {
                            error!("realtime websocket write timed out");
                            if let WsWriteOwner::Command { tx_result, .. } = owner {
                                let _ = tx_result.send(Err(write_timeout_error()));
                            }
                            let _ = tx_message.send(Err(write_timeout_error())).await;
                            break;
                        };
                        sink = Some(idle_sink);
                        match owner {
                            WsWriteOwner::Command { tx_result, closes } => {
                                let failed = result.is_err();
                                if let Err(err) = &result {
                                    if closes {
                                        error!("realtime websocket close failed: {err}");
                                    } else {
                                        error!("realtime websocket send failed: {err}");
                                    }
                                }
                                let _ = tx_result.send(result);
                                if failed || closes {
                                    break;
                                }
                            }
                            WsWriteOwner::Ping => match result {
                                Ok(()) => pong_watchdog.ping_sent(Instant::now()),
                                Err(err) => {
                                    error!("realtime websocket keepalive ping failed: {err}");
                                    let _ = tx_message.send(Err(err)).await;
                                    break;
                                }
                            },
                            WsWriteOwner::Pong => {
                                if let Err(err) = result {
                                    error!("realtime websocket failed to send pong: {err}");
                                    let _ = tx_message.send(Err(err)).await;
                                    break;
                                }
                            }
                        }
                    }
                    command = rx_command.recv(), if write.is_none() => {
                        let Some(command) = command else {
                            break;
                        };
                        let Some(idle_sink) = sink.take() else {
                            break;
                        };
                        let deadline = pong_watchdog.write_deadline(Instant::now());
                        write = Some(match command {
                            WsCommand::Send { message, tx_result } => {
                                debug!("realtime websocket sending message");
                                (
                                    send_message(idle_sink, message, deadline),
                                    WsWriteOwner::Command { tx_result, closes: false },
                                )
                            }
                            WsCommand::Close { tx_result } => {
                                info!("realtime websocket sending close");
                                (
                                    send_close(idle_sink, deadline),
                                    WsWriteOwner::Command { tx_result, closes: true },
                                )
                            }
                        });
                    }
                    _ = keepalive_ticks.tick(), if write.is_none() && pong_deadline.is_none() => {
                        let Some(idle_sink) = sink.take() else {
                            break;
                        };
                        trace!("realtime websocket sending keepalive ping");
                        let deadline = pong_watchdog.write_deadline(Instant::now());
                        write = Some((
                            send_message(idle_sink, Message::Ping(Vec::new().into()), deadline),
                            WsWriteOwner::Ping,
                        ));
                    }
                    _ = sleep_until(pong_deadline.unwrap_or_else(Instant::now)),
                        if pong_deadline.is_some() =>
                    {
                        error!("realtime websocket keepalive ping timeout");
                        let _ = tx_message.send(Err(keepalive_timeout_error())).await;
                        break;
                    }
                    message = stream.next() => {
                        let Some(message) = message else {
                            break;
                        };
                        match message {
                            Ok(Message::Ping(payload)) => {
                                trace!(payload_len = payload.len(), "realtime websocket received ping");
                                pending_pong = Some(payload);
                            }
                            Ok(Message::Pong(_)) => pong_watchdog.received_pong(),
                            Ok(message @ (Message::Text(_)
                                | Message::Binary(_)
                                | Message::Close(_)
                                | Message::Frame(_))) => {
                                let is_close = matches!(message, Message::Close(_));
                                match &message {
                                    Message::Text(_) => trace!("realtime websocket received text frame"),
                                    Message::Binary(binary) => {
                                        error!(
                                            payload_len = binary.len(),
                                            "realtime websocket received unexpected binary frame"
                                        );
                                    }
                                    Message::Close(frame) => {
                                        let code = frame.as_ref().map(|frame| u16::from(frame.code));
                                        let reason = codex_voice::sanitized_provider_text(
                                            frame.as_ref().map_or("", |frame| frame.reason.as_str()),
                                            secret.as_deref(),
                                        );
                                        // JT's own close is in flight: the frame answers it.
                                        let requested = matches!(
                                            write,
                                            Some((_, WsWriteOwner::Command { closes: true, .. }))
                                        );
                                        if requested {
                                            info!(
                                                "realtime websocket received close frame: code={code:?} reason=\"{reason}\""
                                            );
                                        } else {
                                            warn!(
                                                "realtime websocket closed by the provider: code={code:?} reason=\"{reason}\""
                                            );
                                        }
                                    }
                                    Message::Frame(_) => {
                                        trace!("realtime websocket received raw frame");
                                    }
                                    Message::Ping(_) | Message::Pong(_) => {}
                                }
                                if tx_message.send(Ok(message)).await.is_err() {
                                    break;
                                }
                                if is_close {
                                    break;
                                }
                            }
                            Err(err) => {
                                error!("realtime websocket receive failed: {err}");
                                let _ = tx_message.send(Err(err)).await;
                                break;
                            }
                        }
                    }
                }
            }
            info!("realtime websocket pump exiting");
        });

        (
            Self {
                tx_command,
                pump_task,
            },
            rx_message,
        )
    }

    async fn request(
        &self,
        make_command: impl FnOnce(oneshot::Sender<Result<(), WsError>>) -> WsCommand,
    ) -> Result<(), WsError> {
        let (tx_result, rx_result) = oneshot::channel();
        if self.tx_command.send(make_command(tx_result)).await.is_err() {
            return Err(WsError::ConnectionClosed);
        }
        rx_result.await.unwrap_or(Err(WsError::ConnectionClosed))
    }

    async fn send(&self, message: Message) -> Result<(), WsError> {
        self.request(|tx_result| WsCommand::Send { message, tx_result })
            .await
    }

    async fn close(&self) -> Result<(), WsError> {
        self.request(|tx_result| WsCommand::Close { tx_result })
            .await
    }
}

impl Drop for WsStream {
    fn drop(&mut self) {
        self.pump_task.abort();
    }
}

pub struct RealtimeWebsocketConnection {
    writer: RealtimeWebsocketWriter,
    events: RealtimeWebsocketEvents,
}

#[derive(Clone)]
pub struct RealtimeWebsocketWriter {
    pub(super) maintenance: Arc<super::maintenance::Maintenance>,
    stream: Arc<WsStream>,
    is_closed: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct RealtimeWebsocketEvents {
    maintenance: Arc<super::maintenance::Maintenance>,
    frames: RealtimeWebsocketFrames,
    event_parser: RealtimeEventParser,
}

/// The connection's text frames, for an adapter that reads its provider's events itself.
#[derive(Clone)]
pub(super) struct RealtimeWebsocketFrames {
    rx_message: async_channel::Receiver<Result<Message, WsError>>,
    is_closed: Arc<AtomicBool>,
    /// The code and reason in the provider's close frame, once one has arrived.
    close_frame: Arc<std::sync::Mutex<Option<(u16, String)>>>,
}

impl RealtimeWebsocketConnection {
    pub fn writer(&self) -> RealtimeWebsocketWriter {
        self.writer.clone()
    }

    pub fn events(&self) -> RealtimeWebsocketEvents {
        self.events.clone()
    }
}

/// Opens a realtime websocket at `ws_url`, returning its writer and its text frames.
pub(super) async fn open_realtime_websocket(
    ws_url: &Url,
    headers: HeaderMap,
    keepalive: RealtimeKeepalive,
) -> Result<(RealtimeWebsocketWriter, RealtimeWebsocketFrames), ApiError> {
    ensure_rustls_crypto_provider();

    let mut request = ws_url
        .as_str()
        .into_client_request()
        .map_err(|err| ApiError::Stream(format!("failed to build websocket request: {err}")))?;
    let secret = bearer_token(&headers);
    request.headers_mut().extend(headers);

    info!("connecting realtime websocket: {ws_url}");
    // Realtime websocket TLS should honor the same custom-CA env vars as the rest of Codex's
    // outbound HTTPS and websocket traffic.
    let connector = maybe_build_rustls_client_config_with_custom_ca()
        .map_err(|err| ApiError::Stream(format!("failed to configure websocket TLS: {err}")))?
        .map(tokio_tungstenite::Connector::Rustls);
    let (stream, response) = tokio_tungstenite::connect_async_tls_with_config(
        request,
        Some(websocket_config()),
        false,
        connector,
    )
    .await
    .map_err(map_realtime_websocket_connect_error)?;
    info!(
        ws_url = %ws_url,
        status = %response.status(),
        "realtime websocket connected"
    );

    let (stream, rx_message) = WsStream::new(stream, keepalive, secret);
    let is_closed = Arc::new(AtomicBool::new(false));
    Ok((
        RealtimeWebsocketWriter {
            maintenance: Arc::new(super::maintenance::Maintenance::default()),
            stream: Arc::new(stream),
            is_closed: Arc::clone(&is_closed),
        },
        RealtimeWebsocketFrames {
            rx_message,
            is_closed,
            close_frame: Arc::default(),
        },
    ))
}

/// The key a connection's request carries as its bearer token.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_string)
}

impl RealtimeWebsocketWriter {
    pub async fn send_session_update(
        &self,
        config: &RealtimeSessionConfig,
    ) -> Result<(), ApiError> {
        let session_mode = config.session_mode;
        let message = session_update_message(
            config.instructions.clone(),
            session_mode,
            config.output_modality,
            config.voice,
            config.input_mode,
            config.transcription_model.as_deref(),
        );
        let mut message =
            serde_json::to_value(message).map_err(|err| ApiError::Stream(err.to_string()))?;
        if let Some(registered) = message
            .get_mut("session")
            .and_then(|session| session.get_mut("tools"))
            .and_then(serde_json::Value::as_array_mut)
        {
            registered.extend(config.tools.iter().cloned());
        }
        self.send_payload(message.to_string()).await
    }

    pub async fn close(&self) -> Result<(), ApiError> {
        if self.is_closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if let Err(err) = self.stream.close().await
            && !matches!(err, WsError::ConnectionClosed | WsError::AlreadyClosed)
        {
            return Err(ApiError::Stream(format!(
                "failed to close websocket: {err}"
            )));
        }
        Ok(())
    }

    pub async fn send_payload(&self, payload: String) -> Result<(), ApiError> {
        if self.is_closed.load(Ordering::SeqCst) {
            return Err(ApiError::Stream(
                "realtime websocket connection is closed".to_string(),
            ));
        }

        trace!(target: REALTIME_WIRE_LOG_TARGET, "realtime websocket request: {payload}");
        self.stream
            .send(Message::Text(payload.into()))
            .await
            .map_err(|err| ApiError::Stream(format!("failed to send realtime request: {err}")))?;
        Ok(())
    }
}

/// What the connection delivered next.
pub(super) enum RealtimeFrame {
    Text(String),
    /// A binary frame, which no realtime provider sends.
    Binary,
}

impl RealtimeWebsocketFrames {
    /// The reason the provider gave in its close frame, once the connection has closed.
    pub(super) fn close_reason(&self) -> Option<String> {
        self.close_frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(_, reason)| reason.clone())
    }

    /// The code of the provider's close frame, once the connection has closed.
    pub(super) fn close_code(&self) -> Option<u16> {
        self.close_frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(code, _)| *code)
    }

    /// The next text frame; `None` once the connection has closed.
    pub(super) async fn next_frame(&self) -> Result<Option<RealtimeFrame>, ApiError> {
        if self.is_closed.load(Ordering::SeqCst) {
            return Ok(None);
        }

        loop {
            let msg = match self.rx_message.recv().await {
                Ok(Ok(msg)) => msg,
                Ok(Err(err)) => {
                    self.is_closed.store(true, Ordering::SeqCst);
                    error!("realtime websocket read failed: {err}");
                    return Err(ApiError::Stream(format!(
                        "failed to read websocket message: {err}"
                    )));
                }
                Err(_) => {
                    self.is_closed.store(true, Ordering::SeqCst);
                    info!("realtime websocket event stream ended");
                    return Ok(None);
                }
            };

            match msg {
                Message::Text(text) => {
                    trace!(target: REALTIME_WIRE_LOG_TARGET, "realtime websocket event: {text}");
                    return Ok(Some(RealtimeFrame::Text(text.to_string())));
                }
                Message::Close(frame) => {
                    self.is_closed.store(true, Ordering::SeqCst);
                    // The reason is logged, without the key, where the frame arrived.
                    info!(
                        "realtime websocket closed: code={:?}",
                        frame.as_ref().map(|frame| frame.code)
                    );
                    if let Some(frame) = frame {
                        *self
                            .close_frame
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some((u16::from(frame.code), frame.reason.as_str().to_string()));
                    }
                    return Ok(None);
                }
                Message::Binary(_) => return Ok(Some(RealtimeFrame::Binary)),
                Message::Frame(_) | Message::Ping(_) | Message::Pong(_) => {}
            }
        }
    }
}

impl RealtimeWebsocketEvents {
    pub async fn next_event(&self) -> Result<Option<VoiceEvent>, ApiError> {
        loop {
            let text = match self.frames.next_frame().await? {
                Some(RealtimeFrame::Text(text)) => text,
                Some(RealtimeFrame::Binary) => {
                    return Ok(Some(VoiceEvent::Error(VoiceError::transient(
                        "unexpected binary realtime websocket event",
                    ))));
                }
                None => return Ok(None),
            };
            if let Ok(event) = serde_json::from_str(&text)
                && self.maintenance.receive(&event)
            {
                continue;
            }
            if let Some(event) = parse_realtime_event(&text, self.event_parser) {
                debug!(?event, "realtime websocket parsed event");
                return Ok(Some(event));
            }
            debug!("realtime websocket ignored unsupported text frame");
        }
    }
}

pub struct RealtimeWebsocketClient {
    provider: Provider,
    keepalive: RealtimeKeepalive,
}

impl RealtimeWebsocketClient {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            keepalive: REALTIME_KEEPALIVE,
        }
    }

    pub async fn connect(
        &self,
        config: RealtimeSessionConfig,
        extra_headers: HeaderMap,
        default_headers: HeaderMap,
    ) -> Result<RealtimeWebsocketConnection, ApiError> {
        let ws_url = websocket_url_from_api_url(
            self.provider.base_url.as_str(),
            self.provider.query_params.as_ref(),
            config.model.as_deref(),
            config.event_parser,
            config.session_mode,
        )?;
        self.connect_realtime_websocket_url(ws_url, config, extra_headers, default_headers)
            .await
    }

    async fn connect_realtime_websocket_url(
        &self,
        ws_url: Url,
        config: RealtimeSessionConfig,
        extra_headers: HeaderMap,
        default_headers: HeaderMap,
    ) -> Result<RealtimeWebsocketConnection, ApiError> {
        let headers = merge_request_headers(
            &self.provider.headers,
            with_session_id_header(extra_headers, config.session_id.as_deref())?,
            default_headers,
        );
        let (writer, frames) = open_realtime_websocket(&ws_url, headers, self.keepalive).await?;
        let connection = RealtimeWebsocketConnection {
            events: RealtimeWebsocketEvents {
                maintenance: Arc::clone(&writer.maintenance),
                frames,
                event_parser: config.event_parser,
            },
            writer,
        };
        {
            debug!(
                session_id = config.session_id.as_deref().unwrap_or("<none>"),
                "realtime websocket sending session.update"
            );
            connection.writer.send_session_update(&config).await?;
        }
        Ok(connection)
    }
}

fn map_realtime_websocket_connect_error(err: WsError) -> ApiError {
    match err {
        WsError::Http(response) => ApiError::Api {
            status: response.status(),
            message: "realtime websocket handshake failed".to_string(),
        },
        err => ApiError::Stream(format!("failed to connect realtime websocket: {err}")),
    }
}

fn merge_request_headers(
    provider_headers: &HeaderMap,
    extra_headers: HeaderMap,
    default_headers: HeaderMap,
) -> HeaderMap {
    let mut headers = provider_headers.clone();
    headers.extend(extra_headers);
    for (name, value) in &default_headers {
        if let http::header::Entry::Vacant(entry) = headers.entry(name) {
            entry.insert(value.clone());
        }
    }
    headers
}

fn with_session_id_header(
    mut headers: HeaderMap,
    session_id: Option<&str>,
) -> Result<HeaderMap, ApiError> {
    let Some(session_id) = session_id else {
        return Ok(headers);
    };
    headers.insert(
        "x-session-id",
        HeaderValue::from_str(session_id).map_err(|err| {
            ApiError::Stream(format!("invalid realtime session id header: {err}"))
        })?,
    );
    Ok(headers)
}

fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
}

fn websocket_url_from_api_url(
    api_url: &str,
    query_params: Option<&HashMap<String, String>>,
    model: Option<&str>,
    event_parser: RealtimeEventParser,
    _session_mode: RealtimeSessionMode,
) -> Result<Url, ApiError> {
    let mut url = Url::parse(api_url)
        .map_err(|err| ApiError::Stream(format!("failed to parse realtime api_url: {err}")))?;

    normalize_realtime_path(&mut url, event_parser);

    match url.scheme() {
        "ws" | "wss" => {}
        "http" | "https" => {
            let scheme = if url.scheme() == "http" { "ws" } else { "wss" };
            let _ = url.set_scheme(scheme);
        }
        scheme => {
            return Err(ApiError::Stream(format!(
                "unsupported realtime api_url scheme: {scheme}"
            )));
        }
    }

    let intent = websocket_intent();
    let has_extra_query_params = query_params.is_some_and(|query_params| {
        query_params
            .iter()
            .any(|(key, _)| key != "intent" && !(key == "model" && model.is_some()))
    });
    if intent.is_some() || model.is_some() || has_extra_query_params {
        let mut query = url.query_pairs_mut();
        if let Some(intent) = intent {
            query.append_pair("intent", intent);
        }
        if let Some(model) = model {
            query.append_pair("model", model);
        }
        if let Some(query_params) = query_params {
            for (key, value) in query_params {
                if key == "intent" || (key == "model" && model.is_some()) {
                    continue;
                }
                query.append_pair(key, value);
            }
        }
    }

    Ok(url)
}

fn normalize_realtime_path(url: &mut Url, _event_parser: RealtimeEventParser) {
    let path = url.path().to_string();
    if path.is_empty() || path == "/" {
        url.set_path("/v1/realtime");
        return;
    }

    if path.ends_with("/realtime") {
        return;
    }

    if path.ends_with("/realtime/") {
        url.set_path(path.trim_end_matches('/'));
        return;
    }

    if path.ends_with("/v1") {
        url.set_path(&format!("{path}/realtime"));
        return;
    }

    if path.ends_with("/v1/") {
        url.set_path(&format!("{path}realtime"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use codex_protocol::protocol::RealtimeInputMode;
    use codex_protocol::protocol::RealtimeVoice;
    use http::HeaderValue;
    use http::StatusCode;
    use pretty_assertions::assert_eq;
    use serde_json::Value;
    use serde_json::json;
    use std::collections::HashMap;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn websocket_handshake_error_preserves_http_status() {
        let response = http::Response::builder()
            .status(StatusCode::GONE)
            .body(None)
            .expect("build response");

        assert!(matches!(
            map_realtime_websocket_connect_error(WsError::Http(Box::new(response))),
            ApiError::Api {
                status: StatusCode::GONE,
                ..
            }
        ));
    }

    #[test]
    fn merge_request_headers_matches_http_precedence() {
        let mut provider_headers = HeaderMap::new();
        provider_headers.insert(
            "originator",
            HeaderValue::from_static("provider-originator"),
        );
        provider_headers.insert("x-priority", HeaderValue::from_static("provider"));

        let mut extra_headers = HeaderMap::new();
        extra_headers.insert("x-priority", HeaderValue::from_static("extra"));

        let mut default_headers = HeaderMap::new();
        default_headers.insert("originator", HeaderValue::from_static("default-originator"));
        default_headers.insert("x-priority", HeaderValue::from_static("default"));
        default_headers.insert("x-default-only", HeaderValue::from_static("default-only"));

        let merged = merge_request_headers(&provider_headers, extra_headers, default_headers);

        assert_eq!(
            merged.get("originator"),
            Some(&HeaderValue::from_static("provider-originator"))
        );
        assert_eq!(
            merged.get("x-priority"),
            Some(&HeaderValue::from_static("extra"))
        );
        assert_eq!(
            merged.get("x-default-only"),
            Some(&HeaderValue::from_static("default-only"))
        );
    }

    #[test]
    fn websocket_url_from_http_base_defaults_to_ws_path() {
        let url = websocket_url_from_api_url(
            "http://127.0.0.1:8011",
            /*query_params*/ None,
            /*model*/ None,
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(url.as_str(), "ws://127.0.0.1:8011/v1/realtime");
    }

    #[test]
    fn websocket_url_from_ws_base_defaults_to_ws_path() {
        let url = websocket_url_from_api_url(
            "wss://example.com",
            /*query_params*/ None,
            Some("realtime-test-model"),
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(
            url.as_str(),
            "wss://example.com/v1/realtime?model=realtime-test-model"
        );
    }

    #[test]
    fn websocket_url_from_v1_base_appends_realtime_path() {
        let url = websocket_url_from_api_url(
            "https://api.openai.com/v1",
            /*query_params*/ None,
            Some("snapshot"),
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(
            url.as_str(),
            "wss://api.openai.com/v1/realtime?model=snapshot"
        );
    }

    #[test]
    fn websocket_url_from_nested_v1_base_appends_realtime_path() {
        let url = websocket_url_from_api_url(
            "https://example.com/openai/v1",
            /*query_params*/ None,
            Some("snapshot"),
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(
            url.as_str(),
            "wss://example.com/openai/v1/realtime?model=snapshot"
        );
    }

    #[test]
    fn websocket_url_preserves_existing_realtime_path_and_extra_query_params() {
        let url = websocket_url_from_api_url(
            "https://example.com/v1/realtime?foo=bar",
            Some(&HashMap::from([
                ("trace".to_string(), "1".to_string()),
                ("intent".to_string(), "ignored".to_string()),
            ])),
            Some("snapshot"),
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(
            url.as_str(),
            "wss://example.com/v1/realtime?foo=bar&model=snapshot&trace=1"
        );
    }

    #[test]
    fn websocket_url_omits_intent_for_realtime_v2_conversational_mode() {
        let url = websocket_url_from_api_url(
            "https://example.com/v1/realtime?foo=bar",
            Some(&HashMap::from([
                ("trace".to_string(), "1".to_string()),
                ("intent".to_string(), "ignored".to_string()),
            ])),
            Some("snapshot"),
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Conversational,
        )
        .expect("build ws url");
        assert_eq!(
            url.as_str(),
            "wss://example.com/v1/realtime?foo=bar&model=snapshot&trace=1"
        );
    }

    #[test]
    fn websocket_url_omits_intent_for_realtime_v2_transcription_mode() {
        let url = websocket_url_from_api_url(
            "https://example.com",
            /*query_params*/ None,
            /*model*/ None,
            RealtimeEventParser::RealtimeV2,
            RealtimeSessionMode::Transcription,
        )
        .expect("build ws url");
        assert_eq!(url.as_str(), "wss://example.com/v1/realtime");
    }

    #[tokio::test]
    async fn realtime_v2_session_update_includes_silence_tool_and_output_items() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");

            let first = ws
                .next()
                .await
                .expect("first msg")
                .expect("first msg ok")
                .into_text()
                .expect("text");
            let first_json: Value = serde_json::from_str(&first).expect("json");
            assert_eq!(first_json["type"], "session.update");
            assert_eq!(
                first_json["session"]["type"],
                Value::String("realtime".to_string())
            );
            assert_eq!(first_json["session"]["output_modalities"], json!(["audio"]));
            assert_eq!(
                first_json["session"]["audio"]["input"]["format"],
                json!({
                    "type": "audio/pcm",
                    "rate": 24_000,
                })
            );
            assert_eq!(
                first_json["session"]["audio"]["input"]["noise_reduction"],
                json!({
                    "type": "near_field",
                })
            );
            assert_eq!(
                first_json["session"]["audio"]["input"]["transcription"],
                json!({
                    "model": "gpt-transcribe",
                })
            );
            assert_eq!(
                first_json["session"]["audio"]["input"]["turn_detection"],
                json!({
                    "type": "server_vad",
                    "interrupt_response": true,
                    "create_response": true,
                    "silence_duration_ms": 500,
                })
            );
            assert_eq!(
                first_json["session"]["audio"]["output"]["format"],
                json!({
                    "type": "audio/pcm",
                    "rate": 24_000,
                })
            );
            assert_eq!(
                first_json["session"]["audio"]["output"]["voice"],
                Value::String("cedar".to_string())
            );
            assert_eq!(
                first_json["session"]["tools"][0]["type"],
                Value::String("function".to_string())
            );
            assert_eq!(
                first_json["session"]["tools"][0]["name"],
                Value::String("remain_silent".to_string())
            );
            assert_eq!(
                first_json["session"]["tools"][0]["parameters"]["properties"],
                json!({})
            );
            assert_eq!(
                first_json["session"]["tool_choice"],
                Value::String("auto".to_string())
            );

            ws.send(Message::Text(
                json!({
                    "type": "session.updated",
                    "session": {"id": "sess_v2", "instructions": "backend prompt"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send session.updated");
        });

        let provider = Provider {
            name: "test".to_string(),
            base_url: format!("http://{addr}"),
            query_params: Some(HashMap::new()),
            headers: HeaderMap::new(),
            retry: crate::provider::RetryConfig {
                max_attempts: 1,
                base_delay: Duration::from_millis(1),
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(5),
        };
        let client = RealtimeWebsocketClient::new(provider);
        let connection = client
            .connect(
                RealtimeSessionConfig {
                    tools: Vec::new(),
                    instructions: "backend prompt".to_string(),
                    model: Some("realtime-test-model".to_string()),
                    session_id: Some("conv_1".to_string()),
                    event_parser: RealtimeEventParser::RealtimeV2,
                    session_mode: RealtimeSessionMode::Conversational,
                    output_modality: RealtimeOutputModality::Audio,
                    voice: RealtimeVoice::Cedar,
                    input_mode: RealtimeInputMode::AlwaysListening,
                    transcription_model: None,
                },
                HeaderMap::new(),
                HeaderMap::new(),
            )
            .await
            .expect("connect");

        let created = connection
            .events()
            .next_event()
            .await
            .expect("next event")
            .expect("event");
        assert_eq!(
            created,
            VoiceEvent::SessionUpdated {
                instructions: Some("backend prompt".to_string()),
                expires_at: None,
            }
        );

        connection.writer().close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn transcription_mode_session_update_omits_output_audio_and_instructions() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");

            let first = ws
                .next()
                .await
                .expect("first msg")
                .expect("first msg ok")
                .into_text()
                .expect("text");
            let first_json: Value = serde_json::from_str(&first).expect("json");
            assert_eq!(first_json["type"], "session.update");
            assert_eq!(
                first_json["session"]["type"],
                Value::String("transcription".to_string())
            );
            assert!(first_json["session"].get("instructions").is_none());
            assert_eq!(
                first_json["session"]["audio"]["input"]["transcription"],
                json!({
                    "model": "gpt-transcribe",
                })
            );
            assert!(first_json["session"]["audio"].get("output").is_none());
            assert!(first_json["session"].get("tools").is_none());

            ws.send(Message::Text(
                json!({
                    "type": "session.updated",
                    "session": {"id": "sess_transcription"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send session.updated");

            let second = ws
                .next()
                .await
                .expect("second msg")
                .expect("second msg ok")
                .into_text()
                .expect("text");
            let second_json: Value = serde_json::from_str(&second).expect("json");
            assert_eq!(second_json["type"], "input_audio_buffer.append");
        });

        let provider = Provider {
            name: "test".to_string(),
            base_url: format!("http://{addr}"),
            query_params: Some(HashMap::new()),
            headers: HeaderMap::new(),
            retry: crate::provider::RetryConfig {
                max_attempts: 1,
                base_delay: Duration::from_millis(1),
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(5),
        };
        let client = RealtimeWebsocketClient::new(provider);
        let connection = client
            .connect(
                RealtimeSessionConfig {
                    tools: Vec::new(),
                    instructions: "backend prompt".to_string(),
                    model: Some("realtime-test-model".to_string()),
                    session_id: Some("conv_1".to_string()),
                    event_parser: RealtimeEventParser::RealtimeV2,
                    session_mode: RealtimeSessionMode::Transcription,
                    output_modality: RealtimeOutputModality::Audio,
                    voice: RealtimeVoice::Marin,
                    input_mode: RealtimeInputMode::AlwaysListening,
                    transcription_model: None,
                },
                HeaderMap::new(),
                HeaderMap::new(),
            )
            .await
            .expect("connect");

        let created = connection
            .events()
            .next_event()
            .await
            .expect("next event")
            .expect("event");
        assert_eq!(
            created,
            VoiceEvent::SessionUpdated {
                instructions: None,
                expires_at: None,
            }
        );

        connection
            .writer()
            .send_payload(json!({"type": "input_audio_buffer.append", "audio": "AQID"}).to_string())
            .await
            .expect("send audio");

        connection.writer().close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn send_does_not_block_while_next_event_waits_for_inbound_data() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");

            let first = ws
                .next()
                .await
                .expect("first msg")
                .expect("first msg ok")
                .into_text()
                .expect("text");
            let first_json: Value = serde_json::from_str(&first).expect("json");
            assert_eq!(first_json["type"], "session.update");

            let second = ws
                .next()
                .await
                .expect("second msg")
                .expect("second msg ok")
                .into_text()
                .expect("text");
            let second_json: Value = serde_json::from_str(&second).expect("json");
            assert_eq!(second_json["type"], "input_audio_buffer.append");

            ws.send(Message::Text(
                json!({
                    "type": "session.updated",
                    "session": {"id": "sess_after_send", "instructions": "backend prompt"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send session.updated");
        });

        let provider = Provider {
            name: "test".to_string(),
            base_url: format!("http://{addr}"),
            query_params: Some(HashMap::new()),
            headers: HeaderMap::new(),
            retry: crate::provider::RetryConfig {
                max_attempts: 1,
                base_delay: Duration::from_millis(1),
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(5),
        };
        let client = RealtimeWebsocketClient::new(provider);
        let connection = client
            .connect(
                RealtimeSessionConfig {
                    tools: Vec::new(),
                    instructions: "backend prompt".to_string(),
                    model: Some("realtime-test-model".to_string()),
                    session_id: Some("conv_1".to_string()),
                    event_parser: RealtimeEventParser::RealtimeV2,
                    session_mode: RealtimeSessionMode::Conversational,
                    output_modality: RealtimeOutputModality::Audio,
                    voice: RealtimeVoice::Cove,
                    input_mode: RealtimeInputMode::AlwaysListening,
                    transcription_model: None,
                },
                HeaderMap::new(),
                HeaderMap::new(),
            )
            .await
            .expect("connect");

        let (writer, events) = (connection.writer(), connection.events());
        let (send_result, next_result) = tokio::join!(
            async {
                tokio::time::timeout(
                    Duration::from_millis(200),
                    writer.send_payload(
                        json!({"type": "input_audio_buffer.append", "audio": "AQID"}).to_string(),
                    ),
                )
                .await
            },
            events.next_event()
        );

        send_result
            .expect("send should not block on next_event")
            .expect("send audio");
        let next_event = next_result.expect("next event").expect("event");
        assert_eq!(
            next_event,
            VoiceEvent::SessionUpdated {
                instructions: Some("backend prompt".to_string()),
                expires_at: None,
            }
        );

        connection.writer().close().await.expect("close");
        server.await.expect("server task");
    }

    /// Short keepalive values: a ping every 100 ms, answered within 100 ms.
    const TEST_KEEPALIVE: RealtimeKeepalive = RealtimeKeepalive {
        interval: Duration::from_millis(100),
        timeout: Duration::from_millis(100),
    };
    /// Well past one keepalive deadline, so a test fails rather than hangs.
    const KEEPALIVE_DETECTION_LIMIT: Duration = Duration::from_secs(2);

    async fn connect_with_keepalive(
        addr: std::net::SocketAddr,
        keepalive: RealtimeKeepalive,
    ) -> RealtimeWebsocketConnection {
        let provider = Provider {
            name: "test".to_string(),
            base_url: format!("http://{addr}"),
            query_params: Some(HashMap::new()),
            headers: HeaderMap::new(),
            retry: crate::provider::RetryConfig {
                max_attempts: 1,
                base_delay: Duration::from_millis(1),
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(5),
        };
        RealtimeWebsocketClient {
            provider,
            keepalive,
        }
        .connect(
            RealtimeSessionConfig {
                tools: Vec::new(),
                instructions: "backend prompt".to_string(),
                model: Some("realtime-test-model".to_string()),
                session_id: Some("conv_1".to_string()),
                event_parser: RealtimeEventParser::RealtimeV2,
                session_mode: RealtimeSessionMode::Conversational,
                output_modality: RealtimeOutputModality::Audio,
                voice: RealtimeVoice::Cove,
                input_mode: RealtimeInputMode::AlwaysListening,
                transcription_model: None,
            },
            HeaderMap::new(),
            HeaderMap::new(),
        )
        .await
        .expect("connect")
    }

    async fn assert_keepalive_failure(connection: &RealtimeWebsocketConnection) {
        let event =
            tokio::time::timeout(KEEPALIVE_DETECTION_LIMIT, connection.events().next_event())
                .await
                .expect("the lost connection is reported");
        match event {
            Err(ApiError::Stream(message)) => assert!(
                message.contains("keepalive ping timeout"),
                "unexpected error: {message}"
            ),
            other => panic!("expected a keepalive failure, got {other:?}"),
        }
    }

    /// Accepts one connection and reads its session update, then stops reading: pings stay
    /// unanswered, and writes back up once the buffers are full. Held until `release`.
    async fn silent_peer(listener: TcpListener, release: oneshot::Receiver<()>) {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut ws = accept_async(stream).await.expect("accept ws");
        let _session_update = ws.next().await.expect("first msg").expect("first msg ok");
        let _ = release.await;
    }

    #[tokio::test]
    async fn a_peer_that_stops_answering_pings_ends_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let (release, released) = oneshot::channel();
        let server = tokio::spawn(silent_peer(listener, released));

        let connection = connect_with_keepalive(addr, TEST_KEEPALIVE).await;
        assert_keepalive_failure(&connection).await;

        let _ = release.send(());
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn a_peer_that_answers_pings_keeps_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");
            // Reading answers each ping with its own payload.
            let mut pings = 0;
            while let Some(Ok(message)) = ws.next().await {
                if matches!(message, Message::Ping(_)) {
                    pings += 1;
                }
            }
            pings
        });

        let connection = connect_with_keepalive(addr, TEST_KEEPALIVE).await;
        let quiet = tokio::time::timeout(
            TEST_KEEPALIVE.interval * 10,
            connection.events().next_event(),
        )
        .await;
        assert!(quiet.is_err(), "the connection ended: {quiet:?}");

        connection.writer().close().await.expect("close");
        let pings = server.await.expect("server task");
        assert!(pings >= 3, "only {pings} pings were answered");
    }

    #[tokio::test]
    async fn events_are_read_while_a_write_is_blocked() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let (send_event, event_sent) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");
            let _session_update = ws.next().await.expect("first msg").expect("first msg ok");
            // It stops reading, so the client's writes back up, then sends an event.
            let _ = event_sent.await;
            ws.send(Message::Text(
                json!({
                    "type": "session.updated",
                    "session": {"id": "sess_during_write", "instructions": "backend prompt"}
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send session.updated");
            ws
        });

        // No keepalive ping during the test.
        let connection = connect_with_keepalive(
            addr,
            RealtimeKeepalive {
                interval: Duration::from_secs(60),
                timeout: Duration::from_secs(60),
            },
        )
        .await;
        let writer = connection.writer();
        let (blocked_tx, mut blocked_rx) = mpsc::channel::<()>(1);
        let audio = tokio::spawn(async move {
            let frame = json!({"type": "input_audio_buffer.append", "audio": "A".repeat(1 << 20)})
                .to_string();
            loop {
                let send = writer.send_payload(frame.clone());
                tokio::pin!(send);
                if tokio::time::timeout(Duration::from_millis(200), &mut send)
                    .await
                    .is_err()
                {
                    // This write is blocked; it stays in flight while the event arrives.
                    let _ = blocked_tx.send(()).await;
                    let _ = send.await;
                    return;
                }
            }
        });
        blocked_rx.recv().await.expect("a write blocks");
        let _ = send_event.send(());

        let event =
            tokio::time::timeout(KEEPALIVE_DETECTION_LIMIT, connection.events().next_event())
                .await
                .expect("the event is read during the blocked write")
                .expect("event");
        assert_eq!(
            event,
            Some(VoiceEvent::SessionUpdated {
                instructions: Some("backend prompt".to_string()),
                expires_at: None,
            })
        );

        audio.abort();
        let _ws = server.await.expect("server task");
    }

    #[tokio::test]
    async fn a_write_stuck_past_its_deadline_ends_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let (release, released) = oneshot::channel();
        let server = tokio::spawn(silent_peer(listener, released));

        // No ping during the test: only the write deadline can end the connection.
        let keepalive = RealtimeKeepalive {
            interval: Duration::from_secs(60),
            timeout: Duration::from_millis(200),
        };
        let connection = connect_with_keepalive(addr, keepalive).await;
        let writer = connection.writer();
        let audio = tokio::spawn(async move {
            let frame = json!({"type": "input_audio_buffer.append", "audio": "A".repeat(1 << 20)})
                .to_string();
            while writer.send_payload(frame.clone()).await.is_ok() {}
        });

        let event =
            tokio::time::timeout(KEEPALIVE_DETECTION_LIMIT, connection.events().next_event())
                .await
                .expect("the lost connection is reported");
        match event {
            Err(ApiError::Stream(message)) => assert!(
                message.contains("write timed out"),
                "unexpected error: {message}"
            ),
            other => panic!("expected a write timeout, got {other:?}"),
        }
        tokio::time::timeout(KEEPALIVE_DETECTION_LIMIT, audio)
            .await
            .expect("the stuck send fails")
            .expect("audio task");

        let _ = release.send(());
        server.await.expect("server task");
    }

    /// The events logged on this thread, each as its level and message.
    #[derive(Clone, Default)]
    struct LoggedEvents(Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>);

    impl LoggedEvents {
        fn take(&self) -> Vec<(tracing::Level, String)> {
            std::mem::take(
                &mut *self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        }
    }

    impl tracing::Subscriber for LoggedEvents {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            struct Message<'a>(&'a mut String);
            impl tracing::field::Visit for Message<'_> {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        *self.0 = format!("{value:?}");
                    }
                }
            }
            let mut message = String::new();
            event.record(&mut Message(&mut message));
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((*event.metadata().level(), message));
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[tokio::test]
    async fn an_unrequested_close_frame_is_logged_with_its_reason() {
        let logged = LoggedEvents::default();
        let _guard = tracing::subscriber::set_default(logged.clone());
        let key = "sk-voice-key";
        let reason = format!("Session closed for idleness ({key})\u{1b}[31m");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let sent_reason = reason.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("accept ws");
            ws.close(Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: sent_reason.into(),
            }))
            .await
            .expect("close");
            while let Some(Ok(_)) = ws.next().await {}
        });

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {key}")).expect("header"),
        );
        let url = Url::parse(&format!("ws://{addr}/v1/realtime")).expect("url");
        let (_writer, frames) = open_realtime_websocket(&url, headers, TEST_KEEPALIVE)
            .await
            .expect("connect");
        let frame = tokio::time::timeout(KEEPALIVE_DETECTION_LIMIT, frames.next_frame())
            .await
            .expect("the close arrives")
            .expect("a clean close");
        assert!(frame.is_none(), "the connection stays open");
        server.await.expect("server task");

        // The adapter reads the provider's own words; the log has them without the key or
        // control characters.
        assert_eq!(frames.close_reason(), Some(reason));
        let logged = logged.take();
        let warnings = logged
            .iter()
            .filter(|(level, _)| *level == tracing::Level::WARN)
            .map(|(_, message)| message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            warnings,
            vec![
                "realtime websocket closed by the provider: code=Some(1000) \
                 reason=\"Session closed for idleness ([REDACTED])\\u{1b}[31m\""
            ]
        );
        assert!(
            logged.iter().all(|(_, message)| !message.contains(key)),
            "the key was logged: {logged:?}"
        );
    }
}
