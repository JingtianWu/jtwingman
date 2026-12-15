//! A connection that carries only what its admitted peer sends.
//!
//! A socket can outlive the process that opened it or be shared with others, so admitting the peer
//! once says nothing of who sends later. Whatever arrives is therefore passed on only after the
//! kernel has named its sender, and anyone but the admitted process ends the connection.

use std::io::Error;
use std::io::ErrorKind;
use std::io::Result as IoResult;
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::task::Context;
use std::task::Poll;
use std::task::ready;

use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::ReadBuf;

use super::peer::AdmittedPeer;

pub(crate) struct PeerStream<S> {
    stream: S,
    peer: AdmittedPeer,
    /// How much is still unread of what was sent before the peer was admitted, perhaps by a program
    /// the process has since replaced. A client may only have asked to connect by then, so nothing
    /// is answered until this is read, and the WebSocket handshake refuses anything after the request.
    sent_before_admission: usize,
}

impl<S> PeerStream<S> {
    pub(crate) fn new(stream: S, peer: AdmittedPeer) -> Self {
        Self {
            stream,
            sent_before_admission: peer.sent_before_admission,
            peer,
        }
    }
}

fn refused(why: &str) -> Error {
    Error::new(ErrorKind::PermissionDenied, why)
}

impl<S: AsyncRead + AsRawFd + Unpin> AsyncRead for PeerStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<IoResult<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        ready!(Pin::new(&mut this.stream).poll_read(cx, buf))?;
        let count = buf.filled().len() - before;
        // Asked after the bytes are taken, so that the answer covers whoever sent them.
        if count > 0 && !this.peer.may_have_sent(this.stream.as_raw_fd()) {
            buf.set_filled(before);
            return Poll::Ready(Err(refused("another process took over the connection")));
        }
        this.sent_before_admission = this.sent_before_admission.saturating_sub(count);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + AsRawFd + Unpin> AsyncWrite for PeerStream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<IoResult<usize>> {
        let this = self.get_mut();
        if this.sent_before_admission > 0 {
            return Poll::Ready(Err(refused("more than a request came before admission")));
        }
        // A process that has read from the connection is named as one that has sent.
        if !this.peer.may_have_sent(this.stream.as_raw_fd()) {
            return Poll::Ready(Err(refused("another process took over the connection")));
        }
        Pin::new(&mut this.stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<IoResult<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}
