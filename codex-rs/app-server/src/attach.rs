//! The attach relay: JSON-RPC lines on stdin and stdout, carried to and from the backend
//! already running on a control socket (`--listen unix://`), one WebSocket text message per
//! line. Each relay is one connection; it ends when its client closes stdin or the backend
//! closes the connection, and never stops the backend.

use std::io::BufRead;

use anyhow::Context;
use codex_app_server_client::connect_unix_socket_endpoint;
use codex_utils_absolute_path::AbsolutePathBuf;
use futures::SinkExt;
use futures::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub(crate) async fn run(socket_path: AbsolutePathBuf) -> anyhow::Result<()> {
    let (_endpoint, websocket) = connect_unix_socket_endpoint(socket_path)
        .await
        .context("no backend answers")?;
    let (mut to_backend, mut from_backend) = websocket.split();

    // Lines are read on a thread of their own: Tokio's stdin cannot be cancelled, and would keep
    // the relay alive after the backend closed the connection.
    let (lines_tx, mut lines) = mpsc::channel::<std::io::Result<String>>(/*buffer*/ 1);
    std::thread::Builder::new()
        .name("attach-stdin".to_string())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                if lines_tx.blocking_send(line).is_err() {
                    break;
                }
            }
        })?;
    let mut stdout = tokio::io::stdout();

    loop {
        tokio::select! {
            line = lines.recv() => match line {
                Some(Ok(line)) => to_backend
                    .send(Message::Text(line.into()))
                    .await
                    .context("failed to send to the backend")?,
                Some(Err(error)) => return Err(error).context("failed to read stdin"),
                // The client left: close this connection; the backend keeps running.
                None => {
                    let _ = to_backend.close().await;
                    return Ok(());
                }
            },
            message = from_backend.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    stdout.write_all(text.as_bytes()).await?;
                    stdout.write_all(b"\n").await?;
                    stdout.flush().await?;
                }
                // The WebSocket layer answers pings itself.
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Binary(_))) => {
                    eprintln!("attach: dropping a binary message from the backend");
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(error)) => {
                    return Err(error).context("failed to read from the backend");
                }
            },
        }
    }
}
