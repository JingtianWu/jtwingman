use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;

use super::super::AdmittedPeer;
use super::super::ConnectionOrigin;
use super::super::PeerCheck;
use super::*;
use crate::transport::peer_stream::PeerStream;

const TEAM: &str = "C79XD5KS5F";
const SOCKET: &str = "JT_TEST_PEER_SOCKET";
/// What the program does once connected, if not just wait.
const ACT: &str = "JT_TEST_PEER_ACT";
/// Leaves the socket with a child that writes to it later, and becomes another program.
const HAND_ON: &str = "hand on";
/// Asks to connect and sends a message at once, and becomes another program.
const SPEAK_FIRST: &str = "speak first";
const REQUEST: &str = "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
/// A client's whole text message, "approve", under a mask of zeros.
const MESSAGE: &[u8] = b"\x81\x87\0\0\0\0approve";

/// A program connected to a socket of this test, stopped when dropped.
struct Peer {
    stream: UnixStream,
    program: Child,
    _dir: TempDir,
}

impl Peer {
    fn start(command: impl FnOnce(&Path) -> Command) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).expect("listen");
        listener.set_nonblocking(true).expect("nonblocking");
        let mut program = command(&socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("start the peer");
        let deadline = Instant::now() + Duration::from_secs(30);
        let stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            if Instant::now() > deadline {
                let _ = program.kill();
                panic!("the peer should connect");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        Self {
            stream,
            program,
            _dir: dir,
        }
    }

    /// `program`, a copy of this test's executable, running `connects_as_a_peer`.
    fn of_tests(program: &Path) -> Self {
        Self::start(|socket| {
            let mut command = Command::new(program);
            command
                .args([
                    "--exact",
                    "transport::peer::platform::tests::connects_as_a_peer",
                ])
                .env(SOCKET, socket);
            command
        })
    }

    /// This test's program doing `act`, once it has become `cat`, whose signature says so.
    fn replaced(act: &str) -> Self {
        let peer = Self::start(|socket| {
            let mut command = Command::new(this_test());
            command
                .args([
                    "--exact",
                    "transport::peer::platform::tests::connects_as_a_peer",
                ])
                .env(SOCKET, socket)
                .env(ACT, act);
            command
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while peer_code(peer.fd())
            .and_then(|code| claims(&code))
            .and_then(|claims| claims.identifier)
            .as_deref()
            != Some("com.apple.cat")
        {
            assert!(Instant::now() < deadline, "the peer should become cat");
            std::thread::sleep(Duration::from_millis(5));
        }
        peer
    }

    /// The connection as the backend serves it, once its peer is admitted.
    fn served(&self) -> PeerStream<tokio::net::UnixStream> {
        let stream = self.stream.try_clone().expect("clone the socket");
        served(stream)
    }

    /// A program that ships with macOS, signed by Apple and by no team.
    fn of_apple() -> Self {
        Self::start(|socket| {
            let mut command = Command::new("/usr/bin/nc");
            command.arg("-U").arg(socket);
            command
        })
    }

    fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    fn code(&self) -> SecCode {
        peer_code(self.fd()).expect("the peer's code")
    }

    fn stop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `stream` bound to the process on its other end, which this development build admits.
fn served(stream: UnixStream) -> PeerStream<tokio::net::UnixStream> {
    let peer = PeerCheck::of_this_process()
        .admits(stream.as_raw_fd())
        .expect("admitted");
    stream.set_nonblocking(true).expect("nonblocking");
    PeerStream::new(
        tokio::net::UnixStream::from_std(stream).expect("stream"),
        peer,
    )
}

fn this_test() -> std::path::PathBuf {
    std::env::current_exe().expect("this test's executable")
}

/// Not a check of its own: the program the other tests run as their peer. It connects and waits.
#[test]
fn connects_as_a_peer() {
    let Some(socket) = std::env::var_os(SOCKET) else {
        return;
    };
    let mut stream = UnixStream::connect(&socket).expect("connect");
    match std::env::var(ACT).as_deref() {
        Ok(HAND_ON) => {
            Command::new("/bin/sh")
                .args([
                    "-c",
                    r#"(until [ -e "$0" ]; do sleep 0.05; done; echo approve) &"#,
                ])
                .arg(Path::new(&socket).with_file_name("go"))
                .stdin(Stdio::null())
                .stdout(OwnedFd::from(stream.try_clone().expect("clone the socket")))
                .status()
                .expect("start the child");
        }
        Ok(SPEAK_FIRST) => {
            stream.write_all(REQUEST.as_bytes()).expect("ask");
            stream.write_all(MESSAGE).expect("send");
        }
        _ => {
            // Until the test that started it stops it or ends.
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            return;
        }
    }
    // The socket stays open in `cat`, which writes nothing until the test ends.
    let error = Command::new("/bin/cat")
        .stdout(OwnedFd::from(stream))
        .exec();
    panic!("{error}");
}

/// A development build has no team, so a backend of any team refuses it.
#[test]
fn a_peer_without_a_team_is_refused_by_a_signed_backend_and_served_by_a_development_one() {
    let peer = Peer::of_tests(&this_test());

    assert_eq!(
        (
            own_signature(),
            PeerCheck::of_team(TEAM).admits(peer.fd()),
            PeerCheck::of_this_process()
                .admits(peer.fd())
                .map(|peer| peer.origin),
        ),
        (OwnSignature::NoTeam, None, Some(ConnectionOrigin::JtApp))
    );
}

/// A valid signature is not enough: it must be the team's.
#[test]
fn a_peer_validly_signed_by_someone_else_is_refused() {
    let peer = Peer::of_apple();

    assert_eq!(
        (
            meets(&peer.code(), "anchor apple").is_ok(),
            PeerCheck::of_team(TEAM).admits(peer.fd()),
        ),
        (true, None)
    );
}

/// Anyone can sign a program of their own under JT.app's identifier.
#[test]
fn a_peer_that_only_takes_jts_identifier_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let program = dir.path().join("JT");
    std::fs::copy(this_test(), &program).expect("copy this test");
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--identifier", "com.jtwingman.jt"])
        .arg(&program)
        .output()
        .expect("run codesign");
    assert!(signed.status.success(), "{signed:?}");
    let peer = Peer::of_tests(&program);

    assert_eq!(
        (
            claims(&peer.code()),
            meets(&peer.code(), ANY_VALID_CODE).is_ok(),
            PeerCheck::of_team(TEAM).admits(peer.fd()),
        ),
        (
            Some(Claims {
                team: None,
                identifier: Some("com.jtwingman.jt".to_string()),
            }),
            true,
            None,
        )
    );
}

/// A running program whose file was swapped for a well-signed one gains nothing by it: its signature
/// no longer matches what runs.
#[test]
fn a_peer_whose_file_no_longer_matches_it_is_invalid() {
    let dir = tempfile::tempdir().expect("temp dir");
    let program = dir.path().join("peer");
    std::fs::copy(this_test(), &program).expect("copy this test");
    let peer = Peer::of_tests(&program);
    let valid_before = meets(&peer.code(), ANY_VALID_CODE).is_ok();
    let other = dir.path().join("other");
    std::fs::copy("/usr/bin/nc", &other).expect("copy nc");
    std::fs::rename(&other, &program).expect("swap the file");

    assert_eq!(
        (
            valid_before,
            meets(&peer.code(), ANY_VALID_CODE).is_ok(),
            meets(&peer.code(), "anchor apple").is_ok(),
            PeerCheck::of_team(TEAM).admits(peer.fd()),
        ),
        (true, false, false, None)
    );
}

/// A code object found for a process says nothing once that process is gone.
#[test]
fn a_peer_that_exits_during_the_check_is_refused() {
    let mut peer = Peer::of_apple();
    let token = peer_token(peer.fd()).expect("the peer's token");
    let code = peer.code();
    let valid_before = meets(&code, "anchor apple").is_ok();
    peer.stop();

    assert_eq!(
        (
            valid_before,
            meets(&code, "anchor apple").is_ok(),
            running_code(&token).is_some(),
            signer_of(&token),
            PeerCheck::of_team(TEAM).admits(peer.fd()),
        ),
        (true, false, false, None, None)
    );
}

#[test]
fn a_descriptor_that_is_no_connected_socket_is_refused() {
    let file = std::fs::File::open("/dev/null").expect("open");
    let unconnected = std::os::unix::net::UnixDatagram::unbound().expect("socket");
    let check = |fd| {
        (
            PeerCheck::of_team(TEAM).admits(fd),
            PeerCheck::of_this_process()
                .admits(fd)
                .map(|peer| peer.origin),
            peer_token(fd).ok(),
        )
    };

    assert_eq!(
        [-1, file.as_raw_fd(), unconnected.as_raw_fd()].map(check),
        [(None, None, None), (None, None, None), (None, None, None)]
    );
}

/// A program can connect, leave the socket with a child and become JT.app, here `cat`, before it is
/// checked. The child's first words end the connection, and are never passed on.
#[tokio::test]
async fn a_child_that_kept_the_socket_is_not_heard_as_the_program_its_parent_became() {
    let peer = Peer::replaced(HAND_ON);
    let mut stream = peer.served();
    std::fs::write(peer._dir.path().join("go"), "").expect("let the child speak");

    let mut received = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(30), stream.read_buf(&mut received))
        .await
        .expect("the child should speak");

    let answer = stream.write_all(b"answer").await;
    assert_eq!(
        (
            read.map_err(|err| err.kind()),
            received,
            answer.map_err(|err| err.kind()),
        ),
        (
            Err(std::io::ErrorKind::PermissionDenied),
            Vec::new(),
            Err(std::io::ErrorKind::PermissionDenied),
        )
    );
}

/// What a program sent before it became JT.app, here `cat`, is not JT.app's. The kernel can't tell,
/// so a message that came before admission is refused along with its connection.
#[tokio::test]
async fn a_message_sent_before_the_peer_was_replaced_is_not_heard() {
    let peer = Peer::replaced(SPEAK_FIRST);

    let upgraded = tokio_tungstenite::accept_async(peer.served()).await;

    assert!(upgraded.is_err());
}

/// The same when the request and the message are read apart: nothing is answered before both are.
#[tokio::test]
async fn nothing_is_answered_while_more_than_the_request_waits() {
    let peer = Peer::replaced(SPEAK_FIRST);
    let mut stream = peer.served();
    let mut request = vec![0; REQUEST.len()];
    stream.read_exact(&mut request).await.expect("the request");

    let answer = stream.write_all(b"answer").await;

    assert_eq!(
        (request, answer.map_err(|err| err.kind())),
        (
            REQUEST.as_bytes().to_vec(),
            Err(std::io::ErrorKind::PermissionDenied)
        )
    );
}

/// A client that stays the same process is served for as long as it likes, with messages of any size.
#[tokio::test]
async fn one_process_exchanges_many_messages() {
    let (ours, theirs) = UnixStream::pair().expect("socket pair");
    theirs.set_nonblocking(true).expect("nonblocking");
    let theirs = tokio::net::UnixStream::from_std(theirs).expect("stream");
    let server = tokio::spawn(async move {
        let mut websocket = tokio_tungstenite::accept_async(served(ours))
            .await
            .expect("upgrade");
        while let Some(Ok(message)) = websocket.next().await {
            if message.is_text() {
                websocket.send(message).await.expect("answer");
            }
        }
    });
    let (mut client, _) = tokio_tungstenite::client_async("ws://localhost/", theirs)
        .await
        .expect("connect");

    let mut answered = 0;
    for index in 0..5_000 {
        let size = if index % 500 == 0 { 300_000 } else { 100 };
        let message = Message::Text("m".repeat(size).into());
        client.send(message.clone()).await.expect("send");
        if client.next().await.expect("answer").expect("answer") == message {
            answered += 1;
        }
    }

    assert_eq!(answered, 5_000);
    client.close(None).await.expect("close");
    server.await.expect("server");
}

/// The relay ends right after its client's last line. That line still counts, except on a
/// connection with JT.app's authority, where a sender that can't be named is refused.
#[tokio::test]
async fn the_last_words_of_a_closed_connection_count_unless_they_would_be_jt_apps() {
    let mut heard = Vec::new();
    for heard_once_closed in [true, false] {
        let (ours, mut theirs) = UnixStream::pair().expect("socket pair");
        let peer = AdmittedPeer {
            heard_once_closed,
            ..PeerCheck::of_this_process()
                .admits(ours.as_raw_fd())
                .expect("admitted")
        };
        theirs.write_all(b"last").expect("send");
        drop(theirs);
        ours.set_nonblocking(true).expect("nonblocking");
        let ours = tokio::net::UnixStream::from_std(ours).expect("stream");
        let mut received = String::new();
        let read = PeerStream::new(ours, peer)
            .read_to_string(&mut received)
            .await;
        heard.push(read.map_err(|err| err.kind()));
    }

    assert_eq!(heard, [Ok(4), Err(std::io::ErrorKind::PermissionDenied)]);
}
