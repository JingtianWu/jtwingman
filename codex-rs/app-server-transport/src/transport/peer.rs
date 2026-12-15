//! Which program is on the other end of the backend's Unix socket.
//!
//! The answer comes from the kernel, which names the peer by audit token, and from the code signature
//! of the process so named. Nothing the client sends takes part. A backend signed by a team serves
//! that team's programs alone, and only JT.app among them counts as the user's own window. A backend
//! that no team signed, as a development build is, serves every process of its user as that window.
//! Whatever can't be established is refused.

#[cfg(unix)]
use std::os::fd::RawFd;
use std::sync::OnceLock;

use super::ConnectionOrigin;

/// The signing identifier of JT.app's main program, which is also its bundle identifier.
const JT_APP_IDENTIFIER: &str = "com.jtwingman.jt";

/// Who signed a program, and as what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signer {
    pub(crate) team: String,
    pub(crate) identifier: String,
}

/// What this backend's own signature says.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum OwnSignature {
    Team(String),
    /// None, or one that names no team.
    NoTeam,
    Unverifiable,
}

impl OwnSignature {
    /// Read once, so that replacing the backend's file later can't change the rule it runs under.
    fn of_this_process() -> &'static Self {
        static OWN: OnceLock<OwnSignature> = OnceLock::new();
        OWN.get_or_init(platform::own_signature)
    }
}

/// Decides which connecting processes the backend serves.
#[derive(Clone, Debug)]
pub(crate) struct PeerCheck {
    own: OwnSignature,
}

impl PeerCheck {
    /// The rule this backend's own signature calls for.
    pub(crate) fn of_this_process() -> Self {
        Self {
            own: OwnSignature::of_this_process().clone(),
        }
    }

    /// The rule of a backend signed by `team`.
    #[cfg(test)]
    pub(crate) fn of_team(team: &str) -> Self {
        Self {
            own: OwnSignature::Team(team.to_string()),
        }
    }

    /// The process connected to the socket `fd` and what it is served as, or `None` to refuse it.
    /// `fd` must stay open during the call, which may read the peer's program from disk.
    ///
    /// The kernel names the peer when asked, as the process that last used the other end. So it is
    /// asked again at the end: a peer that exited, executed another program or handed the socket on
    /// during the check is refused. `PeerStream` goes on asking for as long as the connection lasts.
    #[cfg(unix)]
    pub(crate) fn admits(&self, fd: RawFd) -> Option<AdmittedPeer> {
        if !platform::is_of_this_user(fd) {
            return None;
        }
        let token = platform::peer_token(fd).ok()?;
        // Counted once the token is known: what is sent from here on is sent by its process, or
        // changes the token.
        let sent_before_admission = platform::unread(fd)?;
        let origin = match &self.own {
            OwnSignature::Team(team) => admits(Some(team), || platform::signer_of(&token)),
            OwnSignature::NoTeam => admits(/*own_team*/ None, || None),
            OwnSignature::Unverifiable => None,
        }?;
        (platform::peer_token(fd).ok()? == token).then_some(AdmittedPeer {
            origin,
            token,
            sent_before_admission,
            heard_once_closed: self.own == OwnSignature::NoTeam
                || origin != ConnectionOrigin::JtApp,
        })
    }
}

/// A process the backend serves, as one run of one program.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdmittedPeer {
    pub(crate) origin: ConnectionOrigin,
    token: platform::AuditToken,
    /// The bytes that were waiting when the process was identified, which another may have sent.
    pub(super) sent_before_admission: usize,
    /// Whether to take what arrives once the other end is closed, when the kernel no longer names a
    /// sender. The relay closes right after its last line, and that line gains its sender nothing
    /// that running the relay wouldn't. What acts with JT.app's authority must have a known sender.
    pub(super) heard_once_closed: bool,
}

#[cfg(unix)]
impl AdmittedPeer {
    /// Whether this process is the last to have sent or read on the other end of the socket `fd`.
    ///
    /// The kernel names only the last one. If another process sends on the same socket and this one
    /// then uses it too before the answer is asked for, the other goes unseen. So JT.app must not
    /// share its connection, nor write to a socket it was started with.
    pub(super) fn may_have_sent(&self, fd: RawFd) -> bool {
        match platform::peer_token(fd) {
            Ok(token) => token == self.token,
            // Any other error means that the last sender has exited while someone else keeps the
            // other end open.
            Err(err) => err.kind() == std::io::ErrorKind::NotConnected && self.heard_once_closed,
        }
    }
}

/// The rule itself: what a backend of `own_team` serves a peer as. `peer_signer` gives the peer's
/// verified signer, and is asked only when the answer depends on it.
pub(crate) fn admits(
    own_team: Option<&str>,
    peer_signer: impl FnOnce() -> Option<Signer>,
) -> Option<ConnectionOrigin> {
    let Some(own_team) = own_team else {
        return Some(ConnectionOrigin::JtApp);
    };
    let Signer { team, identifier } = peer_signer()?;
    if team != own_team {
        None
    } else if identifier == JT_APP_IDENTIFIER {
        Some(ConnectionOrigin::JtApp)
    } else {
        Some(ConnectionOrigin::WebSocket)
    }
}

/// Whether JT.app can be told from other programs, so that only it acts for the user. False only
/// when this backend is known to have no team: one that can't verify its own signature keeps the
/// strict rule.
pub fn backend_is_team_signed() -> bool {
    *OwnSignature::of_this_process() != OwnSignature::NoTeam
}

#[cfg(target_os = "macos")]
#[path = "peer_macos.rs"]
mod platform;

/// Elsewhere JT has no signature to go by, so it takes no process for JT.app and serves none.
#[cfg(not(target_os = "macos"))]
mod platform {
    use super::OwnSignature;
    #[cfg(unix)]
    use super::RawFd;

    /// Never made.
    #[cfg(unix)]
    pub(super) type AuditToken = std::convert::Infallible;

    pub(super) fn own_signature() -> OwnSignature {
        OwnSignature::Unverifiable
    }

    #[cfg(unix)]
    pub(super) fn is_of_this_user(_fd: RawFd) -> bool {
        false
    }

    #[cfg(unix)]
    pub(super) fn peer_token(_fd: RawFd) -> std::io::Result<AuditToken> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    #[cfg(unix)]
    pub(super) fn unread(_fd: RawFd) -> Option<usize> {
        None
    }

    #[cfg(unix)]
    pub(super) fn signer_of(_token: &AuditToken) -> Option<super::Signer> {
        None
    }
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
