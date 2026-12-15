use crate::PermissionVerdict;
use std::collections::BTreeMap;
use std::path::Path;

use pretty_assertions::assert_eq;

use super::*;
use crate::GoalRecord;
use crate::InteractionOption;
use crate::PendingInteraction;
use crate::SteerOutcome;
use crate::test_support::StandInWorker;
use crate::test_support::harness;
use crate::test_support::until;

#[tokio::test]
async fn a_delegation_runs_its_turn_and_waits_for_more() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Fix the build", Strategy::Execute))
        .await
        .expect("delegate");
    assert_eq!(
        (started.status, started.session_id.as_deref()),
        (DelegationStatus::Running, Some("stand-in-session"))
    );
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        (
            ended.last_stop_reason.as_deref(),
            ended.last_message.as_deref(),
            ended.conversation_id.as_deref(),
            saved,
        ),
        (
            Some("end_turn"),
            Some("Working on: Fix the build"),
            Some("conversation-1"),
            ended.clone(),
        )
    );
}

#[tokio::test]
async fn the_record_observer_sees_each_turn_without_a_broadcast_reader() {
    let harness = harness();
    let (observed, mut records) = mpsc::unbounded_channel();
    harness.manager.set_record_observer(Arc::new(move |record| {
        let _ = observed.send(record.status);
    }));
    let started = harness
        .manager
        .delegate(harness.request("First turn", Strategy::Execute))
        .await
        .unwrap();
    for turn in 0..2 {
        let states = tokio::time::timeout(crate::test_support::WAIT, async {
            let mut states = Vec::new();
            while let Some(status) = records.recv().await {
                if states.last() != Some(&status) {
                    states.push(status);
                }
                if status == DelegationStatus::Idle {
                    return states;
                }
            }
            panic!("record observer closed before the turn ended");
        })
        .await
        .unwrap();
        assert_eq!(
            states,
            vec![DelegationStatus::Running, DelegationStatus::Idle]
        );
        if turn == 0 {
            harness
                .manager
                .steer(&started.id, "Second turn".to_string(), None, &harness.env)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn options_and_a_plan_reach_the_executor() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_MODEL_OPTIONS".into(), "1".into());
    let mut request = harness.request("Plan the migration", Strategy::Plan);
    request.model = Some("model-b".to_string());
    request.reasoning_effort = Some("high".to_string());
    request.speed = Some(Speed::Fast);
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let options: Vec<String> = harness
        .log()
        .into_iter()
        .filter(|line| line.starts_with("option "))
        .collect();
    assert_eq!(
        options,
        vec![
            "option mode=read-only".to_string(),
            "option model=model-b".to_string(),
            "option reasoning_effort=high".to_string(),
            "option fast-mode=on".to_string(),
            "option collaboration_mode=plan".to_string(),
        ]
    );
}

#[tokio::test]
async fn a_goal_is_set_and_left_to_the_executor() {
    let harness = harness();
    let record = harness
        .manager
        .delegate(harness.request("Keep the tests green", Strategy::Goal))
        .await
        .expect("delegate");
    let log = harness.log();
    assert_eq!(
        (
            record.status,
            log.contains(&"goal set Keep the tests green".to_string()),
            log.contains(&"session/prompt".to_string()),
        ),
        (DelegationStatus::Running, true, false)
    );
}

#[tokio::test]
async fn a_goal_keeps_attachments_and_records_its_completion() {
    let harness = harness();
    let mut request = harness.request("Finish the review", Strategy::Goal);
    request.attachments = vec![harness.data.path().join("notes.md")];
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(request.clone())
        .await
        .expect("delegate");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle && record.last_message.is_some()
    })
    .await;
    assert_eq!(ended.last_message.as_deref(), Some("Goal done"));
    assert!(
        harness
            .log()
            .iter()
            .any(|line| line.contains(&request.attachments[0].display().to_string()))
    );
    // A later update may save the record again; only its time can differ.
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .map(|saved| DelegationRecord {
            updated_at: ended.updated_at,
            ..saved
        });
    assert_eq!(saved, Some(ended));
}

#[tokio::test]
async fn a_rejected_goal_is_failed_and_releases_its_executor() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_STARTUP".into(), "_session/goal-error".into());
    let result = harness
        .manager
        .delegate(harness.request("Do it", Strategy::Goal))
        .await;
    assert!(result.is_err());
    assert!(harness.manager.inner.live().is_empty());
    let records = harness.manager.list().expect("list");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, DelegationStatus::Failed);
    assert!(
        records[0]
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("startup rejected"))
    );
}

/// A judge that finds every goal done.
struct DoneJudge;

impl crate::GoalJudge for DoneJudge {
    fn judge<'a>(
        &'a self,
        _delegation_id: &'a str,
        _goal: &'a str,
        _contract: &'a crate::GoalContract,
        _last_response: &'a str,
    ) -> Pin<Box<dyn Future<Output = crate::Judgement> + Send + 'a>> {
        Box::pin(async {
            crate::Judgement {
                verdict: crate::GoalVerdict::Done,
                reason: "Done".to_string(),
                parse_failed: false,
                transport_failed: false,
            }
        })
    }
}

#[tokio::test]
async fn a_goal_on_an_executor_without_goal_control_runs_jts_loop() {
    let mut harness = harness();
    // Claude Code offers no goal control.
    harness.env.insert("STAND_IN_NO_GOAL".into(), "1".into());
    harness
        .manager
        .set_judge("conversation-1", Arc::new(DoneJudge));
    let mut request = harness.request("Keep the tests green", Strategy::Goal);
    request.executor = crate::CLAUDE_CODE_EXECUTOR_ID.to_string();
    let mut events = harness.manager.subscribe();

    let started = harness.manager.delegate(request).await.expect("delegate");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    // The goal is its first turn, and JT's judge ends it.
    let log = harness.log();
    assert_eq!(
        (
            started.status,
            started.strategy,
            started.goal_loop.is_some(),
            log.iter().any(|line| line.starts_with("goal ")),
            log.contains(&"session/prompt".to_string()),
            ended.goal.map(|goal| goal.status),
        ),
        (
            DelegationStatus::Running,
            Strategy::Goal,
            true,
            false,
            true,
            Some(crate::GoalStatus::Complete),
        )
    );
}

#[tokio::test]
async fn a_permission_request_waits_with_its_choices() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    harness
        .manager
        .delegate(harness.request("approve the test run", Strategy::Execute))
        .await
        .expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    let interaction_id = waiting.pending[0].id.clone();
    assert_eq!(
        waiting.pending,
        vec![PendingInteraction {
            id: interaction_id,
            tool_call_id: "call-1".to_string(),
            title: Some("Run the tests".to_string()),
            options: vec![
                InteractionOption {
                    id: "allow".to_string(),
                    name: "Allow".to_string(),
                    kind: "allow_once".to_string(),
                },
                InteractionOption {
                    id: "reject".to_string(),
                    name: "Reject".to_string(),
                    kind: "reject_once".to_string(),
                },
            ],
            note: None,
            draft: None,
        }]
    );
}

#[tokio::test]
async fn an_option_the_executor_lacks_is_refused_and_recorded() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_NO_OPTIONS".to_string(), "1".to_string());
    let mut request = harness.request("Fix it", Strategy::Execute);
    request.model = Some("model-b".to_string());
    let refused = harness.manager.delegate(request).await;
    let recorded = harness.manager.list().expect("list");
    assert_eq!(
        (
            refused.err().map(|error| error.to_string()),
            recorded
                .iter()
                .map(|record| record.status)
                .collect::<Vec<_>>(),
        ),
        (
            Some("this executor offers no model setting".to_string()),
            vec![DelegationStatus::Failed],
        )
    );
}

#[tokio::test]
async fn an_unknown_executor_is_refused_before_it_starts() {
    let harness = harness();
    let mut request = harness.request("Fix it", Strategy::Execute);
    request.executor = "cursor".to_string();
    assert!(matches!(
        harness.manager.delegate(request).await,
        Err(DelegationError::Launch(_))
    ));
    assert_eq!(harness.manager.list().expect("list"), Vec::new());
}

#[tokio::test]
async fn an_executor_that_exits_fails_its_delegation() {
    let harness = harness();
    let mut events = harness.manager.subscribe();
    let record = harness
        .manager
        .delegate(harness.request("crash now", Strategy::Execute))
        .await
        .expect("delegate");
    let failed = until(&mut events, |record| {
        record.status == DelegationStatus::Failed
    })
    .await;
    assert_eq!(failed.id, record.id);
    assert!(
        failed
            .last_error
            .as_deref()
            .is_some_and(|error| !error.is_empty()),
        "{failed:?}"
    );
    assert_eq!(
        harness.manager.list().expect("list")[0].status,
        DelegationStatus::Failed
    );
}

#[test]
fn attachments_are_given_by_path() {
    let request = DelegateRequest {
        call_id: None,
        call_arguments: None,
        executor: "codex".to_string(),
        conversation_id: None,
        cwd: Path::new("/work").to_path_buf(),
        instruction: "Read this".to_string(),
        attachments: vec![Path::new("/work/notes.md").to_path_buf()],
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        env: BTreeMap::new(),
        agent: None,
    };
    assert_eq!(
        prompt_content(&request),
        vec![
            ContentBlock::text("Read this"),
            ContentBlock::ResourceLink {
                name: "notes.md".to_string(),
                uri: "file:///work/notes.md".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn under_a_policy_that_never_asks_jt_refuses_for_the_user() {
    let harness = harness();
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::RefuseAll;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        (ended.last_message.as_deref(), ended.pending),
        (
            Some("Working on: approve the test runPermission: reject"),
            Vec::new()
        )
    );
}

#[tokio::test]
async fn full_access_lets_the_executor_work_without_asking() {
    let harness = harness();
    let mut request = harness.request("Fix the build", Strategy::Execute);
    request.authority = Authority::FullAccess;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert!(
        harness
            .log()
            .contains(&"option mode=agent-full-access".to_string())
    );
}

#[tokio::test]
async fn claude_codes_settings_are_its_own() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
    let mut request = harness.request("Plan the migration", Strategy::Plan);
    request.model = Some("model-b".to_string());
    request.reasoning_effort = Some("high".to_string());
    request.speed = Some(Speed::Fast);
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let options: Vec<String> = harness
        .log()
        .into_iter()
        .filter(|line| line.starts_with("option "))
        .collect();
    // Its first mode that asks, its own names for effort and speed, and planning as a mode.
    assert_eq!(
        options,
        vec![
            "option mode=default".to_string(),
            "option model=model-b".to_string(),
            "option effort=high".to_string(),
            "option fast=on".to_string(),
            "option mode=plan".to_string(),
        ]
    );
}

#[tokio::test]
async fn under_full_access_jt_approves_for_an_executor_that_still_asks() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::FullAccess;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        (
            ended.last_message.as_deref(),
            ended.pending,
            harness
                .log()
                .into_iter()
                .filter(|line| line.starts_with("option "))
                .collect::<Vec<_>>(),
        ),
        (
            Some("Working on: approve the test runPermission: allow"),
            Vec::new(),
            vec!["option mode=default".to_string()],
        )
    );
}

#[tokio::test]
async fn the_executor_starts_in_its_own_home() {
    let mut harness = harness();
    harness.env.insert("STAND_IN_LOG_HOME".into(), "1".into());
    let homes = harness.data.path().join("executor-homes");
    let manager = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        Some(homes.clone()),
    );
    let mut events = manager.subscribe();
    manager
        .delegate(harness.request("Fix it", Strategy::Execute))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert!(
        harness
            .log()
            .contains(&format!("home {}", homes.join("codex").display()))
    );
    assert!(homes.join("codex/config.toml").is_file());
}

#[tokio::test]
async fn a_model_codex_does_not_list_for_the_sign_in_gives_way_to_its_first_listed() {
    let mut harness = harness();
    harness.env.insert(
        "STAND_IN_UNLISTED_MODEL".into(),
        "gpt-from-a-project".into(),
    );
    let mut events = harness.manager.subscribe();
    harness
        .manager
        .delegate(harness.request("Fix it", Strategy::Execute))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    // A model the delegation names is left as asked; only an unlisted default is replaced.
    let mut asked = harness.request("Fix it again", Strategy::Execute);
    asked.model = Some("model-b".to_string());
    harness.manager.delegate(asked).await.expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let options: Vec<String> = harness
        .log()
        .into_iter()
        .filter(|line| line.starts_with("option model="))
        .collect();
    assert_eq!(
        options,
        vec![
            "option model=model-a".to_string(),
            "option model=model-b".to_string()
        ]
    );
}

/// A reviewer that answers `verdict` and keeps the commands it was asked about.
fn reviewer(
    verdict: PermissionVerdict,
) -> (
    crate::PermissionReviewer,
    std::sync::Arc<std::sync::Mutex<Vec<crate::CommandPermission>>>,
) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&asked);
    let reviewer: crate::PermissionReviewer =
        std::sync::Arc::new(move |permission: crate::CommandPermission| {
            seen.lock().expect("asked").push(permission);
            let verdict = verdict.clone();
            Box::pin(async move { verdict })
        });
    (reviewer, asked)
}

#[tokio::test]
async fn under_review_an_executor_takes_its_own_reviewing_mode() {
    for (claude, mode) in [(false, "agent"), (true, "auto")] {
        let mut harness = harness();
        if claude {
            harness
                .env
                .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
        }
        let mut request = harness.request("say hello", Strategy::Execute);
        request.authority = Authority::Reviewed;
        let mut events = harness.manager.subscribe();
        harness.manager.delegate(request).await.expect("delegate");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        assert!(
            harness.log().contains(&format!("option mode={mode}")),
            "{:?}",
            harness.log()
        );
    }
}

#[tokio::test]
async fn an_executor_that_reviews_itself_leaves_what_it_still_asks_to_the_user() {
    let harness = harness();
    let (reviewer, asked) = reviewer(PermissionVerdict::Allow);
    harness.manager.set_reviewer("conversation-1", reviewer);
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::Reviewed;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    assert_eq!(waiting.pending[0].note, None);
    assert!(asked.lock().expect("asked").is_empty());
}

#[tokio::test]
async fn without_its_own_reviewer_jts_reviewer_decides_the_executors_commands() {
    for (verdict, said) in [
        (PermissionVerdict::Allow, "Permission: allow"),
        (PermissionVerdict::Deny, "Permission: reject"),
    ] {
        let mut harness = harness();
        harness.env.insert("STAND_IN_NO_OPTIONS".into(), "1".into());
        let (reviewer, asked) = reviewer(verdict);
        harness.manager.set_reviewer("conversation-1", reviewer);
        let mut request = harness.request("approve the test run", Strategy::Execute);
        request.authority = Authority::Reviewed;
        let mut events = harness.manager.subscribe();
        harness.manager.delegate(request).await.expect("delegate");
        let ended = until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;
        assert_eq!(
            ended.last_message.as_deref(),
            Some(format!("Working on: approve the test run{said}").as_str())
        );
        assert_eq!(
            *asked.lock().expect("asked"),
            vec![crate::CommandPermission {
                executor: "codex".to_string(),
                command: vec!["cargo".to_string(), "test".to_string()],
                cwd: harness.data.path().to_path_buf(),
                title: Some("Run the tests".to_string()),
            }]
        );
    }
}

/// Read Only work's commands go to JT's reviewer first, as reviewed work's do; the reviewer
/// hands them to the user when the conversation's approvals are the user's.
#[tokio::test]
async fn read_only_work_asks_jts_reviewer_before_the_user() {
    for (verdict, said) in [
        (PermissionVerdict::Allow, Some("Permission: allow")),
        (PermissionVerdict::Ask("yours".to_string()), None),
    ] {
        let mut harness = harness();
        // Claude Code's modes: Read Only takes its Manual mode, which asks before any change.
        harness
            .env
            .insert("STAND_IN_CLAUDE_OPTIONS".into(), "1".into());
        let (reviewer, asked) = reviewer(verdict);
        harness.manager.set_reviewer("conversation-1", reviewer);
        let mut request = harness.request("approve the test run", Strategy::Execute);
        request.authority = Authority::ReadOnly;
        let mut events = harness.manager.subscribe();
        harness.manager.delegate(request).await.expect("delegate");
        let settled = until(&mut events, |record| {
            matches!(
                record.status,
                DelegationStatus::Idle | DelegationStatus::Waiting
            )
        })
        .await;
        assert_eq!(asked.lock().expect("asked").len(), 1);
        match said {
            Some(said) => assert_eq!(
                settled.last_message.as_deref(),
                Some(format!("Working on: approve the test run{said}").as_str())
            ),
            None => assert_eq!(
                (settled.status, settled.pending[0].note.as_deref()),
                (DelegationStatus::Waiting, Some("yours"))
            ),
        }
    }
}

/// A reviewer's yes is for one command: an executor that offers only a lasting allow leaves the
/// command to the user, never a rule.
#[tokio::test]
async fn a_reviewer_allow_never_picks_a_lasting_option() {
    let mut harness = harness();
    harness.env.insert("STAND_IN_NO_OPTIONS".into(), "1".into());
    harness
        .env
        .insert("STAND_IN_ALLOW_ALWAYS".into(), "1".into());
    let (reviewer, asked) = reviewer(PermissionVerdict::Allow);
    harness.manager.set_reviewer("conversation-1", reviewer);
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::Reviewed;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    assert_eq!(
        (
            asked.lock().expect("asked").len(),
            waiting
                .pending
                .iter()
                .map(|interaction| interaction.title.clone())
                .collect::<Vec<_>>(),
        ),
        (1, vec![Some("Run the tests".to_string())])
    );
}

#[tokio::test]
async fn a_command_the_reviewer_leaves_to_the_user_waits_with_its_reason() {
    let mut harness = harness();
    harness.env.insert("STAND_IN_NO_OPTIONS".into(), "1".into());
    let (reviewer, _) = reviewer(PermissionVerdict::Ask("not sure".to_string()));
    harness.manager.set_reviewer("conversation-1", reviewer);
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::Reviewed;
    let mut events = harness.manager.subscribe();
    harness.manager.delegate(request).await.expect("delegate");
    let waiting = until(&mut events, |record| {
        record.status == DelegationStatus::Waiting
    })
    .await;
    assert_eq!(waiting.pending[0].note.as_deref(), Some("not sure"));
}

#[tokio::test]
async fn stopping_a_delegation_cancels_its_in_flight_review() {
    let mut harness = harness();
    harness.env.insert("STAND_IN_NO_OPTIONS".into(), "1".into());
    let (started, reviewing) = tokio::sync::oneshot::channel();
    let (mut release, released) = tokio::sync::oneshot::channel::<()>();
    let channels = Mutex::new(Some((started, released)));
    harness.manager.set_reviewer(
        "conversation-1",
        Arc::new(move |_| {
            let (started, released) = channels
                .lock()
                .expect("channels")
                .take()
                .expect("one review");
            Box::pin(async move {
                started.send(()).expect("review started");
                let _ = released.await;
                PermissionVerdict::Ask("ask the user".to_string())
            })
        }),
    );
    let mut request = harness.request("approve the test run", Strategy::Execute);
    request.authority = Authority::Reviewed;
    let mut events = harness.manager.subscribe();
    let started = harness.manager.delegate(request).await.expect("delegate");
    tokio::time::timeout(crate::test_support::WAIT, reviewing)
        .await
        .expect("review starts in time")
        .expect("review starts");
    harness.manager.stop(&started.id).await.expect("stop");
    tokio::time::timeout(crate::test_support::WAIT, release.closed())
        .await
        .expect("stopping cancels the review without waiting for its verdict");
    let ended = until(&mut events, |record| record.last_stop_reason.is_some()).await;
    assert_eq!(
        (ended.status, ended.pending, ended.last_message.as_deref()),
        (
            DelegationStatus::Stopped,
            Vec::new(),
            Some("Working on: approve the test runPermission: cancelled"),
        )
    );
    harness
        .manager
        .steer(&started.id, "say hello".to_string(), None, &harness.env)
        .await
        .expect("steer after stopping");
    let resumed = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    assert_eq!(
        resumed.last_message.as_deref(),
        Some("Working on: say hello")
    );
    assert!(resumed.pending.is_empty());
}

#[tokio::test]
async fn shutdown_marks_live_work_interrupted_not_failed() {
    let harness = harness();
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, mut observed) = mpsc::unbounded_channel();
    let mut request = harness.request("Tidy the desktop", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(StandInWorker {
        ended: Arc::clone(&ended),
        turns,
    })));
    let mut events = harness.manager.subscribe();
    let started = harness.manager.delegate(request).await.expect("delegate");
    assert_eq!(started.status, DelegationStatus::Running);
    assert_eq!(
        tokio::time::timeout(crate::test_support::WAIT, observed.recv())
            .await
            .expect("the turn starts before shutdown"),
        Some(("session/prompt".to_string(), "worker-session".to_string())),
    );

    harness.manager.shutdown();
    assert_eq!(
        tokio::time::timeout(crate::test_support::WAIT, observed.recv())
            .await
            .expect("shutdown cancels the running turn before the backend ends it"),
        Some(("session/cancel".to_string(), "worker-session".to_string())),
    );
    // Then JT's backend ends the agent, as closing JT does.
    ended.notify_one();

    let first = until(&mut events, |record| {
        record.status != DelegationStatus::Running
    })
    .await;
    let mut later = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await {
                later.push(record.status);
            }
        }
    })
    .await;
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        (
            first.status,
            later,
            saved.status,
            saved.last_error,
            harness.manager.get(&started.id).expect("get").status,
        ),
        (
            DelegationStatus::Interrupted,
            Vec::new(),
            DelegationStatus::Interrupted,
            None,
            DelegationStatus::Interrupted,
        )
    );
}

#[tokio::test]
async fn sessions_started_and_loaded_carry_jt() {
    let jt = |grant: &str| {
        serde_json::json!([{
            "type": "http",
            "name": "jt",
            "url": "http://127.0.0.1:9/mcp",
            "headers": [{"name": "Authorization", "value": format!("Bearer {grant}")}],
        }])
    };
    let mut carried = Vec::new();
    for (executor, taking_up) in [
        (crate::CLAUDE_CODE_EXECUTOR_ID, "resume"),
        (crate::GEMINI_CLI_EXECUTOR_ID, "load"),
        (crate::CODEX_EXECUTOR_ID, "load"),
    ] {
        let mut harness = harness();
        let wire = tempfile::NamedTempFile::new().expect("wire");
        harness
            .env
            .insert("STAND_IN_WIRE".into(), wire.path().display().to_string());
        harness
            .env
            .insert("STAND_IN_SESSIONS".into(), taking_up.to_string());
        let homes = harness.data.path().join("executor-homes");
        let (provider, asked) = crate::test_support::tools_provider();
        let manager = |provider: &crate::ToolsProvider| {
            let manager = ExecutorManager::new(
                DelegationStore::new(harness.data.path().join("delegations")),
                None,
                BTreeMap::new(),
                Some(homes.clone()),
            );
            manager.set_tools(Arc::clone(provider));
            manager
        };
        let first = manager(&provider);
        let mut events = first.subscribe();
        let mut request = harness.request("Fix it", Strategy::Execute);
        request.executor = executor.to_string();
        let record = first.delegate(request).await.expect("delegate");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;

        // JT restarted: the work is taken up again with a fresh grant.
        let restarted = manager(&provider);
        let mut events = restarted.subscribe();
        restarted
            .steer(&record.id, "Next step".to_string(), None, &harness.env)
            .await
            .expect("steer");
        until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;

        let servers = |method: &str| {
            crate::test_support::sent(wire.path(), method)
                .first()
                .map(|params| params["mcpServers"].clone())
        };
        let codex_config =
            std::fs::read_to_string(homes.join("codex/config.toml")).unwrap_or_default();
        carried.push((
            executor,
            servers("session/new"),
            servers(&format!("session/{taking_up}")),
            asked.lock().expect("asked").clone() == vec![record.id.clone(), record.id.clone()],
            codex_config.contains("[mcp_servers.jt]")
                && codex_config.contains("url = \"http://127.0.0.1:9/mcp\"")
                && codex_config.contains("bearer_token_env_var = \"JT_AGENT_TOOLS_TOKEN\"")
                && !codex_config.contains("grant-"),
        ));
    }

    let none = serde_json::json!([]);
    assert_eq!(
        carried,
        vec![
            // Over ACP, with the grant of each start or load.
            (
                crate::CLAUDE_CODE_EXECUTOR_ID,
                Some(jt("grant-1")),
                Some(jt("grant-2")),
                true,
                false
            ),
            (
                crate::GEMINI_CLI_EXECUTOR_ID,
                Some(jt("grant-1")),
                Some(jt("grant-2")),
                true,
                false
            ),
            // In its home, its grant only in its environment: never over ACP, which codex-acp
            // would drop for the server its settings name.
            (
                crate::CODEX_EXECUTOR_ID,
                Some(none.clone()),
                Some(none),
                true,
                true
            ),
        ]
    );
}

#[tokio::test]
async fn in_process_agents_get_no_jt_server() {
    let harness = harness();
    let (provider, asked) = crate::test_support::tools_provider();
    harness.manager.set_tools(provider);
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, _observed) = mpsc::unbounded_channel();
    let mut request = harness.request("Tidy the desktop", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(StandInWorker {
        ended: Arc::clone(&ended),
        turns,
    })));

    let started = harness.manager.delegate(request).await.expect("delegate");

    assert_eq!(
        (started.status, asked.lock().expect("asked").clone()),
        (DelegationStatus::Running, Vec::<String>::new())
    );
    ended.notify_one();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_executor_exit_during_a_change_is_saved_and_told_last() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    let harness = harness();
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, mut observed) = mpsc::unbounded_channel();
    let mut request = harness.request("Tidy the desktop", Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(StandInWorker {
        ended: Arc::clone(&ended),
        turns,
    })));
    // A change of the running record is held in its telling until the test lets it go; the
    // executor's exit is reported as it is told.
    let holding = Arc::new(AtomicBool::new(false));
    let (held, mut in_change) = mpsc::unbounded_channel();
    let (failed, mut exit_told) = mpsc::unbounded_channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    {
        let holding = Arc::clone(&holding);
        let released = Arc::clone(&released);
        harness.manager.set_record_observer(Arc::new(move |record| {
            if record.status == DelegationStatus::Failed {
                let _ = failed.send(());
            } else if record.status == DelegationStatus::Running
                && holding.swap(false, Ordering::SeqCst)
            {
                let _ = held.send(());
                let released = released
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = released.recv_timeout(std::time::Duration::from_secs(10));
            }
        }));
    }
    let mut events = harness.manager.subscribe();
    let started = harness.manager.delegate(request).await.expect("delegate");
    tokio::time::timeout(crate::test_support::WAIT, observed.recv())
        .await
        .expect("the turn starts");

    // A change (a control's, a steer's or a reviewer's) is under way when the executor exits.
    holding.store(true, Ordering::SeqCst);
    let inner = Arc::clone(&harness.manager.inner);
    let id = started.id.clone();
    let change = std::thread::spawn(move || inner.changed(&id));
    tokio::time::timeout(crate::test_support::WAIT, in_change.recv())
        .await
        .expect("the change is being told");
    ended.notify_one();
    // An exit that does not wait for the change is told now; one that waits is not.
    let told_during_change =
        tokio::time::timeout(std::time::Duration::from_millis(1_000), exit_told.recv())
            .await
            .is_ok();
    release.send(()).expect("release the change");
    change.join().expect("the change ends");
    // The observer runs before the broadcast, so wait for the exit's broadcast itself.
    let terminal = until(&mut events, |record| {
        record.id == started.id && record.status == DelegationStatus::Failed
    })
    .await;

    let mut last = Some(terminal.status);
    while let Ok(event) = events.try_recv() {
        if let DelegationEvent::Changed(record) = event
            && record.id == started.id
        {
            last = Some(record.status);
        }
    }
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        (
            told_during_change,
            last,
            saved.status,
            harness.manager.get(&started.id).unwrap().status,
        ),
        (
            false,
            Some(DelegationStatus::Failed),
            DelegationStatus::Failed,
            DelegationStatus::Failed,
        )
    );
}

/// A computer-use delegation whose worker turn stays running until `ended`; each turn it starts
/// is reported on `turns`.
fn running_worker(
    harness: &crate::test_support::Harness,
    task: &str,
    ended: &Arc<tokio::sync::Notify>,
    turns: &mpsc::UnboundedSender<(String, String)>,
) -> DelegateRequest {
    let mut request = harness.request(task, Strategy::Execute);
    request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(StandInWorker {
        ended: Arc::clone(ended),
        turns: turns.clone(),
    })));
    request
}

/// Runs a change of delegation `id` on its own thread, held between reading the record and
/// saving it: the status it read is sent on the returned receiver, and the change saves once
/// the returned sender sends or drops.
fn held_change(
    inner: &Arc<Inner>,
    id: &str,
) -> (
    std::thread::JoinHandle<()>,
    tokio::sync::oneshot::Receiver<DelegationStatus>,
    std::sync::mpsc::Sender<()>,
) {
    let (read, change_read) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let inner = Arc::clone(inner);
    let id = id.to_string();
    let change = std::thread::spawn(move || {
        PAUSE_AFTER_READ.with(|pause| {
            *pause.borrow_mut() = Some(Box::new(move |record: &DelegationRecord| {
                let _ = read.send(record.status);
                let _ = released.recv_timeout(crate::test_support::WAIT);
            }));
        });
        inner.changed(&id);
    });
    (change, change_read, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_saved_after_the_exit_never_leaves_running_on_disk() {
    let harness = harness();
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, mut observed) = mpsc::unbounded_channel();
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(running_worker(&harness, "Tidy the desktop", &ended, &turns))
        .await
        .expect("delegate");
    tokio::time::timeout(crate::test_support::WAIT, observed.recv())
        .await
        .expect("the turn starts");

    // A change reads the running record, then is held before it saves its file.
    let (change, change_read, release) = held_change(&harness.manager.inner, &started.id);
    let read = tokio::time::timeout(crate::test_support::WAIT, change_read)
        .await
        .expect("the change reads the record")
        .expect("the change reports what it read");
    // The executor exits meanwhile, and its exit reaches its own save.
    ended.notify_one();
    tokio::time::timeout(
        crate::test_support::WAIT,
        harness.manager.inner.exit_saving.notified(),
    )
    .await
    .expect("the exit reaches its save");
    // An exit that does not wait for the held change saves and tells Failed now, before the
    // change saves its older Running record; one that waits tells nothing yet.
    let failed_during_change = tokio::time::timeout(Duration::from_millis(100), async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await
                && record.id == started.id
                && record.status == DelegationStatus::Failed
            {
                return;
            }
        }
    })
    .await
    .is_ok();
    release.send(()).expect("release the change");
    change.join().expect("the change ends");
    if !failed_during_change {
        until(&mut events, |record| {
            record.id == started.id && record.status == DelegationStatus::Failed
        })
        .await;
    }

    let mut last = DelegationStatus::Failed;
    while let Ok(event) = events.try_recv() {
        if let DelegationEvent::Changed(record) = event
            && record.id == started.id
        {
            last = record.status;
        }
    }
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .expect("saved");
    assert_eq!(
        (read, last, saved.status),
        (
            DelegationStatus::Running,
            DelegationStatus::Failed,
            DelegationStatus::Failed,
        )
    );
}

/// How long another delegation's change may take to be saved and told while one is held. The
/// held change waits until the test releases it, so any bound proves the other does not wait for
/// it; a wide one leaves room for the save's flush to disk under load.
const UNHELD_SAVE: Duration = Duration::from_secs(5);

#[tokio::test]
async fn one_delegations_held_change_does_not_hold_anothers_save() {
    let harness = harness();
    let ended = Arc::new(tokio::sync::Notify::new());
    let (turns, mut observed) = mpsc::unbounded_channel();
    let mut ids = Vec::new();
    for task in ["Tidy the desktop", "File the receipts"] {
        let started = harness
            .manager
            .delegate(running_worker(&harness, task, &ended, &turns))
            .await
            .expect("delegate");
        tokio::time::timeout(crate::test_support::WAIT, observed.recv())
            .await
            .expect("the turn starts");
        ids.push(started.id);
    }
    let (a, b) = (&ids[0], &ids[1]);
    let mut events = harness.manager.subscribe();

    // A's change is held between reading its record and saving it.
    let (held, change_read, release) = held_change(&harness.manager.inner, a);
    tokio::time::timeout(crate::test_support::WAIT, change_read)
        .await
        .expect("A's change reads its record")
        .expect("A's change reports what it read");

    // B's work changes meanwhile.
    let note = "Two receipts filed".to_string();
    harness
        .manager
        .inner
        .with_live(b, |live| live.record.last_message = Some(note.clone()))
        .expect("B is running");
    let inner = Arc::clone(&harness.manager.inner);
    let changed_b = b.clone();
    let b_change = std::thread::spawn(move || inner.changed(&changed_b));
    let told = tokio::time::timeout(UNHELD_SAVE, async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await
                && record.id == *b
                && record.last_message.as_deref() == Some(note.as_str())
            {
                return;
            }
        }
    })
    .await
    .is_ok();
    // Read while A's change is still held: told means saved first.
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(b)
        .expect("load")
        .expect("saved")
        .last_message;

    release.send(()).expect("release A's change");
    held.join().expect("A's change ends");
    b_change.join().expect("B's change ends");
    assert_eq!((told, saved), (true, Some(note)));
}

/// An agent JT serves itself that ends its turn when the test says so, and takes corrections
/// only between turns: JT queues them for its next turn.
struct TurnsOnCue {
    name: &'static str,
    prompts: mpsc::UnboundedSender<&'static str>,
    finish: Arc<tokio::sync::Notify>,
}

impl crate::InProcessAgent for TurnsOnCue {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let name = self.name;
        let prompts = self.prompts.clone();
        let finish = Arc::clone(&self.finish);
        Box::pin(async move {
            let mut turn: Option<serde_json::Value> = None;
            loop {
                let line = tokio::select! {
                    _ = finish.notified(), if turn.is_some() => {
                        let reply = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": turn.take(),
                            "result": { "stopReason": "end_turn" },
                        });
                        if to_client.send(reply.to_string()).is_err() {
                            return;
                        }
                        continue;
                    }
                    line = from_client.recv() => match line {
                        Some(line) => line,
                        None => return,
                    },
                };
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                        "agentCapabilities": { "loadSession": false },
                    }),
                    Some("session/new") => {
                        serde_json::json!({ "sessionId": format!("{name}-session") })
                    }
                    Some("session/prompt") => {
                        let _ = prompts.send(name);
                        turn = Some(message["id"].clone());
                        continue;
                    }
                    _ => continue,
                };
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": result,
                });
                if to_client.send(reply.to_string()).is_err() {
                    return;
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_turn_starts_once_shutdown_has_begun() {
    let harness = harness();
    let (prompted, mut prompts) = mpsc::unbounded_channel();
    let finishes = BTreeMap::from([
        ("first", Arc::new(tokio::sync::Notify::new())),
        ("second", Arc::new(tokio::sync::Notify::new())),
    ]);
    let mut ids = BTreeMap::new();
    for (name, finish) in &finishes {
        let mut request = harness.request("Tidy the desktop", Strategy::Execute);
        request.executor = crate::COMPUTER_USE_EXECUTOR_ID.to_string();
        request.agent = Some(crate::InProcessLaunch(Arc::new(TurnsOnCue {
            name,
            prompts: prompted.clone(),
            finish: Arc::clone(finish),
        })));
        let started = harness.manager.delegate(request).await.expect("delegate");
        // Its turn runs, and a correction waits for the next one.
        assert_eq!(
            tokio::time::timeout(crate::test_support::WAIT, prompts.recv())
                .await
                .expect("the turn starts"),
            Some(*name)
        );
        assert_eq!(
            harness
                .manager
                .steer(
                    &started.id,
                    "Then the dock.".to_string(),
                    None,
                    &harness.env
                )
                .await
                .unwrap(),
            SteerOutcome::Queued
        );
        ids.insert(started.id, *name);
    }
    // Shutdown is held as it ends the first delegation it reaches; the other is still live.
    let (reached, mut ending) = mpsc::unbounded_channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    {
        let released = Arc::clone(&released);
        let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
        harness.manager.set_record_observer(Arc::new(move |record| {
            if record.status == DelegationStatus::Interrupted
                && !held.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                let _ = reached.send(record.id.clone());
                let released = released
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = released.recv_timeout(std::time::Duration::from_secs(10));
            }
        }));
    }
    let manager = harness.manager.clone();
    let shutdown = std::thread::spawn(move || manager.shutdown());
    let first = tokio::time::timeout(crate::test_support::WAIT, ending.recv())
        .await
        .expect("shutdown reaches a delegation")
        .expect("its id");
    // The other delegation's turn ends now, with its correction waiting.
    let (other_id, other) = ids
        .iter()
        .find(|(id, _)| **id != first)
        .map(|(id, name)| (id.clone(), *name))
        .expect("the other delegation");
    finishes[&other].notify_one();
    let prompted_during_shutdown =
        tokio::time::timeout(std::time::Duration::from_millis(1_000), prompts.recv())
            .await
            .ok()
            .flatten();
    release.send(()).expect("release shutdown");
    shutdown.join().expect("shutdown ends");

    assert_eq!(
        (
            prompted_during_shutdown,
            harness.manager.inner.live().contains_key(&other_id),
        ),
        (None, false)
    );
}

/// Waits until delegation `id` is no longer live, or `within` has passed; whether it went.
async fn let_go(harness: &crate::test_support::Harness, id: &str, within: Duration) -> bool {
    tokio::time::timeout(within, async {
        while harness.manager.inner.live().contains_key(id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn an_idle_executor_is_let_go_and_taken_up_again_by_a_steer() {
    let harness = harness();
    harness.manager.set_idle_release(Duration::from_millis(300));
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Fix the build", Strategy::Execute))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    let released = let_go(&harness, &started.id, crate::test_support::WAIT).await;
    let idle = harness.manager.get(&started.id).expect("get").status;
    let steered = harness
        .manager
        .steer(
            &started.id,
            "Then the tests".to_string(),
            None,
            &harness.env,
        )
        .await
        .expect("steer");
    let ended = until(&mut events, |record| {
        record.status == DelegationStatus::Idle
            && record.last_message.as_deref() == Some("Working on: Then the tests")
    })
    .await;

    assert_eq!(
        (
            released,
            idle,
            steered,
            ended.session_id,
            harness.log().iter().any(|method| method == "session/load"),
        ),
        (
            true,
            DelegationStatus::Idle,
            SteerOutcome::Started,
            started.session_id,
            true,
        )
    );
}

#[tokio::test]
async fn an_executor_that_cannot_take_its_session_up_again_is_kept() {
    let mut harness = harness();
    harness
        .env
        .insert("STAND_IN_SESSIONS".into(), "none".into());
    harness.manager.set_idle_release(Duration::from_millis(100));
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Fix the build", Strategy::Execute))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;

    assert!(!let_go(&harness, &started.id, Duration::from_millis(1_000)).await);
}

/// A goal snapshot as codex-acp reports it in `_meta.goal`.
fn goal_report(status: &str, tokens_used: i64, token_budget: Option<i64>) -> serde_json::Value {
    serde_json::json!({
        "objective": "Book a table at Rosa's",
        "status": status,
        "tokenBudget": token_budget,
        "tokensUsed": tokens_used,
        "timeUsedSeconds": 12,
        "createdAt": 1_710_000_000_000_i64,
        "updatedAt": 1_710_000_012_000_i64,
        "controlMethod": "_session/goal",
    })
}

/// The record JT keeps of a goal reported as `goal_report` reports it.
fn goal_kept(status: crate::GoalStatus, tokens_used: i64, token_budget: Option<i64>) -> GoalRecord {
    GoalRecord {
        status,
        token_budget,
        tokens_used,
        time_used_seconds: 12,
        created_at: 1_710_000_000_000,
        updated_at: 1_710_000_012_000,
    }
}

/// Has the stand-in report `reports` after each goal it is set: snapshots, native thread
/// statuses and words.
fn goal_reports(harness: &mut crate::test_support::Harness, reports: serde_json::Value) {
    harness
        .env
        .insert("STAND_IN_GOAL_SNAPSHOTS".into(), reports.to_string());
}

/// Every record the delegation announces until `done` holds for one, which comes last.
async fn records_until(
    events: &mut broadcast::Receiver<DelegationEvent>,
    done: impl Fn(&DelegationRecord) -> bool,
) -> Vec<DelegationRecord> {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(crate::test_support::WAIT, async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await {
                let finished = done(&record);
                seen.push(*record);
                if finished {
                    return;
                }
            }
        }
    })
    .await;
    assert!(found.is_ok(), "the delegation never got there: {seen:#?}");
    seen
}

/// Waits until JT has read the executor's report that its thread is idle.
async fn until_idle_reported(events: &mut broadcast::Receiver<DelegationEvent>) {
    let reported = tokio::time::timeout(crate::test_support::WAIT, async {
        loop {
            if let Ok(DelegationEvent::Update { update, .. }) = events.recv().await
                && crate::acp_client::native_thread_status(&update) == Some("idle")
            {
                return;
            }
        }
    })
    .await;
    assert!(reported.is_ok(), "the executor never reported idle");
}

#[tokio::test]
async fn a_codex_goal_snapshot_is_kept_on_the_delegation() {
    let mut harness = harness();
    goal_reports(
        &mut harness,
        serde_json::json!([{
            "objective": "Ship the goal update",
            "status": "active",
            "tokenBudget": null,
            "tokensUsed": 42,
            "timeUsedSeconds": 12,
            "createdAt": 1_710_000_000_000_i64,
            "updatedAt": 1_710_000_012_000_i64,
            "controlMethod": "_session/goal",
        }]),
    );
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Ship the goal update", Strategy::Goal))
        .await
        .expect("delegate");
    let kept = until(&mut events, |record| record.goal.is_some()).await;
    let saved = DelegationStore::new(harness.data.path().join("delegations"))
        .load(&started.id)
        .expect("load")
        .expect("saved");

    let expected = Some(goal_kept(crate::GoalStatus::Active, 42, None));
    assert_eq!(
        (kept.status, kept.goal, saved.goal),
        (DelegationStatus::Running, expected, expected)
    );
}

#[tokio::test]
async fn a_complete_goal_ends_the_work_as_met() {
    let mut harness = harness();
    // Codex goes on by itself between turns until the goal is complete.
    goal_reports(
        &mut harness,
        serde_json::json!([
            goal_report("active", 100, None),
            "idle",
            "active",
            "say Booked a table for two at 7",
            goal_report("complete", 900, None),
            "idle",
        ]),
    );
    let mut events = harness.manager.subscribe();
    harness
        .manager
        .delegate(harness.request("Book a table at Rosa's", Strategy::Goal))
        .await
        .expect("delegate");
    let mut seen = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let ended = seen.pop().expect("the end");

    assert_eq!(
        (
            seen.iter()
                .map(|record| record.status)
                .filter(|status| *status != DelegationStatus::Running)
                .collect::<Vec<_>>(),
            ended.goal,
            ended.last_message.as_deref(),
        ),
        (
            Vec::new(),
            Some(goal_kept(crate::GoalStatus::Complete, 900, None)),
            Some("Booked a table for two at 7"),
        )
    );
}

#[tokio::test]
async fn a_blocked_goal_waits_for_the_user() {
    let mut harness = harness();
    goal_reports(
        &mut harness,
        serde_json::json!([
            goal_report("active", 100, None),
            "say The booking site needs the user's sign-in",
            goal_report("blocked", 300, None),
            "idle",
        ]),
    );
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Book a table at Rosa's", Strategy::Goal))
        .await
        .expect("delegate");
    let mut seen = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let ended = seen.pop().expect("the end");

    // It stays open with its session, for the user's answer as a steer.
    assert_eq!(
        (
            seen.iter()
                .all(|record| record.status == DelegationStatus::Running),
            ended.goal,
            ended.last_message.as_deref(),
            ended.status.is_open(),
            ended.session_id,
        ),
        (
            true,
            Some(goal_kept(crate::GoalStatus::Blocked, 300, None)),
            Some("The booking site needs the user's sign-in"),
            true,
            started.session_id,
        )
    );
}

#[tokio::test]
async fn a_limited_goal_ends_as_out_of_budget_or_usage() {
    use crate::GoalStatus::BudgetLimited;
    use crate::GoalStatus::UsageLimited;
    // What codex-acp reports, and how the record ends.
    let cases = [
        (
            vec![goal_report("limited", 1_000, Some(1_000))],
            goal_kept(BudgetLimited, 1_000, Some(1_000)),
        ),
        (
            vec![goal_report("limited", 400, Some(1_000))],
            goal_kept(UsageLimited, 400, Some(1_000)),
        ),
        (
            vec![goal_report("limited", 400, None)],
            goal_kept(UsageLimited, 400, None),
        ),
        // A later report without the budget keeps the one the record has.
        (
            vec![
                goal_report("active", 100, Some(1_000)),
                goal_report("limited", 1_200, None),
            ],
            goal_kept(BudgetLimited, 1_200, Some(1_000)),
        ),
    ];
    for (reports, expected) in cases {
        let mut harness = harness();
        let mut reports = serde_json::Value::from(reports);
        reports
            .as_array_mut()
            .expect("reports")
            .push(serde_json::json!("idle"));
        goal_reports(&mut harness, reports.clone());
        let mut events = harness.manager.subscribe();
        harness
            .manager
            .delegate(harness.request("Book a table at Rosa's", Strategy::Goal))
            .await
            .expect("delegate");
        let ended = until(&mut events, |record| {
            record.status == DelegationStatus::Idle
        })
        .await;

        assert_eq!(ended.goal, Some(expected), "{reports}");
    }
}

/// A goal Codex works on between two turns when JT stops: the first turn ended with the goal
/// still active.
async fn a_goal_cut_off_by_a_restart(
    harness: &mut crate::test_support::Harness,
) -> (DelegationRecord, ExecutorManager) {
    goal_reports(
        harness,
        serde_json::json!([goal_report("active", 42, None), "idle"]),
    );
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(harness.request("Book a table at Rosa's", Strategy::Goal))
        .await
        .expect("delegate");
    until_idle_reported(&mut events).await;
    harness.manager.shutdown();
    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    (started, restarted)
}

#[tokio::test]
async fn a_goal_survives_a_restart_as_interrupted_with_its_record() {
    let mut harness = harness();
    let (started, restarted) = a_goal_cut_off_by_a_restart(&mut harness).await;

    let after = restarted.get(&started.id).expect("get");
    assert_eq!(
        (
            after.status,
            after.goal,
            after.goal_objective.as_deref(),
            after.session_id,
        ),
        (
            DelegationStatus::Interrupted,
            Some(goal_kept(crate::GoalStatus::Active, 42, None)),
            Some("Book a table at Rosa's"),
            started.session_id,
        )
    );
}

#[tokio::test]
async fn resuming_an_interrupted_goal_resumes_the_goal() {
    let mut harness = harness();
    let (started, restarted) = a_goal_cut_off_by_a_restart(&mut harness).await;
    // The same goal goes on in the same session: Codex keeps its usage.
    goal_reports(
        &mut harness,
        serde_json::json!([goal_report("active", 150, None)]),
    );
    let before = harness.log().len();
    let mut events = restarted.subscribe();

    let resumed = restarted
        .control(
            &started.id,
            crate::UserControl::Resume,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("resume");
    let going_on = until(&mut events, |record| {
        record.goal.is_some_and(|goal| goal.tokens_used == 150)
    })
    .await;

    let sent: Vec<String> = harness.log().into_iter().skip(before).collect();
    assert_eq!(
        (
            resumed.status,
            sent.contains(&"session/load".to_string()),
            sent.contains(&"session/new".to_string()),
            sent.iter().any(|line| line.starts_with("goal set ")),
            going_on.status,
            going_on.goal,
        ),
        (
            DelegationStatus::Running,
            true,
            false,
            true,
            DelegationStatus::Running,
            Some(goal_kept(crate::GoalStatus::Active, 150, None)),
        ),
        "{sent:?}"
    );
}

/// An agent JT serves itself that passes on the parameters of each `session/new` it gets and
/// ends each turn at once.
struct TellsItsSessionNew {
    opened: mpsc::UnboundedSender<serde_json::Value>,
}

impl crate::InProcessAgent for TellsItsSessionNew {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let opened = self.opened.clone();
        Box::pin(async move {
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                        "agentCapabilities": { "loadSession": false },
                    }),
                    Some("session/new") => {
                        let _ = opened.send(message["params"].clone());
                        serde_json::json!({ "sessionId": "told-session" })
                    }
                    Some("session/prompt") => serde_json::json!({ "stopReason": "end_turn" }),
                    _ => continue,
                };
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": result,
                });
                if to_client.send(reply.to_string()).is_err() {
                    return;
                }
            }
        })
    }
}

#[tokio::test]
async fn an_in_process_agent_is_told_its_delegation() {
    let harness = harness();
    let (opened, mut sessions) = mpsc::unbounded_channel();
    let mut request = harness.request("Make the briefing", Strategy::Execute);
    request.executor = crate::BRIEFING_EXECUTOR_ID.to_string();
    request.agent = Some(crate::InProcessLaunch(Arc::new(TellsItsSessionNew {
        opened,
    })));
    let started = harness.manager.delegate(request).await.expect("delegate");
    let params = tokio::time::timeout(crate::test_support::WAIT, sessions.recv())
        .await
        .expect("the session opens")
        .expect("its parameters");
    // The delegation's own id, under ACP's `_meta`, so the agent counts its work under it.
    assert_eq!(
        params["_meta"]["delegationId"].as_str(),
        Some(started.id.as_str())
    );
}

/// A goal's contract is kept on its record as it was asked for, and a retry after a restart
/// keeps it.
#[tokio::test]
async fn a_goals_contract_is_kept_on_its_record_and_on_retry() {
    let mut harness = harness();
    goal_reports(
        &mut harness,
        serde_json::json!([goal_report("active", 42, None), "idle"]),
    );
    let contract = crate::GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7 is booked".to_string(),
        stop_when: "Rosa's asks for a deposit".to_string(),
        ..crate::GoalContract::default()
    };
    let mut request = harness.request("Book a table at Rosa's", Strategy::Goal);
    request.contract = Some(contract.clone());
    let mut events = harness.manager.subscribe();
    let started = harness.manager.delegate(request).await.expect("delegate");
    until_idle_reported(&mut events).await;
    harness.manager.shutdown();
    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    let saved = restarted.get(&started.id).expect("get");

    let retried = restarted
        .control(
            &started.id,
            crate::UserControl::Retry,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("retry");

    assert_eq!(
        (
            started.contract,
            saved.contract,
            retried.attempt,
            retried.contract,
        ),
        (
            Some(contract.clone()),
            Some(contract.clone()),
            2,
            Some(contract),
        )
    );
}

/// What a budgeted goal is asked to be done as, in tests of its budget.
fn booked() -> crate::GoalContract {
    crate::GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7 is booked".to_string(),
        ..crate::GoalContract::default()
    }
}

/// A goal on Codex with `budget`, its contract `booked`.
fn budgeted_goal(harness: &crate::test_support::Harness, budget: i64) -> DelegateRequest {
    let mut request = harness.request("Book a table at Rosa's", Strategy::Goal);
    request.token_budget = Some(budget);
    request.contract = Some(booked());
    request
}

/// The stand-in's goal control takes a budget, as JT's patched codex-acp's does.
fn keeps_budgets(harness: &mut crate::test_support::Harness) {
    harness
        .env
        .insert("STAND_IN_GOAL_BUDGET".into(), "1".into());
}

/// The budgets the stand-in was set with, in order.
fn budgets_set(harness: &crate::test_support::Harness) -> Vec<String> {
    harness
        .log()
        .into_iter()
        .filter(|line| line.starts_with("goal budget "))
        .collect()
}

/// Codex keeps the budget: the goal's first set carries it, Codex reports it on its snapshots
/// and reports the goal `limited` once spent, which ends the work out of budget. JT sends no
/// pause of its own.
#[tokio::test]
async fn a_codex_goal_is_set_with_its_budget_and_codex_limits_it() {
    let mut harness = harness();
    keeps_budgets(&mut harness);
    goal_reports(
        &mut harness,
        serde_json::json!([
            goal_report("active", 400, Some(1_000)),
            goal_report("limited", 1_200, Some(1_000)),
            "idle",
        ]),
    );
    let mut events = harness.manager.subscribe();
    harness
        .manager
        .delegate(budgeted_goal(&harness, 1_000))
        .await
        .expect("delegate");
    let mut seen = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle
    })
    .await;
    let ended = seen.pop().expect("the end");
    let log = harness.log();
    let set = log
        .iter()
        .position(|line| line == "goal set Book a table at Rosa's");
    let budget = log.iter().position(|line| line == "goal budget 1000");
    // No money in what JT keeps of the goal.
    let mut fields = serde_json::to_value(ended.goal)
        .expect("the goal")
        .as_object()
        .expect("the goal's fields")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    fields.sort();

    assert_eq!(
        (
            set.is_some() && set < budget,
            budgets_set(&harness),
            log.iter().any(|line| line.starts_with("goal pause")),
            seen.iter()
                .all(|record| record.status == DelegationStatus::Running),
            ended.goal,
            ended.contract,
            fields,
        ),
        (
            true,
            vec!["goal budget 1000".to_string()],
            false,
            true,
            Some(goal_kept(
                crate::GoalStatus::BudgetLimited,
                1_200,
                Some(1_000)
            )),
            Some(booked()),
            [
                "createdAt",
                "status",
                "timeUsedSeconds",
                "tokenBudget",
                "tokensUsed",
                "updatedAt",
            ]
            .map(str::to_string)
            .to_vec(),
        ),
        "{log:?}"
    );
}

/// A steer sets the goal to its words without a budget, so Codex keeps the one it has, and so
/// does the record.
#[tokio::test]
async fn a_steer_keeps_codexs_budget() {
    let mut harness = harness();
    keeps_budgets(&mut harness);
    goal_reports(
        &mut harness,
        serde_json::json!([goal_report("active", 100, Some(1_000)), "idle"]),
    );
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(budgeted_goal(&harness, 1_000))
        .await
        .expect("delegate");
    until(&mut events, |record| {
        record.goal.is_some_and(|goal| goal.tokens_used == 100)
    })
    .await;
    until_idle_reported(&mut events).await;

    harness
        .manager
        .steer(
            &started.id,
            "Book a table for three instead".to_string(),
            None,
            &harness.env,
        )
        .await
        .expect("steer");
    until_idle_reported(&mut events).await;

    assert_eq!(
        (
            harness
                .log()
                .contains(&"goal set Book a table for three instead".to_string()),
            budgets_set(&harness),
            harness
                .manager
                .get(&started.id)
                .expect("get")
                .goal
                .and_then(|goal| goal.token_budget),
        ),
        (true, vec!["goal budget 1000".to_string()], Some(1_000)),
        "{:?}",
        harness.log()
    );
}

/// A budget is refused, with why, where the executor cannot keep it: one without goal control,
/// and a codex-acp whose goal control takes no budget, as a stock one. Nothing of the work starts.
#[tokio::test]
async fn a_budget_is_refused_where_the_executor_cannot_keep_it() {
    // Without goal control, and with goal control but without `STAND_IN_GOAL_BUDGET`.
    for setting in [Some("STAND_IN_NO_GOAL"), None] {
        let mut harness = harness();
        if let Some(setting) = setting {
            harness.env.insert(setting.into(), "1".into());
        }
        let result = harness
            .manager
            .delegate(budgeted_goal(&harness, 5_000))
            .await;
        let log = harness.log();

        assert_eq!(
            (
                result
                    .map(|record| record.id)
                    .map_err(|error| error.to_string()),
                harness
                    .manager
                    .list()
                    .expect("list")
                    .iter()
                    .map(|record| record.status)
                    .collect::<Vec<_>>(),
                log.iter()
                    .any(|line| line.contains("goal") || line == "session/prompt"),
            ),
            (
                Err(
                    "this executor does not keep a token budget for a goal: leave out \
                     token_budget"
                        .to_string()
                ),
                vec![DelegationStatus::Failed],
                false,
            ),
            "{setting:?}: {log:?}"
        );
    }
}

/// A goal retried after a restart keeps the budget and contract it was asked for: the new run's
/// first set gives Codex the budget again.
#[tokio::test]
async fn a_retried_goal_keeps_its_budget_and_contract() {
    let mut harness = harness();
    keeps_budgets(&mut harness);
    goal_reports(
        &mut harness,
        serde_json::json!([goal_report("active", 42, Some(1_000)), "idle"]),
    );
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(budgeted_goal(&harness, 1_000))
        .await
        .expect("delegate");
    until_idle_reported(&mut events).await;
    harness.manager.shutdown();
    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    goal_reports(
        &mut harness,
        serde_json::json!([goal_report("active", 7, Some(1_000))]),
    );
    let before = harness.log().len();
    let mut events = restarted.subscribe();

    let retried = restarted
        .control(
            &started.id,
            crate::UserControl::Retry,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("retry");
    let going_on = until(&mut events, |record| {
        record.goal.is_some_and(|goal| goal.tokens_used == 7)
    })
    .await;

    assert_eq!(
        (
            retried.attempt,
            retried.contract,
            going_on.goal,
            harness
                .log()
                .into_iter()
                .skip(before)
                .filter(|line| line.starts_with("goal budget "))
                .collect::<Vec<_>>(),
        ),
        (
            2,
            Some(booked()),
            Some(goal_kept(crate::GoalStatus::Active, 7, Some(1_000))),
            vec!["goal budget 1000".to_string()],
        )
    );
}
