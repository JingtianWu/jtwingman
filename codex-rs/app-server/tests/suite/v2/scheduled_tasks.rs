use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_mock_responses_server_repeating_assistant;
use codex_app_server_protocol::Delegation;
use codex_app_server_protocol::DelegationListResponse;
use codex_app_server_protocol::DelegationStatus;
use codex_app_server_protocol::ScheduleListResponse;
use codex_app_server_protocol::ScheduleRunStatus;
use codex_core::ScheduledTask;
use codex_executor::Authority;
use codex_executor::DelegationStore;
use codex_protocol::ThreadId;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const HOUR: i64 = 3_600_000;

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

/// Saves an hourly task made an hour ago, so its first run came due a second ago while JT was
/// not running; for a conversation that is not open.
fn save_due_task(codex_home: &Path, instruction: &str, authority: Authority) -> Result<Job> {
    let cwd = codex_home.join("work");
    std::fs::create_dir_all(&cwd)?;
    let task = ScheduledTask {
        instruction: instruction.to_string(),
        executor: "codex".to_string(),
        app: None,
        browser: None,
        cwd,
        attachments: Vec::new(),
        conversation_id: ThreadId::new().to_string(),
        authority,
        goal: None,
    };
    let job = Job::new(
        format!("{instruction} every hour"),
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
    Ok(job)
}

/// Saves an hourly goal made an hour ago, so its first run came due a second ago: keep trying
/// for a table at Rosa's, with its contract.
fn save_due_goal(codex_home: &Path) -> Result<Job> {
    let cwd = codex_home.join("work");
    std::fs::create_dir_all(&cwd)?;
    let task = ScheduledTask {
        instruction: "Book a table for two at Rosa's on Friday at 7".to_string(),
        executor: "codex".to_string(),
        app: None,
        browser: None,
        cwd,
        attachments: Vec::new(),
        conversation_id: ThreadId::new().to_string(),
        authority: Authority::AskUser,
        goal: None,
    };
    let mut task = serde_json::to_value(&task)?;
    task["goal"] = json!({
        "id": "goal_1",
        "contract": {
            "outcome": "A table for two at Rosa's on Friday at 7 is booked.",
            "verification": "The booking's confirmation.",
        },
    });
    let job = Job::new(
        "Try for a table at Rosa's every hour".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Task { task },
        codex_inbox::now_millis() - HOUR - 1_000,
    );
    JobStore::new(codex_home.join("schedules")).save(&job)?;
    Ok(job)
}

/// The first delegation the server lists that `done` accepts.
async fn wait_for_delegation(
    server: &mut TestAppServer,
    done: impl Fn(&Delegation) -> bool,
) -> Result<Delegation> {
    timeout(DEFAULT_TIMEOUT, async {
        loop {
            let request = server
                .send_request("delegation/list", Some(json!({})))
                .await?;
            let listed: DelegationListResponse = server.read_response(request).await?;
            if let Some(delegation) = listed.data.into_iter().find(|listed| done(listed)) {
                return anyhow::Ok(delegation);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn a_due_task_starts_a_delegation_with_no_conversation_open() -> Result<()> {
    let codex_home = TempDir::new()?;
    let (_install, program) = server_with_stand_in_codex()?;
    let job = save_due_task(
        codex_home.path(),
        "Summarize the build log",
        Authority::AskUser,
    )?;
    let Payload::Task { task } = &job.payload else {
        unreachable!("a task job");
    };
    let task: ScheduledTask = serde_json::from_value(task.clone())?;
    let due_at = job.state.next_run_at_ms.expect("its first run");

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .with_program(&program)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let delegation = wait_for_delegation(&mut server, |_| true).await?;

    assert_eq!(
        (
            delegation.executor.as_str(),
            delegation.thread_id.as_deref(),
        ),
        ("codex", Some(task.conversation_id.as_str()))
    );
    assert!(
        delegation
            .instruction
            .starts_with("Summarize the build log\n\n"),
        "{}",
        delegation.instruction
    );
    let record = DelegationStore::new(codex_home.path().join("delegations"))
        .load(&delegation.id)?
        .expect("the delegation is kept");
    assert_eq!(
        (record.authority, record.call_id),
        (Authority::AskUser, None)
    );
    let arguments: Value =
        serde_json::from_str(record.call_arguments.as_deref().expect("its arguments"))?;
    assert_eq!(
        arguments["schedule"],
        json!({
            "id": job.id,
            "name": "Summarize the build log every hour",
            "due_at": codex_scheduler::local_label(due_at, &codex_scheduler::user_zone()),
            // A second after its time is on time.
            "late": false,
        })
    );

    // The schedule's run is recorded as started well.
    let ran = timeout(DEFAULT_TIMEOUT, async {
        loop {
            let request = server
                .send_request("schedule/list", Some(json!({})))
                .await?;
            let listed: ScheduleListResponse = server.read_response(request).await?;
            if let Some(ran) = listed.data.into_iter().find(|listed| listed.id == job.id)
                && ran.last_status.is_some()
            {
                return anyhow::Ok(ran);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(
        (ran.last_status, ran.last_error),
        (Some(ScheduleRunStatus::Ok), None)
    );
    Ok(())
}

#[tokio::test]
async fn an_approval_a_scheduled_task_needs_waits_for_the_user() -> Result<()> {
    let codex_home = TempDir::new()?;
    let (_install, program) = server_with_stand_in_codex()?;
    // Its turn had the approvals reviewer, but its conversation is not open to review.
    save_due_task(codex_home.path(), "Run make deploy", Authority::Reviewed)?;

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .with_program(&program)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let waiting = wait_for_delegation(&mut server, |delegation| {
        delegation.status == DelegationStatus::Waiting
    })
    .await?;

    assert_eq!(
        waiting
            .waiting_for
            .iter()
            .map(|request| request.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Run make deploy"]
    );
    Ok(())
}

/// A goal's scheduled run carries its contract, and once it ends the judge reads its report
/// against that contract: met, the goal's schedule ends, and one item says so.
#[tokio::test]
async fn a_goal_task_ends_its_schedule_when_the_judge_finds_it_met() -> Result<()> {
    let codex_home = TempDir::new()?;
    let (_install, program) = server_with_stand_in_codex()?;
    // The judge's model: JT's reasoning model, a stand-in that finds the goal met.
    let model = create_mock_responses_server_repeating_assistant(
        r#"{"verdict": "done", "reason": "Rosa's confirmed the booking"}"#,
    )
    .await;
    MockResponsesConfig::new(&model.uri()).write(codex_home.path())?;
    let job = save_due_goal(codex_home.path())?;

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .with_program(&program)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let delegation = wait_for_delegation(&mut server, |_| true).await?;
    assert!(
        delegation.instruction.starts_with(
            "Book a table for two at Rosa's on Friday at 7\n\nCompletion contract:\n\
             - Outcome: A table for two at Rosa's on Friday at 7 is booked.\n\
             - Verification: The booking's confirmation.\n\n"
        ),
        "{}",
        delegation.instruction
    );

    // Judged met: one item says so, and the schedule has ended.
    let inbox = codex_inbox::Inbox::open(codex_home.path().join("inbox"));
    let key = format!("schedule:{}:goal:goal_1:run:1", job.id);
    let item = timeout(DEFAULT_TIMEOUT, async {
        loop {
            if let Some(item) = inbox.get(&codex_inbox::item_id(&key))? {
                return anyhow::Ok(item);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(
        (item.kind, item.title.as_str(), item.body.as_str()),
        (
            codex_inbox::ItemKind::Finished,
            "Try for a table at Rosa's every hour",
            "The goal is met: Rosa's confirmed the booking. Its schedule has ended.",
        )
    );
    let request = server
        .send_request("schedule/list", Some(json!({})))
        .await?;
    let listed: ScheduleListResponse = server.read_response(request).await?;
    assert!(
        listed.data.iter().all(|listed| listed.id != job.id),
        "{:?}",
        listed.data
    );

    // The judge read the run's report under the contract's prompt.
    let judged: Vec<String> = model
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|request| String::from_utf8_lossy(&request.body).to_string())
        .filter(|body| body.contains("Completion contract (the authoritative definition of done)"))
        .collect();
    assert_eq!(judged.len(), 1, "{judged:?}");
    // The stand-in's report, "Done: " and its task's first line.
    assert!(judged[0].contains("Done: "), "{}", judged[0]);
    Ok(())
}
