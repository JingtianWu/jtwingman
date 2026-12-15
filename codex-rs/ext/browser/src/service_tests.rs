use std::path::Path;

use pretty_assertions::assert_eq;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

use super::BrowserRequestError;
use super::Endpoint;
use super::ServiceError;
use super::close_conversations;
use super::control_port;
use super::ensure;
use super::focus_tab;
use super::slot;
use crate::test_support::control_ports;
use crate::test_support::failing_service;
use crate::test_support::fake_service;
use crate::test_support::starts;

async fn ensure_running(codex_home: &Path, dir: &Path) -> Endpoint {
    ensure(codex_home, dir, None)
        .await
        .expect("service starts")
        .expect("browser on")
}

#[tokio::test]
async fn starts_one_service_per_data_folder_with_its_home_and_token() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), 4100);

    let first = ensure_running(codex_home.path(), dir.path()).await;
    let second = ensure_running(codex_home.path(), dir.path()).await;

    assert_eq!(first.port, 4100);
    assert_eq!(first.mcp_url(), "http://127.0.0.1:4100/mcp");
    assert_eq!(first, second);
    assert_eq!(first.token.len(), 64);
    let home = codex_home.path().join("browser");
    assert_eq!(
        starts(dir.path()),
        vec![(home.display().to_string(), first.token.clone())]
    );
    assert!(home.is_dir());
}

#[tokio::test]
async fn starts_the_carried_node_from_a_relative_service_directory() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let cwd = std::env::current_dir().expect("cwd");
    let dir = tempfile::tempdir_in(&cwd).expect("tempdir");
    fake_service(dir.path(), 4105);
    let relative = dir.path().strip_prefix(&cwd).expect("relative path");

    let endpoint = ensure_running(codex_home.path(), relative).await;

    assert_eq!(endpoint.port, 4105);
    assert_eq!(starts(dir.path()).len(), 1);
}

#[tokio::test]
#[expect(
    clippy::await_holding_invalid_type,
    reason = "the test kills the service its slot holds, as an exit would"
)]
async fn starts_the_service_again_with_the_same_token_once_it_has_exited() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), 4101);
    let first = ensure_running(codex_home.path(), dir.path()).await;

    {
        let slot = slot(codex_home.path());
        let mut slot = slot.lock().await;
        let running = slot.running.as_mut().expect("running");
        running.child.kill().await.expect("kill");
    }
    let second = ensure_running(codex_home.path(), dir.path()).await;

    assert_eq!(first, second);
    assert_eq!(starts(dir.path()).len(), 2);
}

#[tokio::test]
async fn stops_when_the_backend_lets_go_of_its_stdin() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), 4102);
    ensure_running(codex_home.path(), dir.path()).await;

    let mut running = slot(codex_home.path())
        .lock()
        .await
        .running
        .take()
        .expect("running");
    drop(running.child.stdin.take());
    let status = tokio::time::timeout(std::time::Duration::from_secs(10), running.child.wait())
        .await
        .expect("stops")
        .expect("status");
    assert!(status.success());
}

#[tokio::test]
async fn starts_nothing_when_the_browser_is_turned_off() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), 4103);
    let home = codex_home.path().join("browser");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::write(home.join("config.json"), r#"{"browser":{"enabled":false}}"#)
        .expect("write settings");

    let endpoint = ensure(codex_home.path(), dir.path(), None)
        .await
        .expect("no error");

    assert_eq!(endpoint, None);
    assert_eq!(starts(dir.path()), Vec::new());
}

#[tokio::test]
async fn waits_before_trying_a_failed_start_again() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    failing_service(dir.path());

    let first = ensure(codex_home.path(), dir.path(), None).await;
    assert!(matches!(first, Err(ServiceError::Exited)), "{first:?}");

    fake_service(dir.path(), 4104);
    let second = ensure(codex_home.path(), dir.path(), None).await;
    assert!(
        matches!(second, Err(ServiceError::Waiting(_))),
        "{second:?}"
    );
    assert_eq!(starts(dir.path()), Vec::new());
}

#[tokio::test]
async fn sends_archived_and_deleted_conversations_to_the_running_service() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), port);
    let endpoint = ensure_running(codex_home.path(), dir.path()).await;

    let request = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        while !request_complete(&request) {
            let read = stream.read(&mut buffer).await.expect("read");
            assert!(read > 0, "request ended early");
            request.extend_from_slice(&buffer[..read]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 12\r\n\r\n{\"closed\":1}")
            .await
            .expect("respond");
        String::from_utf8(request).expect("utf-8")
    });
    close_conversations(
        codex_home.path(),
        &["conversation-1".to_string(), "conversation-2".to_string()],
    )
    .await;

    let request = request.await.expect("request");
    let (head, body) = request.split_once("\r\n\r\n").expect("head and body");
    assert!(
        head.starts_with("POST /conversations/close HTTP/1.1"),
        "{head}"
    );
    let head = head.to_ascii_lowercase();
    assert!(
        head.contains(&format!("authorization: bearer {}", endpoint.token)),
        "{head}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).expect("json body"),
        serde_json::json!({ "conversations": ["conversation-1", "conversation-2"] })
    );
}

#[tokio::test]
async fn sends_nothing_when_no_service_is_running() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    close_conversations(codex_home.path(), &["conversation-1".to_string()]).await;
    assert!(super::existing_slot(codex_home.path()).is_none());
}

/// Answers the first request on `listener` with `status` and the JSON `body`, and returns the
/// request as received.
fn answer_once(
    listener: TcpListener,
    status: &'static str,
    body: serde_json::Value,
) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        while !request_complete(&request) {
            let read = stream.read(&mut buffer).await.expect("read");
            assert!(read > 0, "request ended early");
            request.extend_from_slice(&buffer[..read]);
        }
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("respond");
        String::from_utf8(request).expect("utf-8")
    })
}

#[tokio::test]
async fn brings_the_tab_a_conversation_used_last_to_the_front() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let codex_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), port);
    let endpoint = ensure_running(codex_home.path(), dir.path()).await;
    let request = answer_once(
        listener,
        "200 OK",
        serde_json::json!({ "ok": true, "targetId": "TAB-2" }),
    );

    let focused = focus_tab(codex_home.path(), "worker-thread-1")
        .await
        .expect("focused");

    assert_eq!(focused, "TAB-2");
    let request = request.await.expect("request");
    let (head, body) = request.split_once("\r\n\r\n").expect("head and body");
    assert!(head.starts_with("POST /tabs/focus HTTP/1.1"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains(&format!("authorization: bearer {}", endpoint.token)),
        "{head}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).expect("json body"),
        serde_json::json!({ "conversation": "worker-thread-1" })
    );
}

#[tokio::test]
async fn focuses_nothing_when_the_conversation_has_no_tab_or_no_service_runs() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let not_running = focus_tab(codex_home.path(), "worker-thread-1").await;
    assert!(
        matches!(not_running, Err(BrowserRequestError::NotRunning)),
        "{not_running:?}"
    );
    assert!(super::existing_slot(codex_home.path()).is_none());

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), port);
    ensure_running(codex_home.path(), dir.path()).await;
    let request = answer_once(
        listener,
        "404 Not Found",
        serde_json::json!({ "error": "This conversation has no open browser tab." }),
    );

    let refused = focus_tab(codex_home.path(), "worker-thread-1").await;
    request.await.expect("request");

    match refused {
        Err(BrowserRequestError::Refused { status, message }) => assert_eq!(
            (status, message.as_str()),
            (404, "This conversation has no open browser tab.")
        ),
        other => panic!("expected the service's refusal, got {other:?}"),
    }
}

fn request_complete(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    body.len() >= length
}

/// The control port a data folder's service keeps.
fn kept_port(codex_home: &Path) -> u16 {
    std::fs::read_to_string(codex_home.join("browser").join("control-port"))
        .expect("the kept control port")
        .trim()
        .parse()
        .expect("a port")
}

/// Two backends on two data folders, such as the installed JT beside a development one, each
/// have a browser: each folder's service gets its own block of ports and keeps it.
#[tokio::test]
async fn each_data_folder_gets_its_own_control_port_and_keeps_it() {
    let first_home = tempfile::tempdir().expect("tempdir");
    let second_home = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    fake_service(dir.path(), 4110);

    ensure_running(first_home.path(), dir.path()).await;
    let first = kept_port(first_home.path());
    // The first folder's service listens on its port while the second starts.
    let held = std::net::TcpListener::bind(("127.0.0.1", first)).expect("hold the port");
    ensure_running(second_home.path(), dir.path()).await;
    let second = kept_port(second_home.path());

    assert_eq!(control_ports(dir.path()), vec![first, second]);
    // Apart by a whole block: the control port and the hundred CDP ports from nine above it.
    assert!(first.abs_diff(second) >= 110, "{first} and {second}");

    // A folder keeps its port while it is free, and moves only when another process holds it.
    let first_service = first_home.path().join("browser");
    drop(held);
    assert_eq!(control_port(&first_service).expect("port"), first);
    let _held = std::net::TcpListener::bind(("127.0.0.1", first)).expect("hold the port");
    let moved = control_port(&first_service).expect("port");
    assert_ne!(moved, first);
    assert_eq!(kept_port(first_home.path()), moved);
}
