use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context as _;
use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use codex_app_server_protocol::Delegation;
use codex_app_server_protocol::DelegationActionOutcome;
use codex_app_server_protocol::DelegationListResponse;
use codex_app_server_protocol::DelegationReadResponse;
use codex_app_server_protocol::DelegationStatus;
use codex_app_server_protocol::DelegationStepState;
use codex_app_server_protocol::JSONRPCError;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::UserInput as V2UserInput;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus as RecordStatus;
use codex_executor::DelegationStore;
use codex_executor::Strategy;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;
use wiremock::MockServer;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

fn delegations(codex_home: &Path) -> PathBuf {
    codex_home.join("delegations")
}

fn record(executor: &str, instruction: &str, status: RecordStatus) -> DelegationRecord {
    DelegationRecord {
        conversation_id: Some("thread-1".to_string()),
        status,
        ..DelegationRecord::new(
            executor,
            PathBuf::from("/work"),
            instruction.to_string(),
            Strategy::Execute,
        )
    }
}

async fn server(codex_home: &Path) -> Result<TestAppServer> {
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await
}

async fn read(
    server: &mut TestAppServer,
    params: serde_json::Value,
) -> Result<DelegationReadResponse> {
    let request = server.send_request("delegation/read", Some(params)).await?;
    timeout(DEFAULT_TIMEOUT, server.read_response(request)).await?
}

#[tokio::test]
async fn read_returns_the_plan_and_actions() -> Result<()> {
    let codex_home = TempDir::new()?;
    let store = DelegationStore::new(delegations(codex_home.path()));
    // JT stopped while Codex worked on it.
    let left = record("codex", "Fix the build", RecordStatus::Running);
    store.save(&left)?;
    // The journal as the executor's reports left it, in JT's stored form.
    let lines = [
        json!({ "entry": "plan", "at": 1_000, "steps": [
            { "text": "Read the code", "state": "pending" },
        ] }),
        json!({ "entry": "plan", "at": 2_000, "steps": [
            { "text": "Read the code", "state": "done" },
            { "text": "Fix the bug", "state": "running" },
        ] }),
        json!({ "entry": "action", "at": 3_000, "id": "read-1", "title": "Read main.rs", "kind": "read", "outcome": "running" }),
        json!({ "entry": "action", "at": 4_000, "id": "read-1", "outcome": "succeeded" }),
        json!({ "entry": "action", "at": 5_000, "id": "test-1", "title": "Run the tests", "kind": "execute", "outcome": "running" }),
        json!({ "entry": "action", "at": 6_000, "id": "test-1", "outcome": "failed" }),
        json!({ "entry": "action", "at": 7_000, "id": "edit-1", "title": "Edit main.rs", "kind": "edit", "outcome": "running" }),
    ];
    let journal = lines
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    std::fs::write(
        delegations(codex_home.path()).join(format!("{}.jsonl", left.id)),
        journal,
    )?;

    let mut server = server(codex_home.path()).await?;
    let first = read(&mut server, json!({ "id": left.id, "limit": 2 })).await?;
    let rest = read(
        &mut server,
        json!({ "id": left.id, "cursor": first.next_cursor }),
    )
    .await?;

    let steps = first
        .plan
        .iter()
        .map(|step| (step.text.as_str(), step.state))
        .collect::<Vec<_>>();
    let actions = |response: &DelegationReadResponse| {
        response
            .actions
            .iter()
            .map(|action| {
                (
                    action.id.clone(),
                    action.title.clone(),
                    action.kind.clone(),
                    action.started_at,
                    action.ended_at,
                    action.outcome,
                )
            })
            .collect::<Vec<_>>()
    };
    let action = |id: &str, title: &str, kind: &str, started, ended, outcome| {
        (
            id.to_string(),
            Some(title.to_string()),
            Some(kind.to_string()),
            started,
            ended,
            outcome,
        )
    };
    assert_eq!(
        (first.delegation.id.as_str(), first.delegation.status, steps,),
        (
            left.id.as_str(),
            DelegationStatus::Interrupted,
            vec![
                ("Read the code", DelegationStepState::Done),
                ("Fix the bug", DelegationStepState::Running),
            ],
        )
    );
    assert_eq!(
        actions(&first),
        vec![
            action(
                "read-1",
                "Read main.rs",
                "read",
                3,
                Some(4),
                DelegationActionOutcome::Succeeded
            ),
            action(
                "test-1",
                "Run the tests",
                "execute",
                5,
                Some(6),
                DelegationActionOutcome::Failed
            ),
        ]
    );
    assert!(first.next_cursor.is_some());
    // The edit was under way when JT stopped: how it came out is unknown.
    assert_eq!(
        actions(&rest),
        vec![action(
            "edit-1",
            "Edit main.rs",
            "edit",
            7,
            None,
            DelegationActionOutcome::Unknown
        )]
    );
    assert_eq!(rest.next_cursor, None);
    assert_eq!(rest.plan, first.plan);

    let unknown = server
        .send_request("delegation/read", Some(json!({ "id": "dlg_missing" })))
        .await?;
    let error: JSONRPCError = timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(unknown)),
    )
    .await??;
    assert_eq!(error.error.message, "no delegation dlg_missing");
    Ok(())
}

#[tokio::test]
async fn a_worker_task_reads_its_result() -> Result<()> {
    let codex_home = TempDir::new()?;
    let store = DelegationStore::new(delegations(codex_home.path()));
    // A worker's result and receipt are its last words, as it sends them when it finishes.
    let finished = DelegationRecord {
        last_stop_reason: Some("end_turn".to_string()),
        last_message: Some(
            "Saved the note in Notes.\n\nReceipt: completed; 4 of 30 steps, 12s of work, \
             900 tokens; actions 2 succeeded, 0 failed, 0 unknown."
                .to_string(),
        ),
        ..record(
            codex_executor::COMPUTER_USE_EXECUTOR_ID,
            "Application: Notes\nSave the note",
            RecordStatus::Idle,
        )
    };
    let asking = DelegationRecord {
        last_stop_reason: Some("end_turn".to_string()),
        last_message: Some(
            "The site asks to sign in.\n\nReceipt: needs input; 3 of 30 steps, 8s of work, \
             500 tokens; actions 1 succeeded, 0 failed, 0 unknown."
                .to_string(),
        ),
        ..record(
            codex_executor::BROWSER_USE_EXECUTOR_ID,
            "Find the order status",
            RecordStatus::Idle,
        )
    };
    store.save(&finished)?;
    store.save(&asking)?;

    let mut server = server(codex_home.path()).await?;
    let mut results = Vec::new();
    for record in [&finished, &asking] {
        let read = read(&mut server, json!({ "id": record.id })).await?;
        results.push((
            read.delegation.executor,
            read.delegation.status,
            read.delegation.last_message,
            read.actions.len(),
            read.next_cursor,
        ));
    }

    assert_eq!(
        results,
        vec![
            (
                codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
                DelegationStatus::Idle,
                finished.last_message.clone(),
                0,
                None,
            ),
            (
                codex_executor::BROWSER_USE_EXECUTOR_ID.to_string(),
                DelegationStatus::Idle,
                asking.last_message.clone(),
                0,
                None,
            ),
        ]
    );
    Ok(())
}

// A finished worker task as a real worker leaves it: `computer_use` runs on a stand-in model
// with a stand-in desktop driver, and the HUD's read of it returns what the worker said.

/// A stand-in for cua-driver's MCP server: its grants check, a look and a click.
const STAND_IN_DRIVER: &str = r#"
import json, sys

TOOLS = [
    {"name": "check_permissions", "description": "The macOS grants the driver has.",
     "inputSchema": {"type": "object", "properties": {"prompt": {"type": "boolean"}}},
     "annotations": {"readOnlyHint": True, "destructiveHint": False}},
    {"name": "get_window_state", "description": "The target window's state.",
     "inputSchema": {"type": "object", "properties": {"pid": {"type": "integer"}}},
     "annotations": {"readOnlyHint": True, "destructiveHint": False}},
    {"name": "click", "description": "Click an element.",
     "inputSchema": {"type": "object", "properties": {"element_token": {"type": "string"}}},
     "annotations": {"readOnlyHint": False, "destructiveHint": False}},
]

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    message = json.loads(line)
    method, request_id = message.get("method"), message.get("id")
    if request_id is None:
        continue
    params = message.get("params") or {}
    if method == "initialize":
        result = {"protocolVersion": params.get("protocolVersion", "2025-06-18"),
                  "capabilities": {"tools": {}},
                  "serverInfo": {"name": "cua-driver", "version": "0.37.0"}}
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        name = params.get("name")
        if name == "check_permissions":
            result = {"content": [{"type": "text", "text": "Grants."}],
                      "structuredContent": {"accessibility": True, "screen_recording": True},
                      "isError": False}
        elif name == "get_window_state":
            result = {"content": [{"type": "text", "text": "Notes: the newest note is open."}],
                      "isError": False}
        else:
            result = {"content": [{"type": "text", "text": "Clicked."}], "isError": False}
    elif method == "ping":
        result = {}
    else:
        send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": method}})
        continue
    send({"jsonrpc": "2.0", "id": request_id, "result": result})
"#;

/// Requests from the worker's task (true) or from the conversation (false): only a task offers
/// its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(&format!("call-{id}"), name, &arguments.to_string()),
        ev_completed(id),
    ])
}

fn answer(id: &str, text: &str) -> String {
    sse(vec![
        ev_response_created(id),
        ev_assistant_message(&format!("msg-{id}"), text),
        ev_completed(id),
    ])
}

/// A call of the task's to the desktop driver.
fn driver(id: &str, tool: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "mcp__cua_driver",
            tool,
            &arguments.to_string(),
        ),
        ev_completed(id),
    ])
}

/// The task looks at the app.
fn look(id: &str) -> String {
    driver(id, "get_window_state", json!({}))
}

/// A backend whose conversation has handed "Open the newest note." in Notes to `computer_use`,
/// with the stand-in model and driver, and the folders it keeps.
struct Worker {
    model: MockServer,
    mcp: TestAppServer,
    thread_id: String,
    codex_home: TempDir,
    _folder: TempDir,
}

/// The task's model answers with `task`; the conversation's first turn delegates and says so.
async fn worker(task: Vec<String>) -> Result<Worker> {
    let model = start_mock_server().await;
    for body in task {
        mount_sse_once_match(&model, FromTask(true), body).await;
    }
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Open the newest note.",
    });
    mount_sse_once_match(&model, FromTask(false), call("m1", "delegate", delegate)).await;
    mount_sse_once_match(&model, FromTask(false), answer("m2", "On it.")).await;

    let codex_home = TempDir::new()?;
    let folder = TempDir::new()?;
    let script = folder.path().join("stand_in_driver.py");
    std::fs::write(&script, STAND_IN_DRIVER)?;
    let driver = format!(
        "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
         required = true\nstartup_timeout_sec = 10\n",
        script.display().to_string(),
    );
    MockResponsesConfig::new(&model.uri())
        .with_sandbox_mode("danger-full-access")
        .with_extra_config(&driver)
        .write(codex_home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let ThreadStartResponse { thread, .. } = mcp.start_thread(ThreadStartParams::default()).await?;
    let mut worker = Worker {
        model,
        mcp,
        thread_id: thread.id,
        codex_home,
        _folder: folder,
    };
    worker.say("Open my newest note.").await?;
    Ok(worker)
}

impl Worker {
    /// The user's turn in the conversation, until it completes.
    async fn say(&mut self, text: &str) -> Result<()> {
        timeout(
            DEFAULT_TIMEOUT,
            self.mcp
                .start_turn_and_wait_for_completion(TurnStartParams {
                    thread_id: self.thread_id.clone(),
                    input: vec![V2UserInput::Text {
                        text: text.to_string(),
                        text_elements: Vec::new(),
                    }],
                    ..Default::default()
                }),
        )
        .await??;
        Ok(())
    }

    /// The conversation's task, read the way the HUD reads it (listed, then
    /// `delegation/read`), once `ready` holds for it.
    async fn task_when(
        &mut self,
        ready: impl Fn(&Delegation) -> bool,
    ) -> Result<DelegationReadResponse> {
        let mcp = &mut self.mcp;
        timeout(DEFAULT_TIMEOUT, async {
            loop {
                let request = mcp.send_request("delegation/list", Some(json!({}))).await?;
                let listed: DelegationListResponse = mcp.read_response(request).await?;
                if let Some(task) = listed
                    .data
                    .iter()
                    .find(|task| task.executor == codex_executor::COMPUTER_USE_EXECUTOR_ID)
                {
                    let read = read(mcp, json!({ "id": task.id })).await?;
                    if ready(&read.delegation) {
                        return anyhow::Ok(read);
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?
    }

    /// The conversation's task once it has ended.
    async fn ended(&mut self) -> Result<DelegationReadResponse> {
        self.task_when(|task| {
            !matches!(
                task.status,
                DelegationStatus::Starting
                    | DelegationStatus::Running
                    | DelegationStatus::Waiting
                    | DelegationStatus::Paused
            )
        })
        .await
    }
}

/// The seconds of work a worker's receipt gives.
fn work_seconds(message: &str) -> Option<u64> {
    let (before, _) = message.split_once("s of work")?;
    before.rsplit(' ').next()?.parse().ok()
}

/// What the HUD shows of a finished task: its state, its result (the worker's last words, with
/// the receipt's seconds of work, which are wall-clock time, as `N`), what failed, what it waits
/// for, and its actions.
#[derive(Debug, PartialEq)]
struct Shown {
    status: DelegationStatus,
    result: Option<String>,
    error: Option<String>,
    waiting_for: Vec<String>,
    actions: Vec<(
        Option<String>,
        Option<String>,
        DelegationActionOutcome,
        bool,
    )>,
}

impl Shown {
    fn of(read: &DelegationReadResponse) -> Self {
        let task = &read.delegation;
        Self {
            status: task.status,
            result: task.last_message.as_deref().map(|message| {
                let seconds = work_seconds(message).unwrap_or(u64::MAX);
                message.replacen(&format!(" {seconds}s of work"), " Ns of work", 1)
            }),
            error: task.last_error.clone(),
            waiting_for: task
                .waiting_for
                .iter()
                .map(|request| request.title.clone())
                .collect(),
            actions: read
                .actions
                .iter()
                .map(|action| {
                    (
                        action.title.clone(),
                        action.kind.clone(),
                        action.outcome,
                        action.ended_at.is_some(),
                    )
                })
                .collect(),
        }
    }
}

/// The click the tasks below make, as the HUD lists it once it has succeeded.
fn clicked() -> (
    Option<String>,
    Option<String>,
    DelegationActionOutcome,
    bool,
) {
    (
        Some("click".to_string()),
        Some("other".to_string()),
        DelegationActionOutcome::Succeeded,
        true,
    )
}

#[tokio::test]
async fn a_completed_worker_task_reads_its_result_and_receipt() -> Result<()> {
    let result = json!({ "state": "completed", "message": "The newest note is open." });
    let finished = sse(vec![
        ev_response_created("w4"),
        ev_function_call("call-w4", "computer_use_result", &result.to_string()),
        ev_completed_with_tokens("w4", 1_234),
    ]);
    let started = Instant::now();
    let mut worker = worker(vec![
        look("w1"),
        driver("w2", "click", json!({ "element_token": "note-1" })),
        look("w3"),
        finished,
    ])
    .await?;

    let read = worker.ended().await?;
    assert_eq!(
        Shown::of(&read),
        Shown {
            status: DelegationStatus::Idle,
            result: Some(
                "The newest note is open.\n\nReceipt: completed; 4 of 30 steps, Ns of work, 1234 \
                 tokens; actions 1 succeeded, 0 failed, 0 unknown."
                    .to_string()
            ),
            error: None,
            waiting_for: Vec::new(),
            actions: vec![clicked()],
        }
    );
    // The seconds of work are at most the time the task has had.
    let seconds = read
        .delegation
        .last_message
        .as_deref()
        .and_then(work_seconds)
        .context("the receipt's seconds of work")?;
    assert!(
        seconds <= started.elapsed().as_secs(),
        "{:?}",
        read.delegation.last_message
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_worker_task_reads_failed_with_its_message() -> Result<()> {
    let result = json!({
        "state": "failed",
        "message": "The note is locked, so it could not be opened.",
    });
    let mut worker = worker(vec![
        look("w1"),
        driver("w2", "click", json!({ "element_token": "note-1" })),
        call("w3", "computer_use_result", result),
    ])
    .await?;

    let read = worker.ended().await?;
    assert_eq!(
        Shown::of(&read),
        Shown {
            status: DelegationStatus::Failed,
            result: Some(
                "The note is locked, so it could not be opened.\n\nReceipt: failed; 3 of 30 \
                 steps, Ns of work, 0 tokens; actions 1 succeeded, 0 failed, 0 unknown."
                    .to_string()
            ),
            error: None,
            waiting_for: Vec::new(),
            actions: vec![clicked()],
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_worker_task_that_needs_input_reads_it_once_the_user_stops_it() -> Result<()> {
    let result = json!({
        "state": "needs_input",
        "message": "Notes asks for your password; sign in, then tell me to go on.",
    });
    let mut worker = worker(vec![call("w1", "computer_use_result", result)]).await?;

    // The task hands over to the user; they say to stop, and slow thinking passes it on.
    let waiting = worker
        .task_when(|task| task.status == DelegationStatus::Waiting)
        .await?;
    let id = waiting.delegation.id;
    let store = DelegationStore::new(delegations(worker.codex_home.path()));
    let interaction = timeout(DEFAULT_TIMEOUT, async {
        loop {
            if let Some(pending) = store
                .load(&id)?
                .and_then(|record| record.pending.into_iter().next())
            {
                return anyhow::Ok(pending.id);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    let respond = json!({
        "action": "respond",
        "delegation_id": id,
        "interaction_id": interaction,
        "option_id": "2",
    });
    mount_sse_once_match(
        &worker.model,
        FromTask(false),
        call("m3", "manage_delegation", respond),
    )
    .await;
    mount_sse_once_match(&worker.model, FromTask(false), answer("m4", "Stopped.")).await;
    // The request was put to the user before they answer it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    worker.say("Stop it.").await?;

    let read = worker.ended().await?;
    assert_eq!(
        Shown::of(&read),
        Shown {
            status: DelegationStatus::Idle,
            result: Some(
                "Notes asks for your password; sign in, then tell me to go on.\n\nReceipt: needs \
                 input; 1 of 30 steps, Ns of work, 0 tokens; actions 0 succeeded, 0 failed, 0 \
                 unknown."
                    .to_string()
            ),
            error: None,
            waiting_for: Vec::new(),
            actions: Vec::new(),
        }
    );
    Ok(())
}
