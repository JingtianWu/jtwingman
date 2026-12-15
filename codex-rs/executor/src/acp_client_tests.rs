use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::protocol::ContentBlock;
use crate::protocol::RequestPermissionResponse;
use crate::protocol::SessionUpdate;
use crate::protocol::StopReason;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

fn stand_in(log: &std::path::Path) -> AgentLaunch {
    AgentLaunch {
        program: PathBuf::from("python3"),
        args: vec![
            "-I".to_string(),
            codex_utils_cargo_bin::find_resource!("tests/stand_in_agent.py")
                .expect("stand-in agent")
                .display()
                .to_string(),
        ],
        env: BTreeMap::from([("STAND_IN_LOG".to_string(), log.display().to_string())]),
    }
}

fn text(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::text(text)]
}

/// The agent's message text so far, in order.
fn message_text(events: &mut mpsc::UnboundedReceiver<AgentEvent>) -> Vec<String> {
    let mut texts = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AgentEvent::Update(notification) = event
            && let SessionUpdate::AgentMessage(Some(text)) = notification.update
        {
            texts.push(text);
        }
    }
    texts
}

struct Started {
    client: AcpClient,
    events: mpsc::UnboundedReceiver<AgentEvent>,
    log: tempfile::NamedTempFile,
}

async fn start(credentials: &[&str]) -> Started {
    let log = tempfile::NamedTempFile::new().expect("log");
    let (events_tx, events) = mpsc::unbounded_channel();
    let credentials = credentials
        .iter()
        .map(|method| (method.to_string(), "secret".to_string()))
        .collect();
    let client = timeout(
        WAIT,
        AcpClient::start(stand_in(log.path()), &credentials, events_tx),
    )
    .await
    .expect("started in time")
    .expect("started");
    Started {
        client,
        events,
        log,
    }
}

fn methods(log: &tempfile::NamedTempFile) -> Vec<String> {
    std::fs::read_to_string(log.path())
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn the_agent_receives_only_its_launch_environment() {
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    let log = tempfile::NamedTempFile::new().expect("log");
    let mut launch = stand_in(log.path());
    let agent = launch.args.pop().expect("stand-in path");
    launch.args = vec![
        "-I".to_string(),
        "-c".to_string(),
        "import os, runpy, sys\nassert 'CARGO_PKG_NAME' not in os.environ\nassert os.environ['CODEX_HOME'] == '/executor-home'\nrunpy.run_path(sys.argv[1], run_name='__main__')".to_string(),
        agent,
    ];
    launch
        .env
        .insert("CODEX_HOME".to_string(), "/executor-home".to_string());
    let (events_tx, _events) = mpsc::unbounded_channel();
    let _client = timeout(WAIT, AcpClient::start(launch, &BTreeMap::new(), events_tx))
        .await
        .expect("started in time")
        .expect("only the launch environment reached the agent");
    assert_eq!(methods(&log), vec!["initialize".to_string()]);
}

#[tokio::test]
async fn a_prompt_streams_the_agents_work_and_ends_its_turn() {
    let mut started = start(&["stand-in-key"]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let response = timeout(
        WAIT,
        started
            .client
            .prompt(session.session_id, text("Fix the build")),
    )
    .await
    .expect("in time")
    .expect("prompt");
    assert_eq!(
        (
            response.stop_reason,
            message_text(&mut started.events),
            methods(&started.log),
            started.client.supports_load_session(),
        ),
        (
            StopReason::EndTurn,
            vec!["Working on: Fix the build".to_string()],
            vec![
                "initialize".to_string(),
                "authenticate".to_string(),
                "session/new".to_string(),
                "session/prompt".to_string(),
            ],
            true,
        )
    );
}

#[tokio::test]
async fn without_a_credential_the_agent_keeps_its_own_sign_in() {
    let started = start(&[]).await;
    assert_eq!(methods(&started.log), vec!["initialize".to_string()]);
}

#[tokio::test]
async fn normalized_credential_names_authenticate() {
    let started = start(&["STAND_IN_KEY"]).await;
    assert_eq!(methods(&started.log), vec!["initialize", "authenticate"]);
}

#[tokio::test]
async fn blank_credentials_do_not_trigger_authentication() {
    let log = tempfile::NamedTempFile::new().expect("log");
    let (events_tx, _events) = mpsc::unbounded_channel();
    let credentials = BTreeMap::from([("stand-in-key".into(), " \t".into())]);
    let _client = timeout(
        WAIT,
        AcpClient::start(stand_in(log.path()), &credentials, events_tx),
    )
    .await
    .expect("started in time")
    .expect("started");
    assert_eq!(methods(&log), vec!["initialize"]);
}

async fn answer_permission(
    events: &mut mpsc::UnboundedReceiver<AgentEvent>,
    response: Option<RequestPermissionResponse>,
) {
    loop {
        let event = timeout(WAIT, events.recv())
            .await
            .expect("in time")
            .expect("event");
        if let AgentEvent::Permission(request) = event {
            assert_eq!(request.request.tool_call.tool_call_id.as_str(), "call-1");
            if let Some(response) = response {
                request.respond(response);
            }
            return;
        }
    }
}

#[tokio::test]
async fn a_permission_request_waits_for_jts_answer() {
    let mut started = start(&[]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let prompt = started
        .client
        .prompt(session.session_id.clone(), text("approve the test run"));
    let answer = answer_permission(
        &mut started.events,
        Some(RequestPermissionResponse::selected("allow")),
    );
    let (response, ()) = timeout(WAIT, async { tokio::join!(prompt, answer) })
        .await
        .expect("in time");
    assert_eq!(response.expect("prompt").stop_reason, StopReason::EndTurn);
    assert_eq!(
        message_text(&mut started.events).last().map(String::as_str),
        Some("Permission: allow")
    );
}

#[tokio::test]
async fn a_permission_request_jt_drops_is_answered_cancelled() {
    let mut started = start(&[]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let prompt = started
        .client
        .prompt(session.session_id.clone(), text("approve the test run"));
    let (response, ()) = timeout(WAIT, async {
        tokio::join!(prompt, answer_permission(&mut started.events, None))
    })
    .await
    .expect("in time");
    assert_eq!(response.expect("prompt").stop_reason, StopReason::EndTurn);
    assert_eq!(
        message_text(&mut started.events).last().map(String::as_str),
        Some("Permission: cancelled")
    );
}

#[tokio::test]
async fn cancel_ends_a_running_turn() {
    let started = start(&[]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let prompt = started
        .client
        .prompt(session.session_id.clone(), text("wait for me"));
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        started
            .client
            .cancel(session.session_id.clone())
            .expect("cancel");
    };
    let (response, ()) = timeout(WAIT, async { tokio::join!(prompt, cancel) })
        .await
        .expect("in time");
    assert_eq!(response.expect("prompt").stop_reason, StopReason::Cancelled);
}

#[tokio::test]
async fn sessions_load_and_take_modes_options_and_extensions() {
    let mut started = start(&[]).await;
    let session_id = crate::protocol::SessionId::new("stand-in-session");
    started
        .client
        .load_session(session_id.clone(), std::env::temp_dir(), Vec::new())
        .await
        .expect("load");
    started
        .client
        .set_mode(session_id.clone(), "plan".to_string())
        .await
        .expect("mode");
    started
        .client
        .set_config_option(session_id.clone(), "fast".to_string(), true)
        .await
        .expect("option");
    let goal = started
        .client
        .extension(
            "_session/goal",
            serde_json::json!({ "sessionId": "stand-in-session", "action": "set", "objective": "Ship it" }),
        )
        .await
        .expect("goal");
    assert_eq!(
        (
            goal["goal"]["objective"].clone(),
            message_text(&mut started.events)
        ),
        (
            serde_json::json!("Ship it"),
            vec!["Earlier work.".to_string()]
        )
    );
}

#[tokio::test]
async fn an_agent_that_exits_reports_why() {
    let mut started = start(&[]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let prompt = timeout(
        WAIT,
        started.client.prompt(session.session_id, text("crash now")),
    )
    .await
    .expect("in time");
    assert!(prompt.is_err());
    let closed = loop {
        match timeout(WAIT, started.events.recv())
            .await
            .expect("in time")
            .expect("event")
        {
            AgentEvent::Closed { error } => break error,
            _ => continue,
        }
    };
    assert!(
        closed
            .as_deref()
            .is_some_and(|error| error.contains("stand-in agent crashed")),
        "{closed:?}"
    );
    let result = timeout(
        WAIT,
        started.client.new_session(std::env::temp_dir(), Vec::new()),
    )
    .await
    .expect("requests after closure fail immediately");
    assert!(matches!(
        result,
        Err(AcpClientError::Protocol(RpcError::Closed))
    ));
}

#[tokio::test]
async fn a_missing_program_does_not_start() {
    let (events_tx, _events) = mpsc::unbounded_channel();
    let launch = AgentLaunch {
        program: PathBuf::from("/nonexistent/agent"),
        args: Vec::new(),
        env: BTreeMap::new(),
    };
    let result = timeout(WAIT, AcpClient::start(launch, &BTreeMap::new(), events_tx))
        .await
        .expect("in time");
    assert!(result.is_err());
}

#[tokio::test]
async fn closed_stdout_or_an_exited_launcher_ends_requests() {
    for script in [
        "import os, time; os.close(1); time.sleep(30)",
        "import os, time; child = os.fork(); time.sleep(30) if child == 0 else os._exit(0)",
    ] {
        let (events_tx, _events) = mpsc::unbounded_channel();
        let launch = AgentLaunch {
            program: PathBuf::from("python3"),
            args: vec!["-I".into(), "-c".into(), script.into()],
            env: BTreeMap::new(),
        };
        let result = timeout(WAIT, AcpClient::start(launch, &BTreeMap::new(), events_tx))
            .await
            .expect("closed transport ends startup");
        assert!(matches!(
            result,
            Err(AcpClientError::Protocol(RpcError::Closed))
        ));
    }
}

#[tokio::test]
async fn a_broken_input_pipe_ends_waiting_requests() {
    let (events_tx, _events) = mpsc::unbounded_channel();
    let script = "import json, os, sys, time; request = json.loads(sys.stdin.readline()); \
        os.close(0); print(json.dumps({'jsonrpc': '2.0', 'id': request['id'], \
        'result': {'protocolVersion': 1}}), flush=True); time.sleep(30)";
    let launch = AgentLaunch {
        program: PathBuf::from("python3"),
        args: vec!["-I".into(), "-c".into(), script.into()],
        env: BTreeMap::new(),
    };
    let client = timeout(WAIT, AcpClient::start(launch, &BTreeMap::new(), events_tx))
        .await
        .expect("initialized in time")
        .expect("initialized");
    let result = timeout(WAIT, client.new_session(std::env::temp_dir(), Vec::new()))
        .await
        .expect("failed write ends request");
    assert!(matches!(
        result,
        Err(AcpClientError::Protocol(RpcError::Closed))
    ));
}

#[tokio::test]
async fn failed_startup_closes_the_transport() {
    for method in ["initialize", "authenticate"] {
        let log = tempfile::NamedTempFile::new().expect("log");
        let mut launch = stand_in(log.path());
        launch
            .env
            .insert("STAND_IN_STARTUP".into(), format!("{method}-error"));
        let credentials = BTreeMap::from([("stand-in-key".into(), "secret".into())]);
        let (events_tx, mut events) = mpsc::unbounded_channel();
        assert!(
            timeout(WAIT, AcpClient::start(launch, &credentials, events_tx))
                .await
                .expect("startup completed")
                .is_err()
        );
        assert!(
            timeout(WAIT, events.recv())
                .await
                .expect("transport stopped")
                .is_none()
        );
    }
}

#[tokio::test]
async fn cancelled_startup_closes_the_transport() {
    for method in ["initialize", "authenticate"] {
        let log = tempfile::NamedTempFile::new().expect("log");
        let mut launch = stand_in(log.path());
        launch
            .env
            .insert("STAND_IN_STARTUP".into(), format!("{method}-hang"));
        let (events_tx, mut events) = mpsc::unbounded_channel();
        let startup = tokio::spawn(async move {
            let credentials = BTreeMap::from([("stand-in-key".into(), "secret".into())]);
            AcpClient::start(launch, &credentials, events_tx).await
        });
        timeout(WAIT, async {
            while !methods(&log).iter().any(|received| received == method) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("startup reached the agent");
        startup.abort();
        assert!(matches!(startup.await, Err(error) if error.is_cancelled()));
        assert!(
            timeout(WAIT, events.recv())
                .await
                .expect("transport stopped")
                .is_none()
        );
    }
}

#[tokio::test]
async fn cancelling_a_turn_answers_a_permission_jt_still_holds() {
    let mut started = start(&[]).await;
    let session = started
        .client
        .new_session(std::env::temp_dir(), Vec::new())
        .await
        .expect("session");
    let prompt = started
        .client
        .prompt(session.session_id.clone(), text("approve the test run"));
    tokio::pin!(prompt);
    let permission = timeout(WAIT, async {
        loop {
            tokio::select! {
                result = &mut prompt => panic!("prompt ended before permission: {result:?}"),
                event = started.events.recv() => {
                    if let Some(AgentEvent::Permission(request)) = event {
                        break request;
                    }
                }
            }
        }
    })
    .await
    .expect("permission arrived");
    started
        .client
        .cancel(session.session_id.clone())
        .expect("cancel");
    let response = timeout(WAIT, &mut prompt)
        .await
        .expect("cancelled in time")
        .expect("prompt");
    assert_eq!(response.stop_reason, StopReason::Cancelled);
    assert_eq!(
        message_text(&mut started.events).last().map(String::as_str),
        Some("Permission: cancelled")
    );
    drop(permission);

    let (response, ()) = timeout(WAIT, async {
        tokio::join!(
            started
                .client
                .prompt(session.session_id, text("approve the next turn")),
            answer_permission(
                &mut started.events,
                Some(RequestPermissionResponse::selected("allow"))
            )
        )
    })
    .await
    .expect("next turn completed");
    assert_eq!(response.expect("prompt").stop_reason, StopReason::EndTurn);
    assert_eq!(
        message_text(&mut started.events).last().map(String::as_str),
        Some("Permission: allow")
    );
}
