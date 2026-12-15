//! Pausing everything from a client: `pause/set` pauses the work in flight and resumes it,
//! `pause/read` reports the switch, every client hears each change as `pause/changed`, and new
//! work a client asks for waits while everything is paused.

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_mock_responses_server_sequence;
use codex_app_server_protocol::Delegation;
use codex_app_server_protocol::DelegationListResponse;
use codex_app_server_protocol::DelegationStatus;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::Pause;
use codex_app_server_protocol::PauseChangedNotification;
use codex_app_server_protocol::PauseReadResponse;
use codex_app_server_protocol::PauseSetResponse;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::UserInput as V2UserInput;
use codex_core::ScheduledTask;
use codex_executor::Authority;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus as RecordStatus;
use codex_executor::DelegationStore;
use codex_executor::Strategy;
use codex_protocol::ThreadId;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::process::Child;
use tokio::process::Command;
use tokio::time::timeout;

use super::connection_handling_websocket::WsClient;
use super::connection_handling_websocket::connect_websocket;
use super::connection_handling_websocket::read_notification_for_method;
use super::connection_handling_websocket::read_response_for_id;
use super::connection_handling_websocket::send_initialize_request;
use super::connection_handling_websocket::send_request;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const HOUR: i64 = 3_600_000;
const PAUSED_REFUSAL: &str = "JT is paused; new work is on hold until you resume everything.";

/// A stand-in ACP agent: each prompt gets one message back; a prompt starting `Run ` first asks
/// permission to run it and waits for the answer.
const STAND_IN_AGENT: &str = r#"
import json
import sys


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    params = message.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {
            "protocolVersion": 1, "agentCapabilities": {}, "authMethods": [],
            "agentInfo": {"name": "stand-in", "version": "1"}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "stand-in-session"}})
    elif method == "session/prompt":
        text = "".join(block.get("text", "") for block in params.get("prompt", []))
        first_line = text.splitlines()[0] if text else ""
        if first_line.startswith("Run "):
            send({"jsonrpc": "2.0", "id": "permission-1", "method": "session/request_permission",
                  "params": {"sessionId": "stand-in-session",
                             "toolCall": {"toolCallId": "call-1", "title": first_line,
                                          "rawInput": {"command": first_line[4:].split()}},
                             "options": [
                                 {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                                 {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}})
            for answer in sys.stdin:
                reply = json.loads(answer)
                if reply.get("id") == "permission-1" and "method" not in reply:
                    break
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "stand-in-session",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": f"Done: {first_line}"}}}})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id,
              "error": {"code": -32601, "message": f"unknown method {method}"}})
"#;

fn write_executable(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The app-server's binary in a folder of its own, with a stand-in Codex adapter in the
/// `executors` folder beside it, where JT carries its adapters.
fn server_with_stand_in_codex() -> Result<(TempDir, PathBuf)> {
    let folder = TempDir::new()?;
    let program = codex_utils_cargo_bin::cargo_bin("codex-app-server")?;
    let staged = folder.path().join("codex-app-server");
    std::fs::hard_link(&program, &staged)
        .or_else(|_| std::fs::copy(&program, &staged).map(|_| ()))?;
    let executors = folder.path().join("executors");
    std::fs::create_dir(&executors)?;
    let agent = executors.join("stand_in_agent.py");
    std::fs::write(&agent, STAND_IN_AGENT)?;
    write_executable(
        &executors.join("codex-acp"),
        &format!("#!/bin/sh\nexec python3 -I '{}'\n", agent.display()),
    )?;
    // A carried adapter runs a Codex; the stand-in never starts it.
    write_executable(&executors.join("codex"), "#!/bin/sh\nexit 1\n")?;
    Ok((folder, staged))
}

/// `program` serving clients over a WebSocket on loopback, for the data folder `codex_home`.
async fn listening(program: &Path, codex_home: &Path) -> Result<(Child, SocketAddr)> {
    let address = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let child = Command::new(program)
        .arg("--listen")
        .arg(format!("ws://{address}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("CODEX_HOME", codex_home)
        .env("RUST_LOG", "warn")
        .kill_on_drop(true)
        .spawn()
        .context("start the app-server")?;
    Ok((child, address))
}

/// A client of the server at `address`, initialized as `name`.
async fn client(address: SocketAddr, name: &str) -> Result<WsClient> {
    let mut client = connect_websocket(address).await?;
    send_initialize_request(&mut client, /*id*/ 0, name).await?;
    read_response_for_id(&mut client, /*id*/ 0).await?;
    Ok(client)
}

/// The answer to `method` with `params`, sent by `client` as request `id`.
async fn ask<T: DeserializeOwned>(
    client: &mut WsClient,
    id: i64,
    method: &str,
    params: Value,
) -> Result<T> {
    send_request(client, method, id, Some(params)).await?;
    let response = read_response_for_id(client, id).await?;
    serde_json::from_value(response.result).with_context(|| format!("the answer to {method}"))
}

/// The first `pause/changed` `client` hears that `wanted` accepts.
async fn heard(
    client: &mut WsClient,
    wanted: impl Fn(&Option<Pause>) -> bool,
) -> Result<Option<Pause>> {
    timeout(DEFAULT_TIMEOUT, async {
        loop {
            let notification = read_notification_for_method(client, "pause/changed").await?;
            let changed: PauseChangedNotification =
                serde_json::from_value(notification.params.context("its params")?)?;
            if wanted(&changed.pause) {
                return anyhow::Ok(changed.pause);
            }
        }
    })
    .await?
}

/// The first delegation `client` lists that `done` accepts, asking from request id `id` on.
async fn delegation_when(
    client: &mut WsClient,
    id: &mut i64,
    done: impl Fn(&Delegation) -> bool,
) -> Result<Delegation> {
    timeout(DEFAULT_TIMEOUT, async {
        loop {
            *id += 1;
            let listed: DelegationListResponse =
                ask(client, *id, "delegation/list", json!({})).await?;
            if let Some(delegation) = listed.data.into_iter().find(|listed| done(listed)) {
                return anyhow::Ok(delegation);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

/// Saves an hourly task made an hour ago, so its first run came due a second ago: it asks the
/// user before it runs `ls`, so it waits for them.
fn save_due_task(codex_home: &Path) -> Result<()> {
    let cwd = codex_home.join("work");
    std::fs::create_dir_all(&cwd)?;
    let task = ScheduledTask {
        instruction: "Run ls".to_string(),
        executor: "codex".to_string(),
        app: None,
        browser: None,
        cwd,
        attachments: Vec::new(),
        conversation_id: ThreadId::new().to_string(),
        authority: Authority::AskUser,
        goal: None,
    };
    let job = Job::new(
        "Run ls every hour".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Task {
            task: serde_json::to_value(&task)?,
        },
        codex_inbox::now_millis() - HOUR - 1_000,
    );
    JobStore::new(codex_home.join("schedules")).save(&job)?;
    Ok(())
}

#[tokio::test]
async fn pause_set_pauses_work_and_every_client_hears_it() -> Result<()> {
    let codex_home = TempDir::new()?;
    let (_install, program) = server_with_stand_in_codex()?;
    save_due_task(codex_home.path())?;
    let (_server, address) = listening(&program, codex_home.path()).await?;
    let mut hud = client(address, "hud").await?;
    let mut other = client(address, "other").await?;
    let mut id = 0;

    // The task waits for the user: work in flight.
    let waiting = delegation_when(&mut hud, &mut id, |delegation| {
        delegation.status == DelegationStatus::Waiting
    })
    .await?;

    let paused: PauseSetResponse = ask(
        &mut hud,
        100,
        "pause/set",
        json!({ "paused": true, "reason": "Out for lunch" }),
    )
    .await?;
    let other_heard = heard(&mut other, |pause| {
        pause
            .as_ref()
            .is_some_and(|pause| pause.paused_work == vec![waiting.id.clone()])
    })
    .await?;
    let paused_work =
        delegation_when(&mut hud, &mut id, |delegation| delegation.id == waiting.id).await?;
    let read: PauseReadResponse = ask(&mut other, 101, "pause/read", json!({})).await?;

    let resumed: PauseSetResponse =
        ask(&mut other, 102, "pause/set", json!({ "paused": false })).await?;
    let hud_heard_resume = heard(&mut hud, Option::is_none).await?;
    let went_on = delegation_when(&mut hud, &mut id, |delegation| {
        delegation.id == waiting.id && delegation.status != DelegationStatus::Paused
    })
    .await;

    let pause = paused.pause.clone().expect("everything paused");
    assert_eq!(
        (
            pause.reason.as_deref(),
            pause.paused_at.is_some(),
            pause.paused_work.clone(),
            paused.not_paused,
        ),
        (
            Some("Out for lunch"),
            true,
            vec![waiting.id.clone()],
            Vec::<String>::new(),
        )
    );
    assert_eq!(
        (
            other_heard,
            paused_work.status,
            read.pause,
            resumed,
            hud_heard_resume,
            went_on.is_ok(),
            codex_scheduler::is_paused(codex_home.path()),
        ),
        (
            Some(pause.clone()),
            DelegationStatus::Paused,
            Some(pause),
            PauseSetResponse {
                pause: None,
                not_paused: Vec::new(),
            },
            None,
            true,
            false,
        )
    );
    Ok(())
}

/// What `pause/read` answers `server`.
async fn read(server: &mut TestAppServer) -> Result<PauseReadResponse> {
    let request = server.send_request("pause/read", Some(json!({}))).await?;
    timeout(DEFAULT_TIMEOUT, server.read_response(request)).await?
}

#[tokio::test]
async fn pause_read_reports_the_state() -> Result<()> {
    let codex_home = TempDir::new()?;
    // Paused before JT started: the switch is kept in the data folder.
    codex_scheduler::pause(
        codex_home.path(),
        Some("Travelling"),
        /*now_ms*/ 1_800_000_000_000,
    )?;
    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let kept = read(&mut server).await?;
    let request = server
        .send_request("pause/set", Some(json!({ "paused": false })))
        .await?;
    let _: PauseSetResponse = timeout(DEFAULT_TIMEOUT, server.read_response(request)).await??;
    let running = read(&mut server).await?;
    // A file JT cannot read still pauses.
    std::fs::write(codex_home.path().join("paused"), "")?;
    let unreadable = read(&mut server).await?;

    assert_eq!(
        (kept.pause, running.pause, unreadable.pause),
        (
            Some(Pause {
                reason: Some("Travelling".to_string()),
                paused_at: Some(1_800_000_000),
                paused_work: Vec::new(),
            }),
            None,
            Some(Pause {
                reason: None,
                paused_at: None,
                paused_work: Vec::new(),
            }),
        )
    );
    Ok(())
}

/// A pause slow thinking makes on the user's word reaches the client as one from the HUD does.
#[tokio::test]
async fn a_pause_by_voice_is_heard_by_the_client() -> Result<()> {
    let model = create_mock_responses_server_sequence(vec![
        responses::sse(vec![
            responses::ev_response_created("resp-1"),
            responses::ev_function_call(
                "call-1",
                "manage_delegation",
                &json!({ "action": "pause_everything" }).to_string(),
            ),
            responses::ev_completed("resp-1"),
        ]),
        create_final_assistant_message_sse_response("Everything is paused.")?,
    ])
    .await;
    let codex_home = TempDir::new()?;
    MockResponsesConfig::new(&model.uri()).write(codex_home.path())?;
    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let ThreadStartResponse { thread, .. } =
        server.start_thread(ThreadStartParams::default()).await?;
    timeout(
        DEFAULT_TIMEOUT,
        server.start_turn_and_wait_for_completion(TurnStartParams {
            thread_id: thread.id,
            input: vec![V2UserInput::Text {
                text: "Pause everything.".to_string(),
                text_elements: Vec::new(),
            }],
            ..Default::default()
        }),
    )
    .await??;
    let changed: PauseChangedNotification =
        timeout(DEFAULT_TIMEOUT, server.read_notification("pause/changed")).await??;

    let pause = changed.pause.expect("everything paused");
    assert_eq!(
        (
            pause.reason,
            pause.paused_at.is_some(),
            pause.paused_work,
            codex_scheduler::is_paused(codex_home.path()),
        ),
        (None, true, Vec::<String>::new(), true)
    );
    Ok(())
}

/// A coding agent's retry is new work, which waits while everything is paused.
#[tokio::test]
async fn a_coding_agents_retry_is_refused_while_everything_is_paused() -> Result<()> {
    let codex_home = TempDir::new()?;
    let store = DelegationStore::new(codex_home.path().join("delegations"));
    let failed = DelegationRecord {
        conversation_id: Some(ThreadId::new().to_string()),
        status: RecordStatus::Failed,
        last_error: Some("the build broke".to_string()),
        ..DelegationRecord::new(
            "codex",
            codex_home.path().to_path_buf(),
            "Fix the build".to_string(),
            Strategy::Execute,
        )
    };
    store.save(&failed)?;
    codex_scheduler::pause(codex_home.path(), None, codex_inbox::now_millis())?;
    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;

    let request = server
        .send_request(
            "delegation/control",
            Some(json!({ "id": failed.id, "action": "retry", "expectedStatus": "failed" })),
        )
        .await?;
    let refused = timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(request)),
    )
    .await??;

    let kept = store.load(&failed.id)?.expect("the delegation is kept");
    assert_eq!(
        (refused.error.message.as_str(), kept.status, kept.attempt),
        (PAUSED_REFUSAL, RecordStatus::Failed, failed.attempt)
    );
    Ok(())
}
