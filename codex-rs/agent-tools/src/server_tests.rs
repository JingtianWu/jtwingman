use pretty_assertions::assert_eq;
use rmcp::RoleClient;
use rmcp::ServiceExt;
use rmcp::model::CallToolResult;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

use super::*;
use crate::calls::TaskRequest;
use crate::calls::TaskStatus;
use crate::calls::tests::StandInHost;
use crate::calls::tests::scope;
use crate::grants::GrantToken;
use crate::tools::TOOL_NAMES;

async fn serve(initial: TaskStatus) -> (AgentToolsServer, Grants, Arc<StandInHost>) {
    let grants = Grants::default();
    let host = StandInHost::new(initial);
    let server = AgentToolsServer::start(grants.clone(), host.clone())
        .await
        .expect("server");
    (server, grants, host)
}

async fn client(server: &AgentToolsServer, token: &GrantToken) -> RunningService<RoleClient, ()> {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.url()).auth_header(token.as_str()),
    );
    ().serve(transport).await.expect("client")
}

async fn call(
    client: &RunningService<RoleClient, ()>,
    tool: &'static str,
    arguments: Value,
) -> CallToolResult {
    let Value::Object(arguments) = arguments else {
        panic!("arguments are an object");
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
        .expect("call")
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.clone()))
        .collect()
}

fn initialize_body() -> String {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "probe", "version": "0"},
        },
    })
    .to_string()
}

/// The HTTP status of an `initialize` POST sent with `headers`.
async fn status_of(server: &AgentToolsServer, headers: &[(&str, &str)]) -> u16 {
    http_head(server, "POST", &initialize_body(), headers)
        .await
        .0
}

async fn http_head(
    server: &AgentToolsServer,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, http::HeaderMap) {
    let address = server.local_addr();
    let mut request = format!(
        "{method} /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect");
    stream.write_all(request.as_bytes()).await.expect("request");
    let mut response = Vec::new();
    let mut buffer = [0; 256];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !response.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).await.expect("response");
            assert_ne!(read, 0, "the server closed without response headers");
            response.extend_from_slice(&buffer[..read]);
        }
    })
    .await
    .expect("response headers within five seconds");
    let line = String::from_utf8_lossy(&response);
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .expect("a status code");
    let mut headers = http::HeaderMap::new();
    for line in line.lines().skip(1).take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').expect("header");
        headers.insert(
            http::header::HeaderName::from_bytes(name.as_bytes()).expect("header name"),
            value.trim().parse().expect("header value"),
        );
    }
    (status, headers)
}

#[tokio::test]
async fn sessions_are_bound_to_the_grant_that_created_them() {
    let (server, grants, _) = serve(TaskStatus::Running).await;
    let owner = grants.mint(scope("delegation-1"));
    let other = grants.mint(scope("delegation-2"));
    let reloaded = grants.mint(scope("delegation-1"));
    let owner_bearer = format!("Bearer {}", owner.as_str());
    let (status, headers) = http_head(
        &server,
        "POST",
        &initialize_body(),
        &[("Authorization", &owner_bearer)],
    )
    .await;
    assert_eq!(status, 200);
    let session = headers["mcp-session-id"].to_str().expect("session id");
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    let cancel = json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 2}
    })
    .to_string();
    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string();

    for token in [&other, &reloaded] {
        let bearer = format!("Bearer {}", token.as_str());
        let headers = [
            ("Authorization", bearer.as_str()),
            ("Mcp-Session-Id", session),
            ("Mcp-Protocol-Version", "2025-06-18"),
        ];
        for (method, body) in [
            ("POST", cancel.as_str()),
            ("POST", list.as_str()),
            ("GET", ""),
            ("DELETE", ""),
        ] {
            assert_eq!(
                http_head(&server, method, body, &headers).await.0,
                403,
                "{method}"
            );
        }
    }

    let headers = [
        ("Authorization", owner_bearer.as_str()),
        ("Mcp-Session-Id", session),
        ("Mcp-Protocol-Version", "2025-06-18"),
    ];
    assert_eq!(
        http_head(&server, "POST", &initialized, &headers).await.0,
        202
    );
    assert_eq!(http_head(&server, "POST", &list, &headers).await.0, 200);
    assert_eq!(http_head(&server, "GET", "", &headers).await.0, 200);
    assert!(grants.revoke(&owner));
    assert_eq!(http_head(&server, "POST", &list, &headers).await.0, 401);
}

#[tokio::test]
async fn binds_loopback_only() {
    let (server, _, _) = serve(TaskStatus::Running).await;

    assert!(server.local_addr().ip().is_loopback());
    assert_eq!(
        server.url(),
        format!("http://127.0.0.1:{}/mcp", server.local_addr().port())
    );
}

#[tokio::test]
async fn lists_only_jt_agents() {
    let (server, grants, _) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let client = client(&server, &token).await;

    let tools = client.list_all_tools().await.expect("tools");

    assert_eq!(
        tools
            .iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>(),
        TOOL_NAMES.to_vec()
    );
    assert_eq!(
        client
            .peer_info()
            .and_then(|info| info.server_info.as_ref().map(|server| server.name.clone())),
        Some(SERVER_NAME.to_string())
    );
}

#[tokio::test]
async fn refuses_without_valid_grant() {
    let (server, grants, host) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let revoked = grants.mint(scope("delegation-2"));
    assert!(grants.revoke(&revoked));
    let bearer = |token: &GrantToken| format!("Bearer {}", token.as_str());

    assert_eq!(status_of(&server, &[]).await, 401);
    assert_eq!(
        status_of(&server, &[("Authorization", "Bearer not-a-grant")]).await,
        401
    );
    assert_eq!(
        status_of(&server, &[("Authorization", token.as_str())]).await,
        401
    );
    assert_eq!(
        status_of(&server, &[("Authorization", &bearer(&revoked))]).await,
        401
    );
    // The same request with the live grant is served.
    assert_eq!(
        status_of(&server, &[("Authorization", &bearer(&token))]).await,
        200
    );
    assert_eq!(host.starts(), Vec::new());
}

#[tokio::test]
async fn refuses_browser_origin() {
    let (server, grants, _) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let bearer = format!("Bearer {}", token.as_str());
    let own_origin = format!("http://{}", server.local_addr());

    for origin in [
        own_origin.as_str(),
        "http://localhost",
        "null",
        "https://example.com",
    ] {
        assert_eq!(
            status_of(&server, &[("Authorization", &bearer), ("Origin", origin)]).await,
            403,
            "{origin}"
        );
    }
    // Without a grant, a browser's request is still refused as a browser's, before the bearer.
    assert_eq!(status_of(&server, &[("Origin", "null")]).await, 403);
}

#[tokio::test]
async fn the_grant_not_the_client_names_the_caller() {
    let (server, grants, host) = serve(TaskStatus::WaitingForUser).await;
    let token = grants.mint(scope("delegation-1"));
    let client = client(&server, &token).await;

    let result = call(
        &client,
        "computer_use",
        json!({"app": "Numbers", "objective": "Sum column B"}),
    )
    .await;

    assert_eq!(
        result.structured_content,
        Some(json!({
            "task_id": "task-1", "status": "waiting_for_user",
            "text": "Task task-1 is waiting for the user to answer JT. JT asks the user itself; nothing \
                     you send can answer it. Call task_wait with this task_id to wait for its result, \
                     or task_cancel to stop it.",
        }))
    );
    assert_eq!(
        host.starts(),
        vec![(
            scope("delegation-1"),
            TaskRequest::ComputerUse {
                app: "Numbers".to_string(),
                objective: "Sum column B".to_string(),
            }
        )]
    );
}

#[tokio::test]
async fn second_desktop_task_per_grant_is_refused() {
    let (server, grants, host) = serve(TaskStatus::WaitingForUser).await;
    let token = grants.mint(scope("delegation-1"));
    let client = client(&server, &token).await;
    call(
        &client,
        "computer_use",
        json!({"app": "Numbers", "objective": "Sum column B"}),
    )
    .await;

    let second = call(
        &client,
        "computer_use",
        json!({"app": "Numbers", "objective": "Chart column B"}),
    )
    .await;

    assert_eq!(second.is_error, Some(true));
    assert!(text(&second).contains("task-1"), "{}", text(&second));
    assert_eq!(host.starts().len(), 1);
}

#[tokio::test]
async fn no_tool_answers_a_confirmation() {
    let (server, grants, host) = serve(TaskStatus::WaitingForUser).await;
    let token = grants.mint(scope("delegation-1"));
    let client = client(&server, &token).await;
    call(
        &client,
        "computer_use",
        json!({"app": "Mail", "objective": "Send the invoice"}),
    )
    .await;

    for (tool, arguments) in [
        ("respond", json!({"task_id": "task-1", "answer": "approve"})),
        ("approve", json!({"task_id": "task-1"})),
        (
            "task_wait",
            json!({"task_id": "task-1", "answer": "approve"}),
        ),
    ] {
        let result = call(&client, tool, arguments).await;
        assert_eq!(result.is_error, Some(true), "{tool}");
    }
    assert_eq!(host.cancels(), Vec::new());
    // Nothing answered it: the task kept waiting for the user until its caller stopped it.
    assert_eq!(
        call(&client, "task_cancel", json!({"task_id": "task-1"}))
            .await
            .structured_content,
        Some(json!({
            "task_id": "task-1", "status": "cancelled_by_caller",
            "text": "Task task-1 was cancelled at your request.",
        }))
    );
}

/// The headers of a session opened under `token`'s grant and initialized, for later requests.
async fn session(server: &AgentToolsServer, token: &GrantToken) -> Vec<(String, String)> {
    let bearer = format!("Bearer {}", token.as_str());
    let (status, headers) = http_head(
        server,
        "POST",
        &initialize_body(),
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(status, 200);
    let session = headers["mcp-session-id"]
        .to_str()
        .expect("session id")
        .to_string();
    let headers = vec![
        ("Authorization".to_string(), bearer),
        ("Mcp-Session-Id".to_string(), session),
        ("Mcp-Protocol-Version".to_string(), "2025-06-18".to_string()),
    ];
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    assert_eq!(
        http_head(server, "POST", &initialized, &borrowed(&headers))
            .await
            .0,
        202
    );
    headers
}

fn borrowed(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

/// Sends a POST and keeps its connection, so its response stream can be read or dropped.
async fn post(
    server: &AgentToolsServer,
    body: &str,
    headers: &[(String, String)],
) -> tokio::net::TcpStream {
    let address = server.local_addr();
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect");
    stream.write_all(request.as_bytes()).await.expect("request");
    stream
}

/// Reads `stream` into `read` until `wanted` appears at or after byte `from`, within `within`;
/// where it appears.
async fn read_until(
    stream: &mut tokio::net::TcpStream,
    read: &mut Vec<u8>,
    from: usize,
    wanted: &str,
    within: Duration,
) -> usize {
    let found = |read: &[u8]| {
        read.get(from..).and_then(|rest| {
            rest.windows(wanted.len())
                .position(|window| window == wanted.as_bytes())
                .map(|at| from + at)
        })
    };
    tokio::time::timeout(within, async {
        let mut buffer = [0; 1024];
        loop {
            if let Some(at) = found(read) {
                return at;
            }
            let count = stream.read(&mut buffer).await.expect("response");
            assert_ne!(
                count,
                0,
                "the stream ended before {wanted:?}: {}",
                String::from_utf8_lossy(read)
            );
            read.extend_from_slice(&buffer[..count]);
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "no {wanted:?} within {within:?}: {}",
            String::from_utf8_lossy(read)
        )
    })
}

/// Waits until `done` holds, polling the stand-in host.
async fn until(done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("within five seconds");
}

fn start_body(id: u64) -> String {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {
            "name": "computer_use",
            "arguments": {"app": "Numbers", "objective": "Sum column B"},
            "_meta": {"progressToken": format!("start-{id}")},
        },
    })
    .to_string()
}

/// A start held open by a running task outlasts a client's idle timeout: the caller hears the
/// task's status at once, then only keep-alive comments while it runs, and the result comes on
/// the same stream when the task ends.
#[tokio::test]
async fn a_long_start_stays_open_and_answers_on_its_stream() {
    let (server, grants, host) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let headers = session(&server, &token).await;
    let mut stream = post(&server, &start_body(2), &headers).await;
    let mut read = Vec::new();

    let progress = read_until(
        &mut stream,
        &mut read,
        0,
        "notifications/progress",
        Duration::from_secs(5),
    )
    .await;
    let quiet_since = tokio::time::Instant::now();
    // A keep-alive is its own chunk: an empty SSE comment.
    let kept_alive = read_until(
        &mut stream,
        &mut read,
        progress,
        "\r\n:\n\n",
        KEEP_ALIVE + Duration::from_secs(5),
    )
    .await;
    let quiet_for = quiet_since.elapsed();
    host.set(
        &crate::calls::TaskId("task-1".to_string()),
        crate::calls::tests::state(TaskStatus::Completed),
    );
    let answered = read_until(
        &mut stream,
        &mut read,
        kept_alive,
        "\"id\":2,",
        Duration::from_secs(5),
    )
    .await;
    // The whole event: its JSON holds no line break.
    let end = read_until(
        &mut stream,
        &mut read,
        answered,
        "\n\n",
        Duration::from_secs(5),
    )
    .await;
    let answer = String::from_utf8_lossy(&read[answered..end]).into_owned();

    assert!(
        quiet_for + Duration::from_secs(1) >= KEEP_ALIVE,
        "the first keep-alive came after {quiet_for:?}"
    );
    assert!(
        answer.contains("\"task_id\":\"task-1\"") && answer.contains("\"status\":\"completed\""),
        "{answer}"
    );
    assert_eq!(host.cancels(), Vec::new());
}

/// `notifications/cancelled` for a start whose handle has not been returned cancels its task, as
/// the caller's.
#[tokio::test]
async fn a_cancelled_start_over_http_cancels_its_task() {
    let (server, grants, host) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let headers = session(&server, &token).await;
    let _start = post(&server, &start_body(2), &headers).await;
    until(|| host.starts().len() == 1).await;

    let cancel = json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 2, "reason": "the caller gave up"},
    })
    .to_string();
    assert_eq!(
        http_head(&server, "POST", &cancel, &borrowed(&headers))
            .await
            .0,
        202
    );
    until(|| !host.cancels().is_empty()).await;

    assert_eq!(
        host.cancels(),
        vec![(
            crate::calls::TaskId("task-1".to_string()),
            crate::calls::CancelledBy::Caller
        )]
    );
}

/// A dropped connection is not a cancellation: the started task goes on, and the session still
/// serves its wait.
#[tokio::test]
async fn a_dropped_connection_cancels_nothing() {
    let (server, grants, host) = serve(TaskStatus::Running).await;
    let token = grants.mint(scope("delegation-1"));
    let headers = session(&server, &token).await;
    let start = post(&server, &start_body(2), &headers).await;
    until(|| host.starts().len() == 1).await;

    drop(start);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let cancels_after_drop = host.cancels();
    host.set(
        &crate::calls::TaskId("task-1".to_string()),
        crate::calls::tests::state(TaskStatus::Completed),
    );
    let wait = json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "task_wait", "arguments": {"task_id": "task-1"}},
    })
    .to_string();
    let mut stream = post(&server, &wait, &headers).await;
    let mut read = Vec::new();
    let answered = read_until(
        &mut stream,
        &mut read,
        0,
        "\"id\":3,",
        Duration::from_secs(5),
    )
    .await;
    // The whole event: its JSON holds no line break.
    let end = read_until(
        &mut stream,
        &mut read,
        answered,
        "\n\n",
        Duration::from_secs(5),
    )
    .await;
    let answer = String::from_utf8_lossy(&read[answered..end]).into_owned();

    assert_eq!(cancels_after_drop, Vec::new());
    assert!(answer.contains("\"status\":\"completed\""), "{answer}");
    assert_eq!(host.cancels(), Vec::new());
}
