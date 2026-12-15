use pretty_assertions::assert_eq;

use super::*;
use crate::DelegationEvent;
use crate::DelegationStore;
use crate::test_support::Harness;
use crate::test_support::StandInWorker;
use crate::test_support::harness;
use crate::test_support::until;
use crate::test_support::until_working;

async fn delegated(harness: &Harness, instruction: &str) -> DelegationRecord {
    harness
        .manager
        .delegate(harness.request(instruction, Strategy::Execute))
        .await
        .expect("delegate")
}

#[tokio::test]
async fn a_steer_to_idle_work_starts_a_turn() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Fix the build").await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let outcome = harness
        .manager
        .steer(&record.id, "Now the docs".to_string(), None, &harness.env)
        .await
        .expect("steer");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Now the docs")
    })
    .await;
    assert_eq!((outcome, ended.id), (SteerOutcome::Started, record.id));
}

#[tokio::test]
async fn a_steer_joins_a_running_turn_when_the_executor_steers() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for instructions").await;
    until_working(&mut events).await;
    let outcome = harness
        .manager
        .steer(
            &record.id,
            "Focus on the API".to_string(),
            None,
            &harness.env,
        )
        .await
        .expect("steer");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        (outcome, ended.last_message.as_deref()),
        (
            SteerOutcome::Injected,
            Some("Working on: wait for instructionsSteered: Focus on the API")
        )
    );
}

#[tokio::test]
async fn a_correction_to_work_awaiting_approval_dismisses_the_request() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_NO_STEERING".to_string(), "1".to_string());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve the test run").await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    // A correction is not an approval: the waiting request is dismissed and the work goes on
    // with the correction.
    let outcome = harness
        .manager
        .steer(&record.id, "Then the docs".to_string(), None, &harness.env)
        .await
        .expect("steer");
    let late = harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .err()
        .map(|error| error.to_string());
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Then the docs")
    })
    .await;
    assert_eq!(
        (outcome, late, ended.pending),
        (
            SteerOutcome::Queued,
            Some(format!(
                "delegation {} has no waiting request `{}`",
                record.id, waiting.pending[0].id
            )),
            Vec::new()
        )
    );
    assert!(harness.log().contains(&"session/prompt".to_string()));
}

#[tokio::test]
async fn a_correction_dismisses_the_request_when_the_executor_steers_too() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve the test run").await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    harness
        .manager
        .steer(&record.id, "Then the docs".to_string(), None, &harness.env)
        .await
        .expect("steer");
    let current = harness.manager.get(&record.id).expect("record");
    let late = harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .is_err();
    assert_eq!((current.pending, late), (Vec::new(), true));
}

#[tokio::test]
async fn an_unsupported_strategy_keeps_the_waiting_request_answerable() {
    let mut harness = harness();
    // An executor without a plan setting cannot plan.
    harness
        .env
        .insert("STAND_IN_NO_OPTIONS".to_string(), "1".to_string());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve the test run").await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    let error = harness
        .manager
        .steer(
            &record.id,
            "Keep the tests green".to_string(),
            Some(Strategy::Plan),
            &harness.env,
        )
        .await
        .expect_err("planning is unavailable");
    assert_eq!(error.to_string(), "this executor offers no plan setting");
    let current = harness.manager.get(&record.id).expect("record");
    assert_eq!(
        (current.status, current.pending),
        (DelegationStatus::Waiting, waiting.pending.clone())
    );
    harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .expect("the original request can still be answered");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        ended.last_message.as_deref(),
        Some("Working on: approve the test runPermission: allow")
    );
}

#[tokio::test]
async fn stop_cancels_the_turn_and_a_steer_takes_it_up_again() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for me").await;
    until_working(&mut events).await;
    let stopped = harness.manager.stop(&record.id).await.expect("stop");
    let settled = until(&mut events, |record| {
        record.last_stop_reason.as_deref() == Some("cancelled")
    })
    .await;
    harness
        .manager
        .steer(&record.id, "Carry on".to_string(), None, &harness.env)
        .await
        .expect("steer");
    let again = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Carry on")
    })
    .await;
    assert_eq!(
        (stopped.status, settled.status, again.id),
        (
            DelegationStatus::Stopped,
            DelegationStatus::Stopped,
            record.id
        )
    );
}

#[tokio::test]
async fn stopping_a_goal_pauses_it() {
    let harness = harness();
    let record = harness
        .manager
        .delegate(harness.request("Keep the tests green", Strategy::Goal))
        .await
        .expect("delegate");
    let stopped = harness.manager.stop(&record.id).await.expect("stop");
    assert_eq!(stopped.status, DelegationStatus::Stopped);
    assert!(harness.log().contains(&"goal pause None".to_string()));
}

#[tokio::test]
async fn after_a_restart_a_steer_loads_the_session_without_its_past() {
    for (authority, mode) in [
        (crate::Authority::AskUser, "read-only"),
        (crate::Authority::RefuseAll, "read-only"),
        (crate::Authority::FullAccess, "agent-full-access"),
    ] {
        let harness = harness();
        let mut events = harness.manager.subscribe();
        let mut request = harness.request("Fix the build", Strategy::Execute);
        request.authority = authority;
        let record = harness.manager.delegate(request).await.expect("delegate");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        let restarted = ExecutorManager::new(
            DelegationStore::new(harness.data.path().join("delegations")),
            None,
            BTreeMap::new(),
            None,
        );
        let mut events = restarted.subscribe();
        let outcome = restarted
            .steer(&record.id, "Next step".to_string(), None, &harness.env)
            .await
            .expect("steer");
        let ended = until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        assert_eq!(
            (outcome, ended.last_message.as_deref()),
            (SteerOutcome::Started, Some("Working on: Next step"))
        );
        let log = harness.log();
        let loaded = log
            .iter()
            .position(|line| line == "session/load")
            .expect("load");
        let prompted = log
            .iter()
            .rposition(|line| line == "session/prompt")
            .expect("prompt");
        assert!(log[loaded..prompted].contains(&format!("option mode={mode}")));
        assert_eq!(ended.authority, authority);
    }
}

#[test]
fn work_left_running_by_a_stopped_jt_shows_as_interrupted() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().to_path_buf());
    let saved: Vec<DelegationRecord> = [
        DelegationStatus::Starting,
        DelegationStatus::Running,
        DelegationStatus::Waiting,
        DelegationStatus::Paused,
        DelegationStatus::Interrupted,
        DelegationStatus::Idle,
        DelegationStatus::Stopped,
        DelegationStatus::Failed,
    ]
    .into_iter()
    .map(|status| {
        let mut record = DelegationRecord::new(
            "codex",
            folder.path().to_path_buf(),
            "Fix it".to_string(),
            Strategy::Execute,
        );
        record.status = status;
        if status == DelegationStatus::Waiting {
            record.pending.push(crate::PendingInteraction {
                id: "a".to_string(),
                tool_call_id: "call-1".to_string(),
                title: Some("Run the tests".to_string()),
                options: Vec::new(),
                note: None,
                draft: None,
            });
        }
        store.save(&record).expect("save");
        record
    })
    .collect();
    let manager = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let listed = manager.list().expect("list");
    let shown = saved
        .iter()
        .map(|record| {
            let read = manager.get(&record.id).expect("get");
            let in_list = listed
                .iter()
                .find(|listed| listed.id == record.id)
                .expect("listed");
            (
                record.status,
                read.status,
                in_list.status,
                read.pending.len(),
                read.last_error,
            )
        })
        .collect::<Vec<_>>();
    use DelegationStatus as S;
    assert_eq!(
        shown,
        vec![
            (S::Starting, S::Interrupted, S::Interrupted, 0, None),
            (S::Running, S::Interrupted, S::Interrupted, 0, None),
            (S::Waiting, S::Interrupted, S::Interrupted, 0, None),
            (S::Paused, S::Paused, S::Paused, 0, None),
            (S::Interrupted, S::Interrupted, S::Interrupted, 0, None),
            (S::Idle, S::Idle, S::Idle, 0, None),
            (S::Stopped, S::Stopped, S::Stopped, 0, None),
            (S::Failed, S::Failed, S::Failed, 0, None),
        ]
    );
}

#[tokio::test]
async fn a_restart_starts_no_executor_until_asked() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Fix the build").await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    // JT stopped while the work ran: its record still says running.
    let store = DelegationStore::new(harness.data.path().join("delegations"));
    let mut left = store.load(&record.id).expect("load").expect("saved");
    left.status = DelegationStatus::Running;
    store.save(&left).expect("save");
    let sent = harness.log();

    let restarted = ExecutorManager::new(store.clone(), None, BTreeMap::new(), None);
    let listed = restarted.list().expect("list");
    let read = restarted.get(&record.id).expect("get");

    assert_eq!(
        (
            listed.len(),
            read.status,
            restarted.inner.live().len(),
            harness.log(),
            store.load(&record.id).expect("load"),
        ),
        (1, DelegationStatus::Interrupted, 0, sent, Some(left))
    );
}

#[tokio::test]
async fn strategy_transitions_reset_plan_and_pause_the_previous_goal() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = harness
        .manager
        .delegate(harness.request("Plan the work", Strategy::Plan))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    harness
        .manager
        .steer(
            &record.id,
            "Keep working".into(),
            Some(Strategy::Goal),
            &harness.env,
        )
        .await
        .expect("goal");
    harness
        .manager
        .steer(
            &record.id,
            "Just this change".into(),
            Some(Strategy::Execute),
            &harness.env,
        )
        .await
        .expect("execute");
    let controls: Vec<_> = harness
        .log()
        .into_iter()
        .filter(|line| line.starts_with("option ") || line.starts_with("goal "))
        .collect();
    assert_eq!(
        controls,
        vec![
            "option mode=read-only",
            "option collaboration_mode=plan",
            "option collaboration_mode=default",
            "goal set Keep working",
            "goal pause None",
        ]
    );
}

#[tokio::test]
async fn claude_plan_can_return_to_execute_without_a_bypass_mode() {
    for authority in [
        crate::Authority::FullAccess,
        crate::Authority::AskUser,
        crate::Authority::RefuseAll,
    ] {
        let mut harness = harness();
        harness
            .env
            .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
        let mut request = harness.request("Plan the work", Strategy::Plan);
        request.authority = authority;
        let mut events = harness.manager.subscribe();
        let record = harness.manager.delegate(request).await.expect("delegate");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        harness
            .manager
            .steer(
                &record.id,
                "Do the work".into(),
                Some(Strategy::Execute),
                &harness.env,
            )
            .await
            .expect("execute after planning");
        let ended = until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        let modes: Vec<_> = harness
            .log()
            .into_iter()
            .filter(|line| line.starts_with("prompt mode="))
            .collect();
        assert_eq!(
            (ended.strategy, modes),
            (
                Strategy::Execute,
                vec![
                    "prompt mode=plan".to_string(),
                    "prompt mode=default".to_string()
                ],
            )
        );
    }
}

#[tokio::test]
async fn claude_plan_is_preserved_when_its_session_is_loaded() {
    for authority in [
        crate::Authority::AskUser,
        crate::Authority::RefuseAll,
        crate::Authority::FullAccess,
    ] {
        let mut harness = harness();
        harness
            .env
            .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
        let mut request = harness.request("Plan the work", Strategy::Plan);
        request.authority = authority;
        let mut events = harness.manager.subscribe();
        let record = harness.manager.delegate(request).await.expect("delegate");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        let restarted = ExecutorManager::new(
            DelegationStore::new(harness.data.path().join("delegations")),
            None,
            BTreeMap::new(),
            None,
        );
        let mut events = restarted.subscribe();
        restarted
            .steer(&record.id, "Continue planning".into(), None, &harness.env)
            .await
            .expect("continue planning after load");
        let ended = until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        let modes: Vec<_> = harness
            .log()
            .into_iter()
            .filter(|line| line.starts_with("prompt mode="))
            .collect();
        assert_eq!(
            (ended.strategy, modes),
            (
                Strategy::Plan,
                vec![
                    "prompt mode=plan".to_string(),
                    "prompt mode=plan".to_string()
                ],
            )
        );
    }
}

#[tokio::test]
async fn a_failed_native_steer_is_not_reported_as_started() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_STEERING_FAILED".into(), "1".into());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for instructions").await;
    until_working(&mut events).await;
    let result = harness
        .manager
        .steer(&record.id, "Next".into(), None, &harness.env)
        .await;
    assert!(matches!(result, Err(DelegationError::Refused(_))));
}

#[tokio::test]
async fn a_native_steering_turn_is_tracked_and_can_be_stopped() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_STEERING_NEW_TURN".into(), "1".into());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for instructions").await;
    until_working(&mut events).await;
    let outcome = harness
        .manager
        .steer(&record.id, "Next".into(), None, &harness.env)
        .await
        .expect("steer");
    until(&mut events, |record| {
        record.status == DelegationStatus::Running
    })
    .await;
    until(&mut events, |record| {
        record.last_message.as_deref() == Some("Steered: Next")
    })
    .await;
    assert_eq!(
        (
            outcome,
            harness.manager.get(&record.id).expect("record").status
        ),
        (SteerOutcome::Started, DelegationStatus::Running)
    );
    harness.manager.stop(&record.id).await.expect("stop");
    until(&mut events, |record| {
        record.status == DelegationStatus::Stopped
            && harness
                .manager
                .inner
                .with_live(&record.id, |live| !live.turn_running)
                == Some(true)
    })
    .await;
    harness
        .manager
        .steer(&record.id, "Finished".into(), None, &harness.env)
        .await
        .expect("continue");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Finished")
    })
    .await;
    assert!(harness.log().contains(&"session/cancel".into()));
}

#[tokio::test]
async fn a_resumed_goal_can_ask_for_permission_after_stop() {
    let harness = harness();
    let record = harness
        .manager
        .delegate(harness.request("Keep working", Strategy::Goal))
        .await
        .expect("delegate");
    harness.manager.stop(&record.id).await.expect("stop");
    let mut events = harness.manager.subscribe();
    harness
        .manager
        .steer(
            &record.id,
            "approve the next step".into(),
            None,
            &harness.env,
        )
        .await
        .expect("resume");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .expect("respond");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(ended.last_message.as_deref(), Some("Permission: allow"));
}

#[tokio::test]
async fn stopping_a_just_scheduled_turn_does_not_start_it_afterwards() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_NO_STEERING".into(), "1".into());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "First step").await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    harness
        .manager
        .steer(
            &record.id,
            "wait for instructions".into(),
            None,
            &harness.env,
        )
        .await
        .expect("steer");
    harness.manager.stop(&record.id).await.expect("stop");
    // A subsequent request is a protocol barrier for the queued prompt/cancel writes.
    let (client, session_id) = harness
        .manager
        .inner
        .with_live(&record.id, |live| {
            (Arc::clone(&live.client), live.session_id.clone())
        })
        .expect("live");
    client
        .set_mode(session_id, "default".into())
        .await
        .expect("barrier");
    assert_eq!(
        harness.manager.get(&record.id).expect("record").status,
        DelegationStatus::Stopped
    );
    assert_eq!(
        harness
            .log()
            .iter()
            .filter(|line| *line == "session/prompt")
            .count(),
        1
    );
    harness
        .manager
        .steer(&record.id, "Continue".into(), None, &harness.env)
        .await
        .expect("resume");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Continue")
    })
    .await;
}

#[tokio::test]
async fn an_answer_before_reload_cannot_answer_a_new_request() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "approve the first change").await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    harness.manager.stop(&record.id).await.expect("stop");
    until(&mut events, |record| {
        record.last_stop_reason.as_deref() == Some("cancelled")
    })
    .await;
    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    let mut events = restarted.subscribe();
    restarted
        .steer(
            &record.id,
            "approve a different change".into(),
            None,
            &harness.env,
        )
        .await
        .expect("reload");
    let new_wait = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    assert!(
        restarted
            .respond(
                &record.id,
                &waiting.pending[0].id,
                "1",
                /*draft_hash*/ None
            )
            .is_err()
    );
    restarted
        .respond(
            &record.id,
            &new_wait.pending[0].id,
            "2",
            /*draft_hash*/ None,
        )
        .expect("answer current request");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        ended.last_message.as_deref(),
        Some("Working on: approve a different changePermission: reject")
    );
}

#[tokio::test]
async fn a_new_native_turn_keeps_its_permission_when_the_old_prompt_ends() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_STEERING_NEW_TURN".into(), "1".into());
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "wait for instructions").await;
    until_working(&mut events).await;
    harness
        .manager
        .steer(&record.id, "approve this change".into(), None, &harness.env)
        .await
        .expect("steer");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    // The old prompt must finish before the answer, without cancelling the new wait.
    if waiting.last_stop_reason.as_deref() != Some("end_turn") {
        until(&mut events, |record| {
            record.last_stop_reason.as_deref() == Some("end_turn")
        })
        .await;
    }
    harness
        .manager
        .respond(
            &record.id,
            &waiting.pending[0].id,
            "1",
            /*draft_hash*/ None,
        )
        .expect("respond");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record
                .last_message
                .as_deref()
                .is_some_and(|message| message.contains("Permission:"))
    })
    .await;
    assert_eq!(
        ended.last_message.as_deref(),
        Some("Steered: approve this changePermission: allow")
    );
}

#[tokio::test]
async fn resume_prefers_session_resume_then_load_and_otherwise_offers_retry() {
    let mut outcomes = Vec::new();
    for sessions in ["resume,load", "resume", "load", "none"] {
        let mut harness = harness();
        harness
            .env
            .insert("STAND_IN_SESSIONS".to_string(), sessions.to_string());
        let mut events = harness.manager.subscribe();
        let record = delegated(&harness, "Fix the build").await;
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        // JT stopped while the work ran.
        let store = DelegationStore::new(harness.data.path().join("delegations"));
        let mut left = store.load(&record.id).expect("load").expect("saved");
        left.status = DelegationStatus::Running;
        store.save(&left).expect("save");
        let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
        let mut events = restarted.subscribe();
        let before = harness.log().len();

        let resumed = restarted
            .control(
                &record.id,
                crate::UserControl::Resume,
                DelegationStatus::Interrupted,
                &harness.env,
            )
            .await;
        let outcome = match resumed {
            Ok(_) => {
                until(&mut events, |record| {
                    record.status == DelegationStatus::Idle
                })
                .await;
                Ok(())
            }
            Err(DelegationError::Refused(message)) => Err(message),
            Err(error) => panic!("{sessions}: {error}"),
        };
        let sent = harness.log().into_iter().skip(before).collect::<Vec<_>>();
        let took_up = |method: &str| sent.iter().any(|sent| sent == method);
        outcomes.push((
            sessions,
            outcome,
            took_up("session/resume"),
            took_up("session/load"),
            took_up("session/new"),
            restarted.get(&record.id).expect("get").status,
        ));
    }

    let refused = "Codex cannot take up an earlier session; retry the work to start it again";
    assert_eq!(
        outcomes,
        vec![
            (
                "resume,load",
                Ok(()),
                true,
                false,
                false,
                DelegationStatus::Idle
            ),
            ("resume", Ok(()), true, false, false, DelegationStatus::Idle),
            ("load", Ok(()), false, true, false, DelegationStatus::Idle),
            // No new session is made in its place: the user chooses to retry.
            (
                "none",
                Err(refused.to_string()),
                false,
                false,
                false,
                DelegationStatus::Interrupted,
            ),
        ]
    );
}

#[tokio::test]
async fn stop_cascades_to_children() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let parent = delegated(&harness, "Fix the build").await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, _observed) = tokio::sync::mpsc::unbounded_channel();
    let task = |instruction: &str| {
        let mut request = harness.request(instruction, Strategy::Execute);
        request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
        request.agent = Some(crate::InProcessLaunch(Arc::new(StandInWorker {
            ended: Arc::clone(&ended),
            turns: turns.clone(),
        })));
        request
    };
    let child = harness
        .manager
        .delegate_child(&parent.id, task("Sum column B"))
        .await
        .expect("child");
    let other = harness
        .manager
        .delegate(task("Tidy the desktop"))
        .await
        .expect("other");

    let stopped = harness.manager.stop(&parent.id).await.expect("stop");

    let status = |id: &str| harness.manager.get(id).expect("get").status;
    assert_eq!(
        (
            child.parent_id.as_deref(),
            stopped.status,
            status(&child.id),
            status(&other.id),
        ),
        (
            Some(parent.id.as_str()),
            DelegationStatus::Stopped,
            DelegationStatus::Stopped,
            DelegationStatus::Running,
        )
    );
    ended.notify_waiters();
}

#[tokio::test]
async fn stop_preserves_ended_children_and_stops_their_descendants() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let parent = delegated(&harness, "wait for me").await;
    until_working(&mut events).await;
    let mut ended = Vec::new();
    for status in [DelegationStatus::Idle, DelegationStatus::Failed] {
        let mut request = harness.request("Fix the build", Strategy::Execute);
        if status == DelegationStatus::Failed {
            request.env.insert(
                "STAND_IN_STARTUP".to_string(),
                "session/prompt-error".to_string(),
            );
        }
        let child = harness
            .manager
            .delegate_child(&parent.id, request)
            .await
            .expect("child");
        ended.push(
            until(&mut events, |record| {
                record.id == child.id && record.status == status
            })
            .await,
        );
    }
    let grandchild = harness
        .manager
        .delegate_child(
            &ended[1].id,
            harness.request("wait for me", Strategy::Execute),
        )
        .await
        .expect("grandchild");

    harness.manager.stop(&parent.id).await.expect("stop");

    assert_eq!(
        ended
            .iter()
            .map(|record| harness.manager.get(&record.id).expect("get"))
            .collect::<Vec<_>>(),
        ended
    );
    assert_eq!(
        harness.manager.get(&grandchild.id).expect("get").status,
        DelegationStatus::Stopped
    );
}

#[tokio::test]
async fn a_steer_to_interrupted_work_looks_again_before_its_words() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Send the report").await;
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
    crate::journal::JournalStore::new(&folder)
        .append(
            &record.id,
            &crate::journal::JournalEntry::Action {
                at: crate::now_millis(),
                id: "click-1".to_string(),
                title: Some("Click Send".to_string()),
                kind: None,
                outcome: Some(crate::journal::ActionOutcome::Running),
            },
        )
        .expect("journal");
    let restarted = ExecutorManager::new(store, None, BTreeMap::new(), None);
    let mut events = restarted.subscribe();

    restarted
        .steer(&record.id, "Carry on".to_string(), None, &harness.env)
        .await
        .expect("steer");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    assert_eq!(
        ended.last_message,
        Some(format!(
            "Working on: {}\n\nCarry on",
            crate::control::look_again(/*interrupted*/ true, &["Click Send".to_string()])
        ))
    );
}

#[tokio::test]
async fn a_steered_interrupted_goal_keeps_the_steer_s_words_as_its_goal() {
    let mut harness = harness();
    let wire = harness.data.path().join("wire.jsonl");
    harness
        .env
        .insert("STAND_IN_WIRE".to_string(), wire.display().to_string());
    let record = harness
        .manager
        .delegate(harness.request("Keep the tests green", Strategy::Goal))
        .await
        .expect("delegate");
    let restart = |manager: &ExecutorManager| {
        // JT stops while the goal runs, and starts again.
        manager.shutdown();
        ExecutorManager::new(
            DelegationStore::new(harness.data.path().join("delegations")),
            None,
            BTreeMap::new(),
            None,
        )
    };
    let restarted = restart(&harness.manager);

    restarted
        .steer(
            &record.id,
            "Fix only the documentation".to_string(),
            None,
            &harness.env,
        )
        .await
        .expect("steer");
    let kept = restarted.get(&record.id).expect("get").goal_objective;
    let again = restart(&restarted);
    again
        .control(
            &record.id,
            crate::UserControl::Resume,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("resume");

    // Each time the goal is set after an interruption, it looks again once, then the steer.
    let look_again = crate::control::look_again(/*interrupted*/ true, &[]);
    let set: Vec<_> = crate::test_support::sent(&wire, GOAL_CONTROL_METHOD)
        .into_iter()
        .filter(|params| params["action"] == "set")
        .map(|params| params["objective"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        (kept.as_deref(), &set[set.len().saturating_sub(2)..]),
        (
            Some("Fix only the documentation"),
            &[
                format!("{look_again}\n\nFix only the documentation"),
                format!("{look_again}\n\nFix only the documentation"),
            ][..]
        )
    );
}

#[tokio::test]
async fn an_idle_release_waits_for_a_control_that_took_the_work_up() {
    let idle = std::time::Duration::from_millis(200);
    let harness = harness();
    harness.manager.set_idle_release(idle);
    let mut events = harness.manager.subscribe();
    let record = delegated(&harness, "Fix the build").await;
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    // A steer or a resume has taken the work up, and the idle time runs out before it takes
    // the executor's client.
    let taken_up = harness
        .manager
        .ensure_live(&record.id, &harness.env)
        .await
        .expect("taken up");
    tokio::time::sleep(idle * 4).await;
    let kept = harness
        .manager
        .inner
        .with_live(&record.id, |live| Arc::ptr_eq(&live.client, &taken_up));
    drop(taken_up);
    // Once the control lets go, the idle executor is let go after all.
    let released = tokio::time::timeout(crate::test_support::WAIT, async {
        while harness.manager.inner.live().contains_key(&record.id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();

    assert_eq!((kept, released), (Some(true), true));
}

/// An agent JT serves itself whose turn asks permission once, offering `options` (id and kind),
/// and reports the option id the answer selects.
struct AsksPermission {
    options: Vec<(String, &'static str)>,
    chosen: mpsc::UnboundedSender<String>,
}

impl crate::InProcessAgent for AsksPermission {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let options = self
            .options
            .iter()
            .map(|(id, kind)| json!({ "optionId": id, "name": "Choice", "kind": kind }))
            .collect::<Vec<_>>();
        let chosen = self.chosen.clone();
        Box::pin(async move {
            let reply = |id: &serde_json::Value, result: serde_json::Value| {
                json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
            };
            let mut prompt = None;
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let sent = match message["method"].as_str() {
                    Some("initialize") => reply(
                        &message["id"],
                        json!({
                            "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        }),
                    ),
                    Some("session/new") => {
                        reply(&message["id"], json!({ "sessionId": "asking-session" }))
                    }
                    Some("session/prompt") => {
                        prompt = Some(message["id"].clone());
                        json!({
                            "jsonrpc": "2.0",
                            "id": 900,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "asking-session",
                                "toolCall": { "toolCallId": "call-1", "title": "Delete the logs" },
                                "options": options,
                            },
                        })
                        .to_string()
                    }
                    None if message["id"] == json!(900) => {
                        let option = message["result"]["outcome"]["optionId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        chosen.send(option).expect("report the chosen option");
                        let Some(prompt) = prompt.take() else {
                            continue;
                        };
                        reply(&prompt, json!({ "stopReason": "end_turn" }))
                    }
                    _ => continue,
                };
                if to_client.send(sent).is_err() {
                    return;
                }
            }
        })
    }
}

/// A waiting request's options are answered by JT's short handles: the handle of an option
/// whose executor id is 5,000 characters long selects exactly that id, and the executor's own id
/// is refused with a clear error, leaving the request waiting.
#[tokio::test]
async fn an_option_is_answered_by_its_handle_and_the_executor_gets_its_own_id() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let long_id = "o".repeat(5_000);
    let (chosen_tx, mut chosen) = mpsc::unbounded_channel();
    let mut request = harness.request("Delete the old logs", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(AsksPermission {
        options: vec![
            ("no".to_string(), "reject_once"),
            (long_id.clone(), "allow_once"),
        ],
        chosen: chosen_tx,
    })));
    let record = harness.manager.delegate(request).await.expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    let interaction = &waiting.pending[0].id;

    let raw = harness
        .manager
        .respond(&record.id, interaction, &long_id, /*draft_hash*/ None)
        .err()
        .map(|error| error.to_string());
    assert_eq!(
        (
            raw,
            harness.manager.get(&record.id).expect("record").pending
        ),
        (
            Some(
                "answer with the choice's `option_id` as JT gives it (1, 2), not the \
                 executor's own id"
                    .to_string()
            ),
            waiting.pending.clone(),
        )
    );

    harness
        .manager
        .respond(
            &record.id,
            interaction,
            &ExecutorManager::option_handle(1),
            /*draft_hash*/ None,
        )
        .expect("respond by handle");
    let selected = tokio::time::timeout(crate::test_support::WAIT, chosen.recv())
        .await
        .expect("the executor hears the answer");
    assert_eq!(selected, Some(long_id));
}

/// Work whose in-process agent asks permission once, offering allow then no, once it waits; with
/// the channel on which the agent reports the option id it is answered with.
async fn asking(harness: &Harness) -> (DelegationRecord, String, mpsc::UnboundedReceiver<String>) {
    let mut events = harness.manager.subscribe();
    let (chosen_tx, chosen) = mpsc::unbounded_channel();
    let mut request = harness.request("Delete the old logs", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(AsksPermission {
        options: vec![
            ("allow".to_string(), "allow_once"),
            ("no".to_string(), "reject_once"),
        ],
        chosen: chosen_tx,
    })));
    let record = harness.manager.delegate(request).await.expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    let interaction = waiting.pending[0].id.clone();
    (record, interaction, chosen)
}

/// A second answer with the same choice, as when a click and voice answer at once, is accepted
/// and changes nothing: the executor hears the answer once.
#[tokio::test]
async fn a_repeated_answer_with_the_same_choice_is_accepted_once() {
    let harness = harness();
    let (record, interaction, mut chosen) = asking(&harness).await;

    let first = harness
        .manager
        .respond(&record.id, &interaction, "1", /*draft_hash*/ None)
        .expect("the answer");
    let heard = tokio::time::timeout(crate::test_support::WAIT, chosen.recv())
        .await
        .expect("the executor hears the answer");
    let repeated = harness
        .manager
        .respond(&record.id, &interaction, "1", /*draft_hash*/ None)
        .map(|record| record.pending)
        .map_err(|error| error.to_string());
    let heard_again =
        tokio::time::timeout(std::time::Duration::from_millis(300), chosen.recv()).await;

    assert_eq!(
        (first.pending, heard, repeated, heard_again.is_err()),
        (Vec::new(), Some("allow".to_string()), Ok(Vec::new()), true)
    );
}

/// Once a request is answered, a different answer is refused as already answered, and the
/// executor hears only the first.
#[tokio::test]
async fn a_different_answer_after_one_is_refused() {
    let harness = harness();
    let (record, interaction, mut chosen) = asking(&harness).await;

    harness
        .manager
        .respond(&record.id, &interaction, "1", /*draft_hash*/ None)
        .expect("the answer");
    let heard = tokio::time::timeout(crate::test_support::WAIT, chosen.recv())
        .await
        .expect("the executor hears the answer");
    let different = harness
        .manager
        .respond(&record.id, &interaction, "2", /*draft_hash*/ None)
        .err()
        .map(|error| error.to_string());
    let heard_again =
        tokio::time::timeout(std::time::Duration::from_millis(300), chosen.recv()).await;

    assert_eq!(
        (heard, different, heard_again.is_err()),
        (
            Some("allow".to_string()),
            Some(format!(
                "request `{interaction}` of delegation {} was already answered with another \
                 choice",
                record.id
            )),
            true
        )
    );
}

/// An agent JT serves itself whose turn asks the user to approve a draft, as a background
/// agent's `request_confirmation` does, and reports the answer it gets.
struct AskingDraft {
    raw_input: serde_json::Value,
    answers: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
}

impl crate::InProcessAgent for AskingDraft {
    fn serve(
        &self,
        mut from_client: tokio::sync::mpsc::UnboundedReceiver<String>,
        to_client: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let raw_input = self.raw_input.clone();
        let answers = self.answers.clone();
        Box::pin(async move {
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let reply = |result: serde_json::Value| {
                    serde_json::json!({ "jsonrpc": "2.0", "id": message["id"], "result": result })
                        .to_string()
                };
                let sent = match message["method"].as_str() {
                    Some("initialize") => to_client
                        .send(reply(serde_json::json!({
                            "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        })))
                        .is_ok(),
                    Some("session/new") => to_client
                        .send(reply(serde_json::json!({ "sessionId": "asking" })))
                        .is_ok(),
                    Some("session/prompt") => to_client.send(
                        serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": 900,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "asking",
                                "toolCall": {
                                    "toolCallId": "confirm-1",
                                    "title": "Send this message to Ana?",
                                    "kind": "other",
                                    "rawInput": raw_input,
                                },
                                "options": [
                                    { "optionId": "Approve once", "name": "Approve once", "kind": "allow_once" },
                                    { "optionId": "Reject", "name": "Reject", "kind": "reject_once" },
                                ],
                            },
                        })
                        .to_string(),
                    )
                    .is_ok(),
                    // JT's answer to the request.
                    None if message["id"] == 900 => {
                        answers.send(message["result"]["outcome"].clone()).is_ok()
                    }
                    _ => true,
                };
                if !sent {
                    return;
                }
            }
        })
    }
}

/// SHA-256 of the request below in canonical JSON: `{"authorization_class":"protected_action",
/// "draft":{"fields":[{"name":"body","value":"See you at 6.\nBring the keys."}],"kind":"message",
/// "target":"Ana in Messages"},"message":"Send this message to Ana?"}`.
const DRAFT_HASH: &str = "784f8426f6044fa37baa6c787d1c71d0ccbbf05c3fbddd090ea55f04267f6f1b";

/// A background task whose agent waits for the user to approve a draft that expires at
/// `expires_at`; the agent's answers come on the receiver.
async fn waiting_on_a_draft(
    harness: &Harness,
    expires_at: i64,
) -> (
    DelegationRecord,
    tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
) {
    let (answers, heard) = tokio::sync::mpsc::unbounded_channel();
    let mut events = harness.manager.subscribe();
    asked(harness, ana_draft(expires_at), answers).await;
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    (waiting, heard)
}

/// A background agent's request to approve a message to Ana, reviewed until `expires_at`.
fn ana_draft(expires_at: i64) -> serde_json::Value {
    serde_json::json!({
        "authorization_class": "protected_action",
        "message": "Send this message to Ana?",
        "draft": {
            "kind": "message",
            "target": "Ana in Messages",
            "fields": [{ "name": "body", "value": "See you at 6.\nBring the keys." }],
        },
        "draft_hash": DRAFT_HASH,
        "expires_at": expires_at,
    })
}

/// Starts a `computer_use` task whose agent asks with `raw_input`; its answers go to `answers`.
async fn asked(
    harness: &Harness,
    raw_input: serde_json::Value,
    answers: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
) -> DelegationRecord {
    let mut request = harness.request("Message Ana", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(AskingDraft {
        raw_input,
        answers,
    })));
    harness.manager.delegate(request).await.expect("delegate")
}

#[tokio::test]
async fn answering_a_draft_needs_its_hash_and_a_stale_one_is_refused() {
    let harness = harness();
    let (waiting, mut heard) =
        waiting_on_a_draft(&harness, crate::now_millis() + 30 * 60 * 1000).await;
    let interaction = waiting.pending[0].id.clone();
    let stale = "0".repeat(64);
    let answer = |hash: Option<&str>| {
        harness
            .manager
            .respond(&waiting.id, &interaction, "1", hash)
            .map(|record| record.status)
            .map_err(|error| error.to_string())
    };

    let refused = [answer(None), answer(Some(&stale))];
    let approved = answer(Some(DRAFT_HASH));
    let outcome = tokio::time::timeout(crate::test_support::WAIT, heard.recv())
        .await
        .expect("the agent's answer");

    let changed = "This draft changed. Read its latest version before deciding.".to_string();
    // No hash is no version at all: the draft did not change.
    let not_named = "Approving a draft needs the draft_hash of the version the user approved: \
                     read the draft with its hash, then answer with it."
        .to_string();
    assert_eq!(
        (
            waiting.pending[0].draft.as_ref().map(|draft| (
                draft.kind.as_str(),
                draft.target.as_str(),
                draft.hash.as_str()
            )),
            refused,
            approved,
            outcome,
        ),
        (
            Some(("message", "Ana in Messages", DRAFT_HASH)),
            [Err(not_named), Err(changed)],
            Ok(DelegationStatus::Running),
            Some(serde_json::json!({ "outcome": "selected", "optionId": "Approve once" })),
        )
    );
}

/// A rejection sends nothing, so it needs no hash: the user can decline a draft by voice or
/// anywhere else that shows no draft.
#[tokio::test]
async fn a_draft_is_rejected_without_its_hash() {
    let harness = harness();
    let (waiting, mut heard) =
        waiting_on_a_draft(&harness, crate::now_millis() + 30 * 60 * 1000).await;

    let rejected = harness
        .manager
        .respond(
            &waiting.id,
            &waiting.pending[0].id,
            "2",
            /*draft_hash*/ None,
        )
        .map(|record| record.status)
        .map_err(|error| error.to_string());
    let outcome = tokio::time::timeout(crate::test_support::WAIT, heard.recv())
        .await
        .expect("the agent's answer");

    assert_eq!(
        (rejected, outcome),
        (
            Ok(DelegationStatus::Running),
            Some(serde_json::json!({ "outcome": "selected", "optionId": "Reject" })),
        )
    );
}

#[tokio::test]
async fn a_draft_is_withdrawn_when_its_review_expires() {
    let harness = harness();
    let (waiting, mut heard) = waiting_on_a_draft(&harness, crate::now_millis() + 300).await;
    let mut events = harness.manager.subscribe();

    // At its expiry, with no answer given, the request is withdrawn and the change announced.
    let withdrawn = until(&mut events, |record| {
        record.id == waiting.id && record.pending.is_empty()
    })
    .await;
    let outcome = tokio::time::timeout(crate::test_support::WAIT, heard.recv())
        .await
        .expect("the agent's answer");
    let late = harness
        .manager
        .respond(&waiting.id, &waiting.pending[0].id, "1", Some(DRAFT_HASH))
        .map_err(|error| error.to_string());

    assert_eq!(
        (
            withdrawn.status,
            harness.manager.get(&waiting.id).expect("get").pending,
            outcome,
            late,
        ),
        (
            DelegationStatus::Running,
            Vec::new(),
            Some(serde_json::json!({ "outcome": "cancelled" })),
            // A late answer is told the review expired, not that nothing waits.
            Err(
                "This review expired; the agent will ask again with the current draft.".to_string()
            ),
        )
    );
}

/// An answer that comes after its draft's review expired is refused, and the request is
/// withdrawn rather than answered: the agent hears it cancelled, and the same answer again is not
/// taken as a repeat of one given, but told the review expired.
#[tokio::test]
async fn an_answer_after_the_review_expired_withdraws_the_request_and_is_no_repeat() {
    let harness = harness();
    let (waiting, mut heard) =
        waiting_on_a_draft(&harness, crate::now_millis() + 30 * 60 * 1000).await;
    let interaction = waiting.pending[0].id.clone();
    // The review is past its expiry when the answer comes, before JT's own withdrawal at it.
    harness.manager.inner.with_live(&waiting.id, |live| {
        if let Some(draft) = live.record.pending[0].draft.as_mut() {
            draft.expires_at = crate::now_millis() - 1;
        }
    });
    let answer = || {
        harness
            .manager
            .respond(&waiting.id, &interaction, "1", Some(DRAFT_HASH))
            .map(|record| record.status)
            .map_err(|error| error.to_string())
    };

    let late = answer();
    let outcome = tokio::time::timeout(crate::test_support::WAIT, heard.recv())
        .await
        .expect("the agent's answer");
    let again = answer();

    assert_eq!(
        (
            late,
            outcome,
            harness.manager.get(&waiting.id).expect("get").pending,
            again,
        ),
        (
            Err(
                "This review expired; the agent will ask again with the current draft.".to_string()
            ),
            Some(serde_json::json!({ "outcome": "cancelled" })),
            Vec::new(),
            Err(
                "This review expired; the agent will ask again with the current draft.".to_string()
            ),
        )
    );
}

#[tokio::test]
async fn an_incomplete_draft_is_answered_cancelled_and_never_asked() {
    let harness = harness();
    let mut raw_input = ana_draft(crate::now_millis() + 60_000);
    raw_input
        .as_object_mut()
        .expect("object")
        .remove("draft_hash");
    let (answers, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let mut events = harness.manager.subscribe();

    let task = asked(&harness, raw_input, answers).await;
    let outcome = tokio::time::timeout(crate::test_support::WAIT, heard.recv())
        .await
        .expect("the agent's answer");
    let mut seen = Vec::new();
    while let Ok(DelegationEvent::Changed(record)) = events.try_recv() {
        seen.push((record.status, record.pending.len()));
    }

    assert_eq!(
        (
            outcome,
            seen.iter()
                .any(|(status, pending)| { *status == DelegationStatus::Waiting || *pending > 0 }),
            harness.manager.get(&task.id).expect("get").pending,
        ),
        (
            Some(serde_json::json!({ "outcome": "cancelled" })),
            false,
            Vec::new(),
        )
    );
}
