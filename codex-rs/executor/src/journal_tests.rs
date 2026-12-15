use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::DelegationEvent;
use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::DelegationStore;
use crate::ExecutorManager;
use crate::Strategy;
use crate::test_support::Harness;
use crate::test_support::WAIT;
use crate::test_support::harness;
use crate::test_support::until;

/// An agent JT serves itself that answers a prompt with `reports`, as ACP `session/update`s, and
/// ends the turn once `release` is notified.
struct Reporting {
    reports: Vec<Value>,
    release: Arc<Notify>,
}

impl crate::InProcessAgent for Reporting {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let reports = self.reports.clone();
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let id = message["id"].clone();
                let reply = |result: Value| {
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
                };
                match message["method"].as_str() {
                    Some("initialize") => {
                        let _ = to_client.send(reply(json!({
                            "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        })));
                    }
                    Some("session/new") => {
                        let _ = to_client.send(reply(json!({ "sessionId": "reporting" })));
                    }
                    Some("session/prompt") => {
                        for update in &reports {
                            let _ = to_client.send(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "session/update",
                                    "params": { "sessionId": "reporting", "update": update },
                                })
                                .to_string(),
                            );
                        }
                        let to_client = to_client.clone();
                        let release = Arc::clone(&release);
                        let done = reply(json!({ "stopReason": "end_turn" }));
                        tokio::spawn(async move {
                            release.notified().await;
                            let _ = to_client.send(done);
                        });
                    }
                    _ => {}
                }
            }
        })
    }
}

/// Starts work whose executor answers its prompt with `reports`; its turn ends on `release`.
async fn reporting(harness: &Harness, reports: Vec<Value>) -> (DelegationRecord, Arc<Notify>) {
    let release = Arc::new(Notify::new());
    let mut request = harness.request("Tidy the desktop", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(Reporting {
        reports,
        release: Arc::clone(&release),
    })));
    let record = harness.manager.delegate(request).await.expect("delegate");
    (record, release)
}

/// Waits until JT has taken in `count` of the executor's reports.
async fn reported(events: &mut broadcast::Receiver<DelegationEvent>, count: usize) {
    let mut seen = 0;
    let taken = timeout(WAIT, async {
        while seen < count {
            if let Ok(DelegationEvent::Update { .. }) = events.recv().await {
                seen += 1;
            }
        }
    })
    .await;
    assert!(taken.is_ok(), "JT took in {seen} of {count} reports");
}

fn plan(entries: &[(&str, &str)]) -> Value {
    json!({
        "sessionUpdate": "plan",
        "entries": entries
            .iter()
            .map(|(content, status)| json!({ "content": content, "priority": "medium", "status": status }))
            .collect::<Vec<_>>(),
    })
}

fn tool_call(kind: &str, id: &str, fields: Value) -> Value {
    let mut update = json!({ "sessionUpdate": kind, "toolCallId": id });
    if let (Some(update), Some(fields)) = (update.as_object_mut(), fields.as_object()) {
        update.extend(fields.clone());
    }
    update
}

#[tokio::test]
async fn plan_reports_replace_the_tasks_plan() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let (record, release) = reporting(
        &harness,
        vec![
            plan(&[("Read the code", "pending"), ("Fix the bug", "pending")]),
            plan(&[
                ("Read the code", "completed"),
                ("Fix the bug", "in_progress"),
                ("Run the tests", "pending"),
            ]),
        ],
    )
    .await;
    reported(&mut events, 2).await;
    let step = |text: &str, state| PlanStep {
        text: text.to_string(),
        state,
    };
    assert_eq!(
        harness.manager.journal(&record.id).expect("journal").plan,
        vec![
            step("Read the code", StepState::Done),
            step("Fix the bug", StepState::Running),
            step("Run the tests", StepState::Pending),
        ]
    );
    release.notify_one();
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    // The journal is JT's own: no protocol shapes are kept.
    let kept = std::fs::read_to_string(
        harness
            .data
            .path()
            .join("delegations")
            .join(format!("{}.jsonl", record.id)),
    )
    .expect("journal file");
    assert!(
        !kept.contains("sessionUpdate") && !kept.contains("in_progress"),
        "{kept}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(
            harness
                .data
                .path()
                .join("delegations")
                .join(format!("{}.jsonl", record.id)),
        )
        .expect("metadata")
        .permissions()
        .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[tokio::test]
async fn tool_call_reports_become_actions_with_their_outcome() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let (record, release) = reporting(
        &harness,
        vec![
            tool_call(
                "tool_call",
                "read-1",
                json!({ "title": "Read main.rs", "kind": "read", "status": "pending" }),
            ),
            tool_call(
                "tool_call_update",
                "read-1",
                json!({ "status": "in_progress" }),
            ),
            tool_call(
                "tool_call_update",
                "read-1",
                json!({ "status": "completed" }),
            ),
            tool_call(
                "tool_call",
                "test-1",
                json!({ "title": "Run the tests", "kind": "execute", "status": "in_progress" }),
            ),
            tool_call("tool_call_update", "test-1", json!({ "status": "failed" })),
            tool_call(
                "tool_call",
                "edit-1",
                json!({ "title": "Edit main.rs", "kind": "edit" }),
            ),
            tool_call(
                "tool_call_update",
                "edit-1",
                json!({ "title": "Edit src/main.rs" }),
            ),
        ],
    )
    .await;
    reported(&mut events, 7).await;
    let outcomes = |journal: TaskJournal| {
        journal
            .actions
            .into_iter()
            .map(|action| {
                (
                    action.id,
                    action.title,
                    action.kind,
                    action.outcome,
                    action.ended_at.is_some(),
                )
            })
            .collect::<Vec<_>>()
    };
    let action = |id: &str, title: &str, kind: &str, outcome, ended| {
        (
            id.to_string(),
            Some(title.to_string()),
            Some(kind.to_string()),
            outcome,
            ended,
        )
    };
    assert_eq!(
        outcomes(harness.manager.journal(&record.id).expect("journal")),
        vec![
            action(
                "read-1",
                "Read main.rs",
                "read",
                ActionOutcome::Succeeded,
                true
            ),
            action(
                "test-1",
                "Run the tests",
                "execute",
                ActionOutcome::Failed,
                true
            ),
            action(
                "edit-1",
                "Edit src/main.rs",
                "edit",
                ActionOutcome::Running,
                false
            ),
        ]
    );

    // The turn ends with the edit's outcome never reported.
    release.notify_one();
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        outcomes(harness.manager.journal(&record.id).expect("journal")),
        vec![
            action(
                "read-1",
                "Read main.rs",
                "read",
                ActionOutcome::Succeeded,
                true
            ),
            action(
                "test-1",
                "Run the tests",
                "execute",
                ActionOutcome::Failed,
                true
            ),
            action(
                "edit-1",
                "Edit src/main.rs",
                "edit",
                ActionOutcome::Unknown,
                false
            ),
        ]
    );
}

#[tokio::test]
async fn an_action_under_way_when_jt_stopped_reads_unknown() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let (record, _release) = reporting(
        &harness,
        vec![tool_call(
            "tool_call",
            "click-1",
            json!({ "title": "Click Send", "kind": "other", "status": "in_progress" }),
        )],
    )
    .await;
    reported(&mut events, 1).await;
    let outcome = |manager: &ExecutorManager| {
        manager
            .journal(&record.id)
            .expect("journal")
            .actions
            .into_iter()
            .map(|action| (action.id, action.outcome))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        outcome(&harness.manager),
        vec![("click-1".to_string(), ActionOutcome::Running)]
    );

    // JT stops while the click is under way, and starts again.
    harness.manager.shutdown();
    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    assert_eq!(
        outcome(&restarted),
        vec![("click-1".to_string(), ActionOutcome::Unknown)]
    );
    assert!(matches!(
        restarted.journal("dlg_unknown"),
        Err(crate::DelegationError::Unknown(_))
    ));
}

#[test]
fn a_line_cut_off_by_a_crash_is_passed_over() {
    let folder = tempfile::tempdir().expect("dir");
    let journal = JournalStore::new(folder.path());
    journal
        .append(
            "dlg_1",
            &JournalEntry::Action {
                at: 1,
                id: "call-1".to_string(),
                title: Some("Save".to_string()),
                kind: None,
                outcome: Some(ActionOutcome::Succeeded),
            },
        )
        .expect("append");
    let path = folder.path().join("dlg_1.jsonl");
    let mut text = std::fs::read_to_string(&path).expect("read");
    text.push_str("{\"entry\":\"action\",\"at\":2,\"id\":\"cal");
    std::fs::write(&path, text).expect("write");
    assert_eq!(
        journal
            .read("dlg_1", /*live*/ false)
            .expect("journal")
            .actions,
        vec![Action {
            id: "call-1".to_string(),
            title: Some("Save".to_string()),
            kind: None,
            started_at: 1,
            ended_at: Some(1),
            outcome: ActionOutcome::Succeeded,
            attempt: 1,
        }]
    );
}

#[test]
fn crash_fragments_do_not_hide_receipts_or_the_next_turn_end() {
    for fragment in [
        b"{\"entry\":\"action\",\"id\":\"cut".as_slice(),
        b"{\"entry\":\"action\",\"title\":\"\xe4\xbf".as_slice(),
    ] {
        let folder = tempfile::tempdir().expect("dir");
        let journal = JournalStore::new(folder.path());
        journal
            .append(
                "dlg_1",
                &JournalEntry::Action {
                    at: 1,
                    id: "call-1".to_string(),
                    title: Some("Save".to_string()),
                    kind: None,
                    outcome: Some(ActionOutcome::Running),
                },
            )
            .expect("append");
        let path = folder.path().join("dlg_1.jsonl");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open")
            .write_all(fragment)
            .expect("torn write");
        let mut expected = TaskJournal {
            plan: Vec::new(),
            actions: vec![Action {
                id: "call-1".to_string(),
                title: Some("Save".to_string()),
                kind: None,
                started_at: 1,
                ended_at: None,
                outcome: ActionOutcome::Unknown,
                attempt: 1,
            }],
            controls: Vec::new(),
        };
        assert_eq!(journal.read("dlg_1", /*live*/ false).unwrap(), expected);

        // Taking up the session must keep the old action unknown even when it is live again.
        journal
            .append("dlg_1", &JournalEntry::TurnEnded { at: 2 })
            .expect("turn ended");
        assert_eq!(journal.read("dlg_1", /*live*/ true).unwrap(), expected);

        // Fresh reports after recovery still replace the plan normally.
        expected.plan.push(PlanStep {
            text: "Check the saved file".to_string(),
            state: StepState::Running,
        });
        journal
            .append(
                "dlg_1",
                &JournalEntry::Plan {
                    at: 3,
                    steps: expected.plan.clone(),
                },
            )
            .expect("new plan");
        assert_eq!(journal.read("dlg_1", /*live*/ true).unwrap(), expected);
    }
}

#[test]
fn a_late_report_that_an_action_is_under_way_never_undoes_its_outcome() {
    let folder = tempfile::tempdir().expect("dir");
    let journal = JournalStore::new(folder.path());
    let action = |at: i64, id: &str, outcome: ActionOutcome| JournalEntry::Action {
        at,
        id: id.to_string(),
        title: None,
        kind: None,
        outcome: Some(outcome),
    };
    for entry in [
        action(1, "click-1", ActionOutcome::Running),
        action(2, "click-1", ActionOutcome::Succeeded),
        action(3, "click-2", ActionOutcome::Running),
        action(4, "click-2", ActionOutcome::Unknown),
        // The executor's own reports of both, arriving after JT recorded how they came out.
        action(5, "click-1", ActionOutcome::Running),
        action(6, "click-2", ActionOutcome::Running),
        // A report of how an action came out still settles it.
        action(7, "click-3", ActionOutcome::Running),
        action(8, "click-3", ActionOutcome::Failed),
    ] {
        journal.append("dlg_1", &entry).expect("append");
    }
    assert_eq!(
        journal
            .read("dlg_1", /*live*/ true)
            .expect("journal")
            .actions
            .into_iter()
            .map(|action| (action.id, action.outcome, action.ended_at))
            .collect::<Vec<_>>(),
        vec![
            ("click-1".to_string(), ActionOutcome::Succeeded, Some(2)),
            ("click-2".to_string(), ActionOutcome::Unknown, None),
            ("click-3".to_string(), ActionOutcome::Failed, Some(8)),
        ]
    );
}

#[tokio::test]
async fn an_agent_jt_runs_records_its_actions_in_its_delegations_journal() {
    let harness = harness();
    let (record, release) = reporting(&harness, Vec::new()).await;
    // Only the work JT runs in a session has a journal for its actions.
    assert!(harness.manager.action_journal("another-session").is_none());
    let journal = harness
        .manager
        .action_journal("reporting")
        .expect("the delegation's action journal");

    journal
        .sending("click-1", "click", "other")
        .expect("recorded before it is sent");
    // On disk when `sending` returns.
    let file = harness
        .data
        .path()
        .join("delegations")
        .join(format!("{}.jsonl", record.id));
    let on_disk = std::fs::read_to_string(&file).expect("the journal");
    assert!(on_disk.contains("\"click-1\"") && on_disk.contains("\"running\""));

    journal
        .ended("focus-1", "browser focus", "other", ActionOutcome::Failed)
        .expect("a refused action");
    journal
        .ended("click-1", "click", "other", ActionOutcome::Unknown)
        .expect("an action with no answer");
    let read = |actions: Vec<Action>| {
        actions
            .into_iter()
            .map(|action| (action.id, action.title, action.outcome))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        (
            "click-1".to_string(),
            Some("click".to_string()),
            ActionOutcome::Unknown,
        ),
        (
            "focus-1".to_string(),
            Some("browser focus".to_string()),
            ActionOutcome::Failed,
        ),
    ];
    assert_eq!(read(journal.actions().expect("actions")), expected);
    assert_eq!(
        read(
            harness
                .manager
                .journal(&record.id)
                .expect("journal")
                .actions
        ),
        expected
    );
    release.notify_one();
}
