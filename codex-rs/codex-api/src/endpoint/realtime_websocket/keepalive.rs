use std::time::Duration;

use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Error as WsError;

/// Pings check a connection even while nothing is sent on it: a peer that stops answering is a
/// lost connection.
#[derive(Clone, Copy, Debug)]
pub(super) struct RealtimeKeepalive {
    /// From one ping to the next.
    pub(super) interval: Duration,
    /// How long a written ping waits for its pong, and the longest any write may take.
    pub(super) timeout: Duration,
}

pub(super) const REALTIME_KEEPALIVE: RealtimeKeepalive = RealtimeKeepalive {
    interval: Duration::from_secs(20),
    timeout: Duration::from_secs(20),
};

pub(super) fn keepalive_timeout_error() -> WsError {
    WsError::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "keepalive ping timeout",
    ))
}

pub(super) fn write_timeout_error() -> WsError {
    WsError::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "realtime websocket write timed out",
    ))
}

/// Tracks whether a WebSocket peer has acknowledged a keepalive ping.
pub(super) struct WebSocketPongWatchdog {
    timeout: Duration,
    deadline: Option<Instant>,
}

impl WebSocketPongWatchdog {
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            deadline: None,
        }
    }

    pub(super) fn ping_sent(&mut self, now: Instant) {
        self.deadline.get_or_insert(now + self.timeout);
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn write_deadline(&self, now: Instant) -> Instant {
        self.deadline.unwrap_or(now + self.timeout)
    }

    pub(super) fn received_pong(&mut self) {
        self.deadline = None;
    }
}

#[cfg(test)]
#[path = "keepalive_tests.rs"]
mod tests;
