use pretty_assertions::assert_eq;
use std::future::Future;
use std::task::Poll;
use tokio::sync::broadcast;
use tokio::time::timeout;

use super::*;
use crate::DelegationEvent;
use crate::DelegationStore;
use crate::journal::ControlEvent;
use crate::journal::JournalStore;
use crate::protocol::SessionUpdate;
use crate::test_support::Harness;
use crate::test_support::WAIT;
use crate::test_support::harness;
use crate::test_support::until;
use crate::test_support::until_working;

async fn delegated(harness: &Harness, instruction: &str, strategy: Strategy) -> DelegationRecord {
    harness
        .manager
        .delegate(harness.request(instruction, strategy))
        .await
        .expect("delegate")
}

/// The controls recorded in `id`'s journal, without their times.
fn controls(manager: &ExecutorManager, id: &str) -> Vec<(ControlAction, ControlBy)> {
    manager
        .journal(id)
        .expect("journal")
        .controls
        .into_iter()
        .map(|ControlEvent { action, by, .. }| (action, by))
        .collect()
}

/// Waits for the executor's next report of its native thread status.
async fn native_status(events: &mut broadcast::Receiver<DelegationEvent>) {
    let reported = timeout(WAIT, async {
        loop {
            if let Ok(DelegationEvent::Update { update, .. }) = events.recv().await
                && matches!(*update, SessionUpdate::SessionInfo { .. })
            {
                return;
            }
        }
    })
    .await;
    assert!(reported.is_ok(), "the executor never reported its status");
}

/// The methods the stand-in received after the `count` it had received before.
fn sent_since(harness: &Harness, count: usize) -> Vec<String> {
    harness.log().into_iter().skip(count).collect()
}

#[tokio::test]
async fn pause_cancels_the_turn_keeps_the_session_and_reads_paused() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;
    let before = harness.log().len();

    let paused = harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    let ended = until(&mut events, |record| {
        record.last_stop_reason.as_deref() == Some("cancelled")
    })
    .await;
    // Read before the assertion: the guard would otherwise be held while `controls` locks again.
    let live = harness.manager.inner.live().contains_key(&record.id);

    assert_eq!(
        (
            paused.status,
            ended.status,
            harness.manager.get(&record.id).expect("get").status,
            live,
            sent_since(&harness, before),
            controls(&harness.manager, &record.id),
        ),
        (
            DelegationStatus::Paused,
            DelegationStatus::Paused,
            DelegationStatus::Paused,
            true,
            vec!["session/cancel".to_string()],
            vec![(ControlAction::Pause, ControlBy::User)],
        )
    );
}

#[tokio::test]
async fn a_paused_delegation_stays_paused_when_the_executor_reports_idle() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Keep the tests green", Strategy::Goal).await;
    // The goal runs as a native turn.
    native_status(&mut events).await;

    harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    // The cancelled native turn reports the thread idle.
    native_status(&mut events).await;

    assert_eq!(
        harness.manager.get(&record.id).expect("get").status,
        DelegationStatus::Paused
    );
}

#[tokio::test]
async fn a_permission_arriving_after_pause_is_dismissed_without_changing_paused() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Keep the tests green", Strategy::Goal).await;
    native_status(&mut events).await;
    harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    native_status(&mut events).await;

    // A step already under way may still ask for permission after the pause is acknowledged.
    let client = harness
        .manager
        .inner
        .with_live(&record.id, |live| Arc::clone(&live.client))
        .expect("live session");
    client
        .extension(
            GOAL_CONTROL_METHOD,
            json!({ "sessionId": "stand-in-session", "action": "set", "objective": "approve" }),
        )
        .await
        .expect("late permission");
    let settled = until(&mut events, |record| {
        !record.pending.is_empty()
            || record.last_message.as_deref() == Some("Permission: cancelled")
    })
    .await;
    assert_eq!(
        (settled.status, settled.pending, settled.last_message),
        (
            DelegationStatus::Paused,
            Vec::new(),
            Some("Permission: cancelled".to_string()),
        )
    );
}

#[tokio::test]
async fn pausing_a_goal_uses_its_native_pause_and_resume() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Keep the tests green", Strategy::Goal).await;
    native_status(&mut events).await;
    let before = harness.log().len();

    let paused = harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    native_status(&mut events).await;
    let resumed = harness
        .manager
        .control(
            &record.id,
            UserControl::Resume,
            DelegationStatus::Paused,
            &harness.env,
        )
        .await
        .expect("resume");

    assert_eq!(
        (
            paused.status,
            resumed.status,
            sent_since(&harness, before),
            controls(&harness.manager, &record.id),
        ),
        (
            DelegationStatus::Paused,
            DelegationStatus::Running,
            vec![
                "_session/goal".to_string(),
                "goal pause None".to_string(),
                "session/cancel".to_string(),
                "_session/goal".to_string(),
                "goal resume None".to_string(),
            ],
            vec![
                (ControlAction::Pause, ControlBy::User),
                (ControlAction::Resume, ControlBy::User),
            ],
        )
    );
}

#[tokio::test]
async fn resume_continues_the_paused_session_with_a_look_again_turn() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_NO_STEERING".to_string(), "1".to_string());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;
    // A correction waits for the running turn.
    let queued = harness
        .manager
        .steer(&record.id, "Carry on".to_string(), None, &harness.env)
        .await
        .expect("steer");
    harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    let paused = until(&mut events, |record| {
        record.last_stop_reason.as_deref() == Some("cancelled")
    })
    .await;
    let before = harness.log().len();

    harness
        .manager
        .control(
            &record.id,
            UserControl::Resume,
            DelegationStatus::Paused,
            &harness.env,
        )
        .await
        .expect("resume");
    let looked = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let continued = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    assert_eq!(
        (
            queued,
            paused.status,
            looked.last_message,
            continued.last_message.as_deref(),
            sent_since(&harness, before),
        ),
        (
            crate::SteerOutcome::Queued,
            DelegationStatus::Paused,
            Some(format!(
                "Working on: {}",
                look_again(/*interrupted*/ false, &[])
            )),
            Some("Working on: Carry on"),
            // The same session: nothing started or loaded again.
            vec!["session/prompt".to_string(), "session/prompt".to_string()],
        )
    );
}

#[tokio::test]
async fn resume_waits_for_the_cancelled_turn_before_sending_the_look_again_turn() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_NO_STEERING".to_string(), "1".to_string());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;
    harness
        .manager
        .steer(&record.id, "Carry on".to_string(), None, &harness.env)
        .await
        .expect("queue steer");
    harness.manager.inner.journal_append(
        &record.id,
        &JournalEntry::Action {
            at: now_millis(),
            id: "click-1".to_string(),
            title: Some("Click Send".to_string()),
            kind: None,
            outcome: Some(ActionOutcome::Running),
        },
    );
    harness
        .manager
        .control(
            &record.id,
            UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");

    // Cancellation is a notification, not its acknowledgement. Without yielding to the
    // event pump, request resume while that original prompt is still outstanding.
    let resume = harness.manager.control(
        &record.id,
        UserControl::Resume,
        DelegationStatus::Paused,
        &harness.env,
    );
    tokio::pin!(resume);
    let waiting =
        std::future::poll_fn(|cx| Poll::Ready(resume.as_mut().poll(cx).is_pending())).await;
    assert!(
        waiting,
        "resume must wait for the cancelled prompt to drain"
    );
    timeout(WAIT, resume)
        .await
        .expect("resume finished")
        .expect("resume");

    let looked = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let continued = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        (looked.last_message, continued.last_message),
        (
            Some(format!(
                "Working on: {}",
                look_again(/*interrupted*/ false, &["Click Send".to_string()])
            )),
            Some("Working on: Carry on".to_string()),
        )
    );
}

#[tokio::test]
async fn resume_sends_the_look_again_turn_before_anything_else() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Send the report", Strategy::Execute).await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    // JT stopped while the work ran and a click was under way.
    let folder = harness.data.path().join("delegations");
    let store = DelegationStore::new(folder.clone());
    let mut left = store.load(&record.id).expect("load").expect("saved");
    left.status = DelegationStatus::Running;
    store.save(&left).expect("save");
    JournalStore::new(&folder)
        .append(
            &record.id,
            &JournalEntry::Action {
                at: now_millis(),
                id: "click-1".to_string(),
                title: Some("Click Send".to_string()),
                kind: None,
                outcome: Some(ActionOutcome::Running),
            },
        )
        .expect("journal");
    let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let mut events = restarted.subscribe();
    let before = harness.log().len();

    let resumed = restarted
        .control(
            &record.id,
            UserControl::Resume,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("resume");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let sent = sent_since(&harness, before);
    let prompts_after_load = sent
        .iter()
        .skip_while(|method| *method != "session/load")
        .filter(|method| *method == "session/prompt")
        .count();

    assert_eq!(
        (
            resumed.status,
            ended.last_message,
            prompts_after_load,
            controls(&restarted, &record.id),
        ),
        (
            DelegationStatus::Running,
            Some(format!(
                "Working on: {}",
                look_again(/*interrupted*/ true, &["Click Send".to_string()])
            )),
            1,
            vec![(ControlAction::Resume, ControlBy::User)],
        )
    );
    assert!(
        look_again(true, &["Click Send".to_string()]).contains("\n- Click Send"),
        "the unknown action is named"
    );
}

#[tokio::test]
async fn stopping_work_jt_no_longer_runs_tells_its_listeners() {
    let harness = harness();
    // JT stopped while the work ran: it reads interrupted after the restart.
    let mut left = DelegationRecord::new(
        "codex",
        harness.data.path().to_path_buf(),
        "Fix the build".to_string(),
        Strategy::Execute,
    );
    left.status = DelegationStatus::Running;
    DelegationStore::new(harness.data.path().join("delegations"))
        .save(&left)
        .expect("save");
    let mut events = harness.manager.subscribe();

    let stopped = harness
        .manager
        .control(
            &left.id,
            UserControl::Stop,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("stop");
    let heard = until(&mut events, |record| record.id == left.id).await;

    assert_eq!(
        (
            stopped.status,
            heard.status,
            harness.manager.get(&left.id).expect("get").status
        ),
        (
            DelegationStatus::Stopped,
            DelegationStatus::Stopped,
            DelegationStatus::Stopped,
        )
    );
}

#[tokio::test]
async fn stop_from_the_user_stops_and_records_it_as_theirs() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;

    let stopped = harness
        .manager
        .control(
            &record.id,
            UserControl::Stop,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("stop");
    harness
        .manager
        .record_control(&record.id, ControlAction::Steer, ControlBy::Jt);

    assert_eq!(
        (stopped.status, controls(&harness.manager, &record.id)),
        (
            DelegationStatus::Stopped,
            vec![
                (ControlAction::Stop, ControlBy::User),
                (ControlAction::Steer, ControlBy::Jt),
            ],
        )
    );
}

#[tokio::test]
async fn controls_outside_their_states_and_stale_controls_are_refused() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().to_path_buf());
    let saved = |status: DelegationStatus| {
        let mut record = DelegationRecord::new(
            "codex",
            folder.path().to_path_buf(),
            "Fix it".to_string(),
            Strategy::Execute,
        );
        record.status = status;
        store.save(&record).expect("save");
        record.id
    };
    use DelegationStatus as S;
    use UserControl as C;
    let idle = saved(S::Idle);
    let stopped = saved(S::Stopped);
    let failed = saved(S::Failed);
    let paused = saved(S::Paused);
    // Left running by a JT that stopped: it reads interrupted.
    let left = saved(S::Running);
    let manager = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let env = BTreeMap::new();

    let resume = "Only paused or interrupted work can be resumed";
    let retry = "Only failed or interrupted work can be retried";
    let ended = "This work has already ended";
    let mut outcomes = Vec::new();
    for (id, control, expected) in [
        (&idle, C::Resume, S::Idle),
        (&failed, C::Resume, S::Failed),
        (&idle, C::Retry, S::Idle),
        (&paused, C::Retry, S::Paused),
        (&idle, C::Stop, S::Idle),
        (&stopped, C::Stop, S::Stopped),
        (&failed, C::Stop, S::Failed),
        (&idle, C::Pause, S::Idle),
        (&left, C::Pause, S::Interrupted),
        (&paused, C::Pause, S::Paused),
        // The user saw it running; it has changed since.
        (&left, C::Stop, S::Running),
        (&idle, C::Resume, S::Paused),
    ] {
        let outcome = match manager.control(id, control, expected, &env).await {
            Ok(record) => Ok(record.status),
            Err(DelegationError::Refused(message)) => Err(message),
            Err(error) => panic!("{control:?} on {expected:?}: {error}"),
        };
        outcomes.push((control, expected, outcome));
    }

    assert_eq!(
        outcomes,
        vec![
            (C::Resume, S::Idle, Err(resume.to_string())),
            (C::Resume, S::Failed, Err(resume.to_string())),
            (C::Retry, S::Idle, Err(retry.to_string())),
            (C::Retry, S::Paused, Err(retry.to_string())),
            (C::Stop, S::Idle, Err(ended.to_string())),
            (C::Stop, S::Stopped, Err(ended.to_string())),
            (C::Stop, S::Failed, Err(ended.to_string())),
            // Pausing what is not being done changes nothing.
            (C::Pause, S::Idle, Ok(S::Idle)),
            (C::Pause, S::Interrupted, Ok(S::Interrupted)),
            (C::Pause, S::Paused, Ok(S::Paused)),
            (C::Stop, S::Running, Err(CHANGED.to_string())),
            (C::Resume, S::Paused, Err(CHANGED.to_string())),
        ]
    );
    // Nothing refused or left unchanged is recorded as a control.
    for id in [&idle, &stopped, &failed, &paused, &left] {
        assert_eq!(controls(&manager, id), Vec::new());
    }
}

#[tokio::test]
async fn retry_starts_a_new_run_of_failed_or_interrupted_work_on_the_same_task() {
    // Failed: the executor refused the first run's turn, but its session and process stayed.
    let mut harness = harness();
    let mut failing = harness.request("Fix the build", Strategy::Execute);
    failing.call_arguments =
        Some(r#"{"instruction":"Fix the build","model":"model-b"}"#.to_string());
    failing.env.insert(
        "STAND_IN_STARTUP".to_string(),
        "session/prompt-error".to_string(),
    );
    let mut events = harness.manager.subscribe();
    let record = harness.manager.delegate(failing).await.expect("delegate");
    let failed = until(&mut events, |record| {
        record.status == DelegationStatus::Failed
    })
    .await;
    // Hold an event stream from this run so late reports and exit are exercised deterministically.
    let (earlier, earlier_events) = tokio::sync::mpsc::unbounded_channel();
    harness
        .manager
        .spawn_event_pump(record.id.clone(), earlier_events);
    let before = harness.log().len();

    let retried = harness
        .manager
        .control(
            &record.id,
            UserControl::Retry,
            DelegationStatus::Failed,
            &harness.env,
        )
        .await
        .expect("retry");
    let done = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let sent = sent_since(&harness, before);

    assert_eq!(
        (
            failed.attempt,
            (retried.id.as_str(), retried.attempt),
            (done.attempt, done.last_message.as_deref(), done.last_error),
            // A new session, with the call's settings, and its first turn.
            sent.iter()
                .filter(|method| {
                    [
                        "session/new",
                        "session/load",
                        "session/prompt",
                        "option model=model-b",
                    ]
                    .contains(&method.as_str())
                })
                .cloned()
                .collect::<Vec<_>>(),
            controls(&harness.manager, &record.id),
        ),
        (
            1,
            (record.id.as_str(), 2),
            (2, Some("Working on: Fix the build"), None),
            vec![
                "session/new".to_string(),
                "option model=model-b".to_string(),
                "session/prompt".to_string(),
            ],
            vec![(ControlAction::Retry, ControlBy::User)],
        )
    );
    let before_late = harness.manager.get(&record.id).expect("get");
    let journal_before_late = harness.manager.journal(&record.id).expect("journal");
    let mut late_events = harness.manager.subscribe();
    earlier
        .send(crate::AgentEvent::Update(
            crate::protocol::SessionNotification {
                session_id: crate::protocol::SessionId("stand-in-session".to_string()),
                update: SessionUpdate::AgentMessage(Some("Old run".to_string())),
                message_id: None,
            },
        ))
        .expect("late update");
    earlier
        .send(crate::AgentEvent::TurnEnded {
            session_id: crate::protocol::SessionId("stand-in-session".to_string()),
            result: Err("Old run failed".to_string()),
        })
        .expect("late turn end");
    earlier
        .send(crate::AgentEvent::Closed { error: None })
        .expect("late exit");
    timeout(WAIT, earlier.closed())
        .await
        .expect("old pump ended");
    assert_eq!(
        (
            harness.manager.get(&record.id).expect("get"),
            harness.manager.journal(&record.id).expect("journal"),
            matches!(
                late_events.try_recv(),
                Err(broadcast::error::TryRecvError::Empty)
            ),
        ),
        (before_late, journal_before_late, true)
    );

    // Interrupted: JT stopped while the work ran and a click was under way.
    harness.env.remove("STAND_IN_STARTUP");
    let record = delegated(&harness, "Send the report", Strategy::Execute).await;
    until(&mut events, |done| {
        done.id == record.id && done.status == DelegationStatus::Idle
    })
    .await;
    let folder = harness.data.path().join("delegations");
    let store = DelegationStore::new(folder.clone());
    let mut left = store.load(&record.id).expect("load").expect("saved");
    left.status = DelegationStatus::Running;
    store.save(&left).expect("save");
    JournalStore::new(&folder)
        .append(
            &record.id,
            &JournalEntry::Action {
                at: now_millis(),
                id: "click-1".to_string(),
                title: Some("Click Send".to_string()),
                kind: None,
                outcome: Some(ActionOutcome::Running),
            },
        )
        .expect("journal");
    let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let mut events = restarted.subscribe();
    let before = harness.log().len();

    let retried = restarted
        .control(
            &record.id,
            UserControl::Retry,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("retry");
    let done = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let sent = sent_since(&harness, before);
    let journal = restarted.journal(&record.id).expect("journal");
    // The executor uses the same id again in the new run: a new action of attempt 2.
    restarted.inner.journal_append(
        &record.id,
        &JournalEntry::Action {
            at: now_millis(),
            id: "click-1".to_string(),
            title: Some("Click Send".to_string()),
            kind: None,
            outcome: Some(ActionOutcome::Succeeded),
        },
    );
    let after = restarted.journal(&record.id).expect("journal");

    assert_eq!(
        (
            (retried.id.as_str(), retried.attempt),
            (done.attempt, done.last_message.as_deref()),
            sent.contains(&"session/new".to_string()),
            sent.contains(&"session/load".to_string()),
            journal
                .actions
                .iter()
                .map(|action| (action.outcome, journal.attempt_of(action)))
                .collect::<Vec<_>>(),
            after
                .actions
                .iter()
                .map(|action| (action.outcome, after.attempt_of(action)))
                .collect::<Vec<_>>(),
            controls(&restarted, &record.id),
        ),
        (
            (record.id.as_str(), 2),
            (2, Some("Working on: Send the report")),
            true,
            false,
            vec![(ActionOutcome::Unknown, 1)],
            vec![(ActionOutcome::Unknown, 1), (ActionOutcome::Succeeded, 2)],
            vec![(ControlAction::Retry, ControlBy::User)],
        )
    );
}

#[test]
fn retry_keeps_action_attempts_in_journal_order_even_when_times_overlap() {
    for retry_at in [10, 9] {
        let folder = tempfile::tempdir().expect("journal folder");
        let store = JournalStore::new(folder.path());
        for entry in [
            JournalEntry::Action {
                at: 10,
                id: "click-1".to_string(),
                title: None,
                kind: None,
                outcome: Some(ActionOutcome::Running),
            },
            JournalEntry::Control {
                at: retry_at,
                action: ControlAction::Retry,
                by: ControlBy::User,
            },
            JournalEntry::Action {
                at: retry_at,
                id: "click-1".to_string(),
                title: None,
                kind: None,
                outcome: Some(ActionOutcome::Running),
            },
            JournalEntry::Action {
                at: retry_at + 1,
                id: "click-1".to_string(),
                title: None,
                kind: None,
                outcome: Some(ActionOutcome::Succeeded),
            },
        ] {
            store.append("dlg_1", &entry).expect("append");
        }
        let journal = store.read("dlg_1", /*live*/ true).expect("read");
        assert_eq!(
            journal
                .actions
                .iter()
                .map(|action| (action.outcome, journal.attempt_of(action)))
                .collect::<Vec<_>>(),
            vec![(ActionOutcome::Unknown, 1), (ActionOutcome::Succeeded, 2)]
        );
    }
}

/// A harness whose stand-in pauses itself, as JT's background agents do.
fn cooperative() -> Harness {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_PAUSE".to_string(), "1".to_string());
    harness
}

/// The windows brought forward through `manager`'s raiser.
fn raises(manager: &ExecutorManager) -> Arc<std::sync::Mutex<Vec<RaiseRequest>>> {
    let raised = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&raised);
    manager.set_raiser(Arc::new(move |request| {
        seen.lock().expect("raises").push(request);
        Box::pin(async { Ok(()) })
    }));
    raised
}

async fn given(
    harness: &Harness,
    id: &str,
    control: UserControl,
    expected: DelegationStatus,
) -> std::result::Result<DelegationRecord, String> {
    match harness
        .manager
        .control(id, control, expected, &harness.env)
        .await
    {
        Ok(record) => Ok(record),
        Err(DelegationError::Refused(message)) => Err(message),
        Err(error) => panic!("{control:?} on {expected:?}: {error}"),
    }
}

#[tokio::test]
async fn only_take_control_raises_the_agents_window() {
    let harness = cooperative();
    let raised = raises(&harness.manager);
    let mut events = harness.manager.subscribe();
    let mut request = harness.request("wait for me", Strategy::Execute);
    request.call_arguments = Some(r#"{"app":"com.apple.TextEdit","task":"wait"}"#.to_string());
    let record = harness.manager.delegate(request).await.expect("delegate");
    until_working(&mut events).await;
    let started = raised.lock().expect("raises").len();
    use DelegationStatus as S;
    use UserControl as C;
    given(&harness, &record.id, C::Pause, S::Running)
        .await
        .expect("pause");
    given(&harness, &record.id, C::Resume, S::Paused)
        .await
        .expect("resume");
    let before_take = raised.lock().expect("raises").len();

    let taken = given(&harness, &record.id, C::Take, S::Running)
        .await
        .expect("take");
    // A second take changes nothing and raises nothing.
    given(&harness, &record.id, C::Take, S::Paused)
        .await
        .expect("take again");
    given(&harness, &record.id, C::Release, S::Paused)
        .await
        .expect("release");
    given(&harness, &record.id, C::Stop, S::Running)
        .await
        .expect("stop");

    // Work whose agent does not pause itself cannot be taken over, and nothing is raised.
    let other = crate::test_support::harness();
    let other_raised = raises(&other.manager);
    let mut other_events = other.manager.subscribe();
    let plain = delegated(&other, "wait for me", Strategy::Execute).await;
    until_working(&mut other_events).await;
    let refused = given(&other, &plain.id, C::Take, S::Running).await;

    assert_eq!(
        (
            started,
            before_take,
            taken.holder,
            raised.lock().expect("raises").clone(),
            refused.map(|record| record.status),
            other_raised.lock().expect("raises").len(),
        ),
        (
            // Starting, working and the user's pause and resume raise nothing.
            0,
            0,
            Holder::User,
            vec![RaiseRequest {
                executor: "codex".to_string(),
                session_id: taken.session_id.clone(),
                app: Some("com.apple.TextEdit".to_string()),
            }],
            Err("Only JT's own background agents can be taken over".to_string()),
            0,
        )
    );
    assert!(
        taken.session_id.is_some(),
        "the take names the agent's session"
    );
}

#[tokio::test]
async fn take_and_release_follow_one_holder_and_refuse_stale_controls() {
    let harness = cooperative();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;
    let id = record.id.as_str();
    use DelegationStatus as S;
    use UserControl as C;
    let held = "You have control of this work; hand it back to let JT go on";
    let before = harness.log().len();

    let release_first = given(&harness, id, C::Release, S::Running).await;
    let stale_take = given(&harness, id, C::Take, S::Paused).await;
    let taken = given(&harness, id, C::Take, S::Running)
        .await
        .expect("take");
    let taken_again = given(&harness, id, C::Take, S::Paused)
        .await
        .expect("take again");
    let resume_while_held = given(&harness, id, C::Resume, S::Paused).await;
    let stale_release = given(&harness, id, C::Release, S::Running).await;
    given(&harness, id, C::Release, S::Paused)
        .await
        .expect("release");
    // Handed back, earlier observations are stale until the agent looks again.
    let handed_back = until(&mut events, |record| {
        record.holder == Holder::Agent && record.resume_observation_required
    })
    .await;
    let looked = until(&mut events, |record| !record.resume_observation_required).await;
    let paused_log = sent_since(&harness, before)
        .into_iter()
        .filter(|line| line.starts_with("pause "))
        .collect::<Vec<_>>();
    // Stop while the user holds control ends the work as usual and leaves no holder waiting.
    given(&harness, id, C::Take, S::Running)
        .await
        .expect("take before stop");
    let stopped = given(&harness, id, C::Stop, S::Paused).await.expect("stop");

    assert_eq!(
        (
            release_first.map(|record| record.holder),
            stale_take.map(|record| record.holder),
            (
                taken.status,
                taken.holder,
                taken.resume_observation_required
            ),
            taken_again == taken,
            resume_while_held.map(|record| record.status),
            stale_release.map(|record| record.status),
            (handed_back.status, looked.holder),
            paused_log,
            (stopped.status, stopped.holder),
            controls(&harness.manager, id),
        ),
        (
            Err("JT's agent has control of this work already".to_string()),
            Err(CHANGED.to_string()),
            (S::Paused, Holder::User, false),
            true,
            Err(held.to_string()),
            Err(CHANGED.to_string()),
            (S::Running, Holder::Agent),
            vec!["pause pause".to_string(), "pause resume".to_string()],
            (S::Stopped, Holder::Agent),
            // Nothing refused or unchanged is recorded.
            vec![
                (ControlAction::Take, ControlBy::User),
                (ControlAction::Release, ControlBy::User),
                (ControlAction::Take, ControlBy::User),
                (ControlAction::Stop, ControlBy::User),
            ],
        )
    );
}

#[tokio::test]
async fn take_keeps_a_question_waiting_for_the_user() {
    let harness = cooperative();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve this", Strategy::Execute).await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;

    let taken = given(
        &harness,
        &record.id,
        UserControl::Take,
        DelegationStatus::Waiting,
    )
    .await
    .expect("take");

    assert_eq!(
        (taken.status, taken.holder, taken.pending),
        (DelegationStatus::Waiting, Holder::User, waiting.pending)
    );
}

#[tokio::test]
async fn a_steer_is_refused_while_the_user_holds_control_until_they_hand_it_back() {
    let harness = cooperative();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve this", Strategy::Execute).await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    given(
        &harness,
        &record.id,
        UserControl::Take,
        DelegationStatus::Waiting,
    )
    .await
    .expect("take");
    // The user answers the question while they hold control: the work no longer reads paused.
    harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .expect("answer");
    let answered = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    let held = harness
        .manager
        .steer(&record.id, "Then the docs".to_string(), None, &harness.env)
        .await
        .err()
        .map(|error| error.to_string());
    given(
        &harness,
        &record.id,
        UserControl::Release,
        DelegationStatus::Idle,
    )
    .await
    .expect("release");
    let handed_back = harness
        .manager
        .steer(&record.id, "Then the docs".to_string(), None, &harness.env)
        .await;

    assert_eq!(
        (answered.holder, held),
        (Holder::User, Some(HELD_BY_USER.to_string()))
    );
    assert!(handed_back.is_ok(), "{handed_back:?}");
}

#[tokio::test]
async fn stopping_held_work_through_the_shared_path_ends_the_hold() {
    let harness = cooperative();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me", Strategy::Execute).await;
    until_working(&mut events).await;
    given(
        &harness,
        &record.id,
        UserControl::Take,
        DelegationStatus::Running,
    )
    .await
    .expect("take");

    // The conversation's manage_delegation tool uses stop directly.
    let stopped = harness.manager.stop(&record.id).await.expect("stop");
    assert_eq!(
        (
            stopped.status,
            stopped.holder,
            stopped.resume_observation_required
        ),
        (DelegationStatus::Stopped, Holder::Agent, false)
    );

    // A held task left on disk must also lose its holder when stopped after restart.
    let store = DelegationStore::new(harness.data.path().join("delegations"));
    let mut saved = DelegationRecord::new(
        "codex",
        harness.data.path().to_path_buf(),
        "Wait for the user".to_string(),
        Strategy::Execute,
    );
    saved.status = DelegationStatus::Waiting;
    saved.holder = Holder::User;
    store.save(&saved).expect("save");
    let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let stopped = restarted.stop(&saved.id).await.expect("stop after restart");
    assert_eq!(
        (
            stopped.status,
            stopped.holder,
            stopped.resume_observation_required
        ),
        (DelegationStatus::Stopped, Holder::Agent, false)
    );
}

#[tokio::test]
async fn work_interrupted_while_the_user_held_it_goes_back_to_the_agent() {
    let harness = cooperative();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve this", Strategy::Execute).await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    given(
        &harness,
        &record.id,
        UserControl::Take,
        DelegationStatus::Waiting,
    )
    .await
    .expect("take");

    // JT stops while the user holds the task.
    harness.manager.shutdown();
    let stopped = harness.manager.get(&record.id).expect("get");
    let resumed = given(
        &harness,
        &record.id,
        UserControl::Resume,
        DelegationStatus::Interrupted,
    )
    .await
    .map(|record| record.holder);

    assert_eq!(
        (
            stopped.status,
            stopped.holder,
            stopped.resume_observation_required,
            resumed,
        ),
        (
            DelegationStatus::Interrupted,
            Holder::Agent,
            false,
            Ok(Holder::Agent),
        )
    );
}

#[tokio::test]
async fn retry_does_not_inherit_the_previous_runs_control_state() {
    let harness = cooperative();
    let store = DelegationStore::new(harness.data.path().join("delegations"));
    for (status, holder, resume_observation_required) in [
        (DelegationStatus::Waiting, Holder::User, false),
        (DelegationStatus::Running, Holder::Agent, true),
    ] {
        // JT stopped either during a take on a waiting task, or just after hand-back.
        let mut saved = DelegationRecord::new(
            "codex",
            harness.data.path().to_path_buf(),
            "Fix the build".to_string(),
            Strategy::Execute,
        );
        saved.status = status;
        saved.holder = holder;
        saved.resume_observation_required = resume_observation_required;
        store.save(&saved).expect("save");
        let mut events = harness.manager.subscribe();
        let retried = given(
            &harness,
            &saved.id,
            UserControl::Retry,
            DelegationStatus::Interrupted,
        )
        .await
        .expect("retry after restart");
        let done = until(&mut events, |record| {
            record.id == saved.id && record.status == DelegationStatus::Idle
        })
        .await;
        assert_eq!(
            (
                retried.attempt,
                retried.holder,
                retried.resume_observation_required,
                done.holder,
                done.resume_observation_required,
            ),
            (2, Holder::Agent, false, Holder::Agent, false)
        );
    }
}

/// Work JT stopped while the user had it paused, saved as it was.
fn left_paused(harness: &Harness, executor: &str) -> DelegationRecord {
    let mut left = DelegationRecord::new(
        executor,
        harness.data.path().to_path_buf(),
        "Fix the build".to_string(),
        Strategy::Execute,
    );
    left.status = DelegationStatus::Paused;
    left.session_id = Some("stand-in-session".to_string());
    DelegationStore::new(harness.data.path().join("delegations"))
        .save(&left)
        .expect("save");
    left
}

#[tokio::test]
async fn a_paused_worker_after_a_restart_reads_interrupted_and_can_be_retried() {
    let harness = harness();
    let left = left_paused(&harness, crate::COMPUTER_USE_EXECUTOR_ID);
    let (turns, _observed) = tokio::sync::mpsc::unbounded_channel();

    // Its session ended with JT, so it cannot be resumed: it was interrupted.
    let read = harness.manager.get(&left.id).expect("get");
    let retried = harness
        .manager
        .retry(
            &left.id,
            DelegationStatus::Interrupted,
            &harness.env,
            crate::InProcessLaunch(Arc::new(crate::test_support::StandInWorker {
                ended: Arc::new(tokio::sync::Notify::new()),
                turns,
            })),
        )
        .await
        .expect("retry");

    assert_eq!(
        (read.status, retried.attempt, retried.status),
        (DelegationStatus::Interrupted, 2, DelegationStatus::Running)
    );
}

#[tokio::test]
async fn paused_work_whose_session_cannot_be_taken_up_turns_interrupted_and_can_be_retried() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_SESSIONS".to_string(), "none".to_string());
    let left = left_paused(&harness, "codex");
    let mut events = harness.manager.subscribe();

    let resumed = given(
        &harness,
        &left.id,
        UserControl::Resume,
        DelegationStatus::Paused,
    )
    .await;
    let heard = until(&mut events, |record| record.id == left.id).await;
    let retried = given(
        &harness,
        &left.id,
        UserControl::Retry,
        DelegationStatus::Interrupted,
    )
    .await
    .map(|record| record.attempt);

    assert_eq!(
        (resumed.map(|record| record.status), heard.status, retried),
        (
            Err(
                "Codex cannot take up an earlier session; retry the work to start it again"
                    .to_string()
            ),
            DelegationStatus::Interrupted,
            Ok(2),
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_controls_of_work_jt_no_longer_runs_start_it_once() {
    for control in [UserControl::Retry, UserControl::Resume] {
        let harness = harness();
        // JT stopped while the work ran: it reads interrupted after the restart.
        let mut left = DelegationRecord::new(
            "codex",
            harness.data.path().to_path_buf(),
            "Fix the build".to_string(),
            Strategy::Execute,
        );
        left.status = DelegationStatus::Running;
        left.session_id = Some("stand-in-session".to_string());
        DelegationStore::new(harness.data.path().join("delegations"))
            .save(&left)
            .expect("save");

        let (first, second) = tokio::join!(
            given(&harness, &left.id, control, DelegationStatus::Interrupted),
            given(&harness, &left.id, control, DelegationStatus::Interrupted),
        );
        let outcomes = [first.map(|_| ()), second.map(|_| ())];
        let started = harness
            .log()
            .iter()
            .filter(|method| *method == "initialize")
            .count();

        assert_eq!(
            (
                outcomes.iter().filter(|outcome| outcome.is_ok()).count(),
                outcomes
                    .iter()
                    .filter(|outcome| outcome.as_ref().err().map(String::as_str) == Some(CHANGED))
                    .count(),
                started,
            ),
            (1, 1, 1),
            "{control:?}: {outcomes:?}"
        );
    }
}

#[tokio::test]
async fn an_interrupted_goal_is_resumed_with_a_look_again_first() {
    let harness = harness();
    let record = delegated(&harness, "Keep the tests green", Strategy::Goal).await;
    // JT stopped while the goal ran.
    let store = DelegationStore::new(harness.data.path().join("delegations"));
    let mut left = store.load(&record.id).expect("load").expect("saved");
    left.status = DelegationStatus::Running;
    store.save(&left).expect("save");
    let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let before = harness.log().len();

    restarted
        .control(
            &record.id,
            UserControl::Resume,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("resume");

    let sent = sent_since(&harness, before);
    let look = look_again(/*interrupted*/ true, &[]);
    assert_eq!(
        (
            sent.iter()
                .any(|line| line.starts_with(&format!("goal set {}", look.lines().next().unwrap()))),
            sent.iter().any(|line| line.starts_with("goal resume")),
        ),
        (true, false),
        "{sent:?}"
    );
}

#[tokio::test]
async fn an_interrupted_goal_keeps_its_latest_objective() {
    for (steered, legacy) in [(false, false), (true, false), (true, true)] {
        let mut harness = harness();
        let wire = harness.data.path().join("wire.jsonl");
        harness
            .env
            .insert("STAND_IN_WIRE".to_string(), wire.display().to_string());
        let mut request = harness.request("Keep the tests green", Strategy::Goal);
        let attachment = harness.data.path().join("notes.txt");
        request.attachments.push(attachment.clone());
        let record = harness.manager.delegate(request).await.expect("delegate");
        let objective = if steered {
            harness
                .manager
                .steer(
                    &record.id,
                    "Fix only the documentation".to_string(),
                    None,
                    &harness.env,
                )
                .await
                .expect("steer");
            "Fix only the documentation".to_string()
        } else {
            format!(
                "Keep the tests green\n\n[@notes.txt](file://{})",
                attachment.display()
            )
        };
        harness.manager.shutdown();
        let store = DelegationStore::new(harness.data.path().join("delegations"));
        if legacy {
            let mut saved = store.load(&record.id).expect("load").expect("saved");
            saved.goal_objective = None;
            store.save(&saved).expect("save an older record");
            harness
                .env
                .insert("STAND_IN_GOAL_OBJECTIVE".to_string(), objective.clone());
        }
        let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);

        restarted
            .control(
                &record.id,
                UserControl::Resume,
                DelegationStatus::Interrupted,
                &harness.env,
            )
            .await
            .expect("resume");

        let sent = crate::test_support::sent(&wire, GOAL_CONTROL_METHOD);
        assert_eq!(
            sent.last().expect("resumed goal")["objective"],
            format!("{}\n\n{objective}", look_again(/*interrupted*/ true, &[])),
        );
        // Retry still starts with the original delegation, not a later steer.
        assert_eq!(
            restarted.get(&record.id).expect("get").instruction,
            "Keep the tests green"
        );
    }
}

#[tokio::test]
async fn only_a_failed_run_of_jts_own_agents_is_retried_from_idle() {
    let harness = harness();
    let ended = |executor: &str, said: &str| {
        let mut record = DelegationRecord::new(
            executor,
            harness.data.path().to_path_buf(),
            "Open the note".to_string(),
            Strategy::Execute,
        );
        record.status = DelegationStatus::Idle;
        record.last_message = Some(said.to_string());
        DelegationStore::new(harness.data.path().join("delegations"))
            .save(&record)
            .expect("save");
        record
    };
    let failed = "The driver tool was declined.\n\nReceipt: failed; 2 of 30 steps, 1s of work, \
                  0 tokens; actions 0 succeeded, 1 failed, 0 unknown.";
    let completed = "The note is open.\n\nReceipt: completed; 3 of 30 steps, 1s of work, 0 \
                     tokens; actions 1 succeeded, 0 failed, 0 unknown.";
    let runs = [
        ended(crate::COMPUTER_USE_EXECUTOR_ID, failed),
        ended(crate::BROWSER_USE_EXECUTOR_ID, failed),
        ended(crate::BRIEFING_EXECUTOR_ID, failed),
        // A worker that finished, and a coding agent's words that merely look like a receipt.
        ended(crate::COMPUTER_USE_EXECUTOR_ID, completed),
        ended("codex", failed),
    ];

    let mut outcomes = Vec::new();
    for run in &runs {
        let (turns, _observed) = tokio::sync::mpsc::unbounded_channel();
        let retried = harness
            .manager
            .retry(
                &run.id,
                DelegationStatus::Idle,
                &harness.env,
                crate::InProcessLaunch(Arc::new(crate::test_support::StandInWorker {
                    ended: Arc::new(tokio::sync::Notify::new()),
                    turns,
                })),
            )
            .await;
        outcomes.push((
            failed_run(run),
            retried
                .map(|record| record.attempt)
                .map_err(|error| error.to_string()),
        ));
    }

    let refused = Err("Only failed or interrupted work can be retried".to_string());
    assert_eq!(
        outcomes,
        vec![
            (true, Ok(2)),
            (true, Ok(2)),
            (true, Ok(2)),
            (false, refused.clone()),
            (false, refused),
        ]
    );
}
