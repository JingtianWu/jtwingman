use pretty_assertions::assert_eq;

use super::*;

/// A team-signed backend serves only its own team, and takes only JT.app itself for JT.app: not its
/// relay, which anyone may run. One that is not team signed, as a development build is, serves any
/// process of its user and cannot tell them apart.
#[test]
fn only_a_peer_of_the_backends_own_team_is_served_and_only_jt_app_as_itself() {
    let signed = |team: &str, identifier: &str| {
        let signer = Signer {
            team: team.to_string(),
            identifier: identifier.to_string(),
        };
        move || Some(signer)
    };
    let ours = Some("C79XD5KS5F");
    assert_eq!(
        [
            admits(ours, signed("C79XD5KS5F", "com.jtwingman.jt")),
            admits(ours, signed("C79XD5KS5F", "codex-app-server")),
            // Another team's app of the same name.
            admits(ours, signed("ABCDE12345", "com.jtwingman.jt")),
            // Unsigned, ad hoc, or gone since it connected.
            admits(ours, || None),
            admits(/*own*/ None, || None),
        ],
        [
            Some(ConnectionOrigin::JtApp),
            Some(ConnectionOrigin::WebSocket),
            None,
            None,
            Some(ConnectionOrigin::JtApp),
        ]
    );
}

/// The kernel names the peer: the other end of a socket pair is this very process.
#[cfg(target_os = "macos")]
#[test]
fn the_peer_is_the_process_on_the_other_end() {
    use std::os::fd::AsRawFd;

    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
    let peer = platform::peer_code(ours.as_raw_fd()).expect("the peer's code");
    let path = peer
        .path(security_framework::os::macos::code_signing::Flags::NONE)
        .ok()
        .and_then(|url| url.to_path());

    assert_eq!(
        path.map(|path| path.canonicalize().expect("peer path")),
        Some(
            std::env::current_exe()
                .and_then(|exe| exe.canonicalize())
                .expect("this test's executable")
        )
    );
}

/// Only the exact identifier is JT.app's; a program of the team named nearly so is another client.
#[test]
fn a_program_of_the_team_with_another_identifier_is_not_jt_app() {
    let origins = [
        "com.jtwingman.jt.helper",
        "com.jtwingman",
        "COM.JTWINGMAN.JT",
        "",
    ]
    .map(|name| {
        admits(Some("C79XD5KS5F"), || {
            Some(Signer {
                team: "C79XD5KS5F".to_string(),
                identifier: name.to_string(),
            })
        })
    });

    assert_eq!(origins, [Some(ConnectionOrigin::WebSocket); 4]);
}

#[cfg(unix)]
#[test]
fn a_backend_that_cannot_verify_itself_admits_no_process() {
    use std::os::fd::AsRawFd;

    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
    let peers = PeerCheck {
        own: OwnSignature::Unverifiable,
    };

    assert_eq!(peers.admits(ours.as_raw_fd()), None);
}
