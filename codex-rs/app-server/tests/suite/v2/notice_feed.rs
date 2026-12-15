use std::path::Path;
use std::time::Duration;

use anyhow::Context as _;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_mock_responses_server_sequence;
use codex_app_server_protocol::LocalClientRequest as ClientRequest;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::NoticeDelivery;
use codex_app_server_protocol::NoticeKind;
use codex_app_server_protocol::NoticeListResponse;
use codex_app_server_protocol::NoticeUpdatedNotification;
use codex_app_server_protocol::ThreadUnsubscribeParams;
use codex_app_server_protocol::ThreadUnsubscribeResponse;
use codex_app_server_protocol::UserInput as V2UserInput;
use codex_inbox::Delivery;
use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const HOUR: i64 = 3_600_000;

/// A stand-in Codex adapter: it says its last words, then ends its turn once `release` exists.
const STAND_IN_AGENT: &str = r#"
import json, sys, time
from pathlib import Path

RELEASE = Path(sys.argv[1])

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {
            "protocolVersion": 1, "agentCapabilities": {}, "authMethods": [],
            "agentInfo": {"name": "stand-in", "version": "1"}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "stand-in-session"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "stand-in-session",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "The build passes."}}}})
        deadline = time.monotonic() + 60
        while not RELEASE.exists():
            if time.monotonic() > deadline:
                raise TimeoutError("the test did not release the work")
            time.sleep(0.02)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id,
              "error": {"code": -32601, "message": f"unknown method {method}"}})
"#;

/// The app-server installed in `folder` with the stand-in Codex beside it, where the backend
/// finds the executors it carries.
fn install_with_stand_in_codex(folder: &Path, release: &Path) -> Result<std::path::PathBuf> {
    let program = codex_utils_cargo_bin::cargo_bin("codex-app-server")
        .context("should find binary for codex-app-server")?;
    let mut binaries = vec![program.clone()];
    if let Ok(host) = codex_utils_cargo_bin::cargo_bin("codex-code-mode-host") {
        binaries.push(host);
    }
    for binary in &binaries {
        let installed = folder.join(binary.file_name().context("a binary's name")?);
        std::fs::hard_link(binary, &installed)
            .or_else(|_| std::fs::copy(binary, &installed).map(|_| ()))
            .with_context(|| format!("install {}", binary.display()))?;
    }
    let executors = folder.join("executors");
    std::fs::create_dir(&executors)?;
    let agent = folder.join("stand_in_agent.py");
    std::fs::write(&agent, STAND_IN_AGENT)?;
    let adapter = executors.join("codex-acp");
    std::fs::write(
        &adapter,
        format!(
            "#!/bin/sh\nexec python3 -I '{}' '{}'\n",
            agent.display(),
            release.display()
        ),
    )?;
    // A carried adapter runs a Codex; the stand-in never starts it.
    let codex = executors.join("codex");
    std::fs::write(&codex, "#!/bin/sh\nexit 1\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for script in [&adapter, &codex] {
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(folder.join(program.file_name().context("the app-server's name")?))
}

/// An hourly watch of a page it cannot read, first due `due_in_ms` from now: its first failure
/// raises an item JT raises on its own, with no conversation and no model.
fn failing_watch(codex_home: &Path, due_in_ms: i64) -> Result<()> {
    let now = codex_inbox::now_millis();
    let job = Job::new(
        "Watch the shop".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "pageChange", "url": "http://127.0.0.1:9/" }),
        },
        now - HOUR + due_in_ms,
    );
    JobStore::new(codex_home.join("schedules")).save(&job)?;
    Ok(())
}

#[tokio::test]
async fn news_after_the_conversation_unloaded_reaches_the_inbox() -> Result<()> {
    let delegate = serde_json::to_string(&json!({
        "instruction": "Fix the build",
        "strategy": "execute",
    }))?;
    let server = create_mock_responses_server_sequence(vec![
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_function_call("call-1", "delegate", &delegate),
            responses::ev_completed("resp-1"),
        ]),
        create_final_assistant_message_sse_response("Codex is on it.")?,
    ])
    .await;
    let codex_home = TempDir::new()?;
    MockResponsesConfig::new(&server.uri())
        .with_sandbox_mode("danger-full-access")
        .with_root_config("thread_unload_delay_secs = 1")
        .write(codex_home.path())?;
    let install = TempDir::new()?;
    let release = install.path().join("release");
    let program = install_with_stand_in_codex(install.path(), &release)?;

    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .with_program(&program)
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let ThreadStartResponse { thread, .. } = mcp.start_thread(ThreadStartParams::default()).await?;
    let thread_id = thread.id;
    timeout(
        DEFAULT_TIMEOUT,
        mcp.start_turn_and_wait_for_completion(TurnStartParams {
            thread_id: thread_id.clone(),
            input: vec![V2UserInput::Text {
                text: "Please fix the build.".to_string(),
                text_elements: Vec::new(),
            }],
            ..Default::default()
        }),
    )
    .await??;

    // The client leaves the conversation, which unloads with its own listeners.
    let _: ThreadUnsubscribeResponse = mcp
        .request(|request_id| ClientRequest::ThreadUnsubscribe {
            request_id,
            params: ThreadUnsubscribeParams {
                thread_id: thread_id.clone(),
            },
        })
        .await?;
    timeout(
        DEFAULT_TIMEOUT,
        mcp.read_stream_until_notification_message("thread/closed"),
    )
    .await??;

    // Only then does the work finish.
    std::fs::write(&release, "")?;
    let notice = timeout(DEFAULT_TIMEOUT, async {
        loop {
            let updated: NoticeUpdatedNotification =
                mcp.read_notification("notice/updated").await?;
            if updated.notice.delivery == NoticeDelivery::Unheard {
                return anyhow::Ok(updated.notice);
            }
        }
    })
    .await??;

    assert_eq!(
        (
            notice.kind,
            notice.title.as_str(),
            notice.thread_id.as_deref(),
            notice.read,
        ),
        (
            NoticeKind::Finished,
            "Codex finished",
            Some(thread_id.as_str()),
            false
        )
    );
    assert!(notice.body.contains("The build passes."), "{notice:?}");
    assert!(notice.delegation_id.is_some(), "{notice:?}");
    Ok(())
}

#[tokio::test]
async fn an_item_raised_by_jt_is_listed_and_delivered() -> Result<()> {
    let codex_home = TempDir::new()?;
    // Due once the client below is connected, so it hears the item as it is raised.
    failing_watch(codex_home.path(), /*due_in_ms*/ 3_000)?;

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    // Raised, then given its delivery: no voice hears it, so it is unheard.
    let delivered = timeout(DEFAULT_TIMEOUT, async {
        loop {
            let updated: NoticeUpdatedNotification =
                server.read_notification("notice/updated").await?;
            if updated.notice.delivery == NoticeDelivery::Unheard {
                return anyhow::Ok(updated.notice);
            }
        }
    })
    .await??;
    let listed = server.send_request("notice/list", Some(json!({}))).await?;
    let listed: NoticeListResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(listed)).await??;

    assert_eq!(
        (
            delivered.kind,
            delivered.title.as_str(),
            delivered.thread_id.as_deref(),
            delivered.read,
        ),
        (NoticeKind::Attention, "Watch needs attention", None, false)
    );
    assert_eq!(listed.data, vec![delivered]);
    Ok(())
}

#[tokio::test]
async fn items_raised_with_no_client_wait_unheard() -> Result<()> {
    let codex_home = TempDir::new()?;
    failing_watch(codex_home.path(), /*due_in_ms*/ -1_000)?;

    // The backend runs with no client: nothing has connected to it yet.
    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build()
        .await?;
    let stored = timeout(DEFAULT_TIMEOUT, async {
        loop {
            let items = Inbox::open(codex_home.path().join("inbox")).list()?;
            if let Some(item) = items
                .into_iter()
                .find(|item| item.delivery == Delivery::Unheard)
            {
                return anyhow::Ok(item);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(
        (stored.kind, stored.read, stored.resolved),
        (ItemKind::Attention, false, false)
    );

    // A client that comes later finds it waiting.
    timeout(DEFAULT_TIMEOUT, server.initialize()).await??;
    let listed = server.send_request("notice/list", Some(json!({}))).await?;
    let listed: NoticeListResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(listed)).await??;
    assert_eq!(
        listed
            .data
            .iter()
            .map(|notice| (notice.id.as_str(), notice.delivery, notice.read))
            .collect::<Vec<_>>(),
        vec![(stored.id.as_str(), NoticeDelivery::Unheard, false)]
    );
    Ok(())
}
