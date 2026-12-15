use std::collections::BTreeMap;
use std::path::PathBuf;

use codex_executor::DelegationStore;
use codex_executor::DraftField;
use codex_executor::GoalRecord;
use codex_executor::InteractionOption;
use codex_executor::PendingDraft;
use codex_executor::PendingInteraction;
use codex_executor::Strategy;
use codex_executor::protocol::SessionUpdate;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::outgoing_message::OutgoingEnvelope;
use crate::outgoing_message::OutgoingMessage;

const WAIT: Duration = Duration::from_secs(5);

fn record(instruction: &str, status: RecordStatus) -> DelegationRecord {
    DelegationRecord {
        conversation_id: Some("thread-1".to_string()),
        status,
        ..DelegationRecord::new(
            "codex",
            PathBuf::from("/work"),
            instruction.to_string(),
            Strategy::Execute,
        )
    }
}

fn manager_with(records: &[DelegationRecord]) -> (tempfile::TempDir, ExecutorManager) {
    let folder = tempfile::tempdir().expect("folder");
    let store = DelegationStore::new(folder.path().join("delegations"));
    for record in records {
        store.save(record).expect("save");
    }
    let manager = ExecutorManager::new(store, None, BTreeMap::new(), None);
    (folder, manager)
}

fn notified(envelope: OutgoingEnvelope) -> Delegation {
    let OutgoingEnvelope::Broadcast {
        message: OutgoingMessage::AppServerNotification(envelope),
    } = envelope
    else {
        panic!("expected a broadcast notification, got {envelope:?}");
    };
    let ServerNotification::DelegationUpdated(notification) = envelope.notification else {
        panic!(
            "expected delegation/updated, got {:?}",
            envelope.notification
        );
    };
    notification.delegation
}

#[test]
fn a_delegation_shows_its_work_state_words_and_waits() {
    let mut waiting = record("Fix the build", RecordStatus::Waiting);
    waiting.created_at = 1_700_000_000_123;
    waiting.updated_at = 1_700_000_005_999;
    waiting.last_message = Some("Running the tests".to_string());
    // The user took control while the work asked them something.
    waiting.holder = Holder::User;
    waiting.pending = vec![
        PendingInteraction {
            id: "a".to_string(),
            tool_call_id: "call-1".to_string(),
            title: Some("Run cargo test".to_string()),
            options: Vec::new(),
            note: None,
            draft: None,
        },
        PendingInteraction {
            id: "b".to_string(),
            tool_call_id: "call-2".to_string(),
            title: None,
            options: Vec::new(),
            note: None,
            draft: None,
        },
    ];
    assert_eq!(
        delegation(&waiting),
        Delegation {
            id: waiting.id.clone(),
            executor: "codex".to_string(),
            thread_id: Some("thread-1".to_string()),
            instruction: "Fix the build".to_string(),
            status: DelegationStatus::Waiting,
            last_message: Some("Running the tests".to_string()),
            last_error: None,
            waiting_for: vec![
                DelegationRequest {
                    id: "a".to_string(),
                    title: "Run cargo test".to_string(),
                    options: Vec::new(),
                },
                DelegationRequest {
                    id: "b".to_string(),
                    title: "an action".to_string(),
                    options: Vec::new(),
                },
            ],
            waiting_draft: None,
            holder: DelegationHolder::User,
            resume_observation_required: false,
            goal: None,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_005,
        }
    );
}

/// `delegation/read` gives the goal: its objective, status, tokens used, budget, what is left of
/// the budget, and time.
#[test]
fn a_delegations_goal_is_in_its_record() {
    let mut spent = record("Book a table at Rosa's", RecordStatus::Idle);
    spent.strategy = Strategy::Goal;
    spent.goal_objective = Some("Book a table at Rosa's on Friday at 7 for two".to_string());
    spent.goal = Some(GoalRecord {
        status: GoalStatus::BudgetLimited,
        token_budget: Some(5_000),
        tokens_used: 5_250,
        time_used_seconds: 95,
        created_at: 1_700_000_000_123,
        updated_at: 1_700_000_095_999,
    });
    let mut working = record("Keep the build green", RecordStatus::Running);
    working.strategy = Strategy::Goal;
    working.goal = Some(GoalRecord {
        status: GoalStatus::Active,
        token_budget: Some(10_000),
        tokens_used: 2_500,
        time_used_seconds: 30,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_030_000,
    });
    let mut unbudgeted = record("Find a flat", RecordStatus::Running);
    unbudgeted.strategy = Strategy::Goal;
    unbudgeted.goal = Some(GoalRecord {
        status: GoalStatus::Active,
        token_budget: None,
        tokens_used: 1_200,
        time_used_seconds: 12,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_012_000,
    });
    // A goal JT drives, which its judge blocked: its executor reports no tokens spent.
    let mut driven = record("Find a table at Rosa's", RecordStatus::Idle);
    driven.strategy = Strategy::Goal;
    driven.goal = Some(GoalRecord {
        status: GoalStatus::Blocked,
        token_budget: None,
        tokens_used: 0,
        time_used_seconds: 300,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_300_000,
    });
    driven.goal_loop = Some(codex_executor::GoalLoop {
        turns_used: 4,
        consecutive_parse_failures: 0,
        consecutive_transport_failures: 0,
    });
    driven.last_error =
        Some("judged unachievable: Rosa's takes bookings only by phone".to_string());
    let plain = record("Fix the build", RecordStatus::Idle);
    let (_folder, manager) = manager_with(&[
        spent.clone(),
        working.clone(),
        unbudgeted.clone(),
        driven.clone(),
        plain.clone(),
    ]);
    let read_goal = |id: &str| {
        read(
            &manager,
            DelegationReadParams {
                id: id.to_string(),
                ..Default::default()
            },
        )
        .expect("read")
        .delegation
        .goal
    };

    assert_eq!(
        [
            read_goal(&spent.id),
            read_goal(&working.id),
            read_goal(&unbudgeted.id),
            read_goal(&driven.id),
            read_goal(&plain.id),
        ],
        [
            // Spent past its budget: nothing is left, never less.
            Some(DelegationGoal {
                objective: "Book a table at Rosa's on Friday at 7 for two".to_string(),
                status: ThreadGoalStatus::BudgetLimited,
                token_budget: Some(5_000),
                tokens_used: Some(5_250),
                remaining_tokens: Some(0),
                turns_used: None,
                max_turns: None,
                reason: None,
                time_used_seconds: 95,
                created_at: 1_700_000_000,
                updated_at: 1_700_000_095,
            }),
            // Without a later goal of JT's, the objective is the work as it was handed over.
            Some(DelegationGoal {
                objective: "Keep the build green".to_string(),
                status: ThreadGoalStatus::Active,
                token_budget: Some(10_000),
                tokens_used: Some(2_500),
                remaining_tokens: Some(7_500),
                turns_used: None,
                max_turns: None,
                reason: None,
                time_used_seconds: 30,
                created_at: 1_700_000_000,
                updated_at: 1_700_000_030,
            }),
            // No budget, so nothing is left of one.
            Some(DelegationGoal {
                objective: "Find a flat".to_string(),
                status: ThreadGoalStatus::Active,
                token_budget: None,
                tokens_used: Some(1_200),
                remaining_tokens: None,
                turns_used: None,
                max_turns: None,
                reason: None,
                time_used_seconds: 12,
                created_at: 1_700_000_000,
                updated_at: 1_700_000_012,
            }),
            // Tokens unknown, not none; its turns of twenty, and why it is blocked.
            Some(DelegationGoal {
                objective: "Find a table at Rosa's".to_string(),
                status: ThreadGoalStatus::Blocked,
                token_budget: None,
                tokens_used: None,
                remaining_tokens: None,
                turns_used: Some(4),
                max_turns: Some(20),
                reason: Some(
                    "judged unachievable: Rosa's takes bookings only by phone".to_string()
                ),
                time_used_seconds: 300,
                created_at: 1_700_000_000,
                updated_at: 1_700_000_300,
            }),
            // Work that is not a goal has none.
            None,
        ]
    );
    // The list and each change sent to clients carry the same goal.
    let listed = list(&manager, DelegationListParams::default()).expect("list");
    let listed_spent = listed
        .data
        .iter()
        .find(|delegation| delegation.id == spent.id)
        .expect("listed");
    assert_eq!(listed_spent.goal, read_goal(&spent.id));
}

#[test]
fn a_waiting_draft_is_in_the_delegation() {
    // A long body with line breaks, as a real message would have: nothing of it is cut.
    let body = format!(
        "Hi Sam,\n\n{}\nThanks,\nJT's user",
        "The venue moved to the north hall; doors open at six.\n".repeat(60)
    );
    let mut waiting = record("Write to Sam about the venue", RecordStatus::Waiting);
    waiting.pending = vec![
        // An earlier question without a draft keeps the title list as it was.
        PendingInteraction {
            id: "a".to_string(),
            tool_call_id: "call-1".to_string(),
            title: Some("Open Mail".to_string()),
            options: Vec::new(),
            note: None,
            draft: None,
        },
        PendingInteraction {
            id: "b".to_string(),
            tool_call_id: "call-2".to_string(),
            title: Some("Send this message to Sam".to_string()),
            options: Vec::new(),
            note: None,
            draft: Some(PendingDraft {
                kind: "message".to_string(),
                target: "sam@example.com".to_string(),
                fields: vec![
                    DraftField {
                        name: "subject".to_string(),
                        value: "Venue change".to_string(),
                    },
                    DraftField {
                        name: "body".to_string(),
                        value: body.clone(),
                    },
                ],
                hash: "ab".repeat(32),
                expires_at: 1_700_001_800_999,
            }),
        },
    ];

    let shown = delegation(&waiting);
    assert_eq!(
        shown.waiting_for,
        vec![
            DelegationRequest {
                id: "a".to_string(),
                title: "Open Mail".to_string(),
                options: Vec::new(),
            },
            DelegationRequest {
                id: "b".to_string(),
                title: "Send this message to Sam".to_string(),
                options: Vec::new(),
            },
        ]
    );
    assert_eq!(
        shown.waiting_draft,
        Some(DelegationDraft {
            request_id: "b".to_string(),
            hash: "ab".repeat(32),
            kind: "message".to_string(),
            target: "sam@example.com".to_string(),
            fields: vec![
                DelegationDraftField {
                    name: "subject".to_string(),
                    value: "Venue change".to_string(),
                },
                DelegationDraftField {
                    name: "body".to_string(),
                    value: body.clone(),
                },
            ],
            expires_at: 1_700_001_800,
        })
    );
    // The HUD reads it under this name, every character of the body included.
    assert_eq!(
        serde_json::to_value(&shown).expect("json")["waitingDraft"],
        serde_json::json!({
            "requestId": "b",
            "hash": "ab".repeat(32),
            "kind": "message",
            "target": "sam@example.com",
            "fields": [
                { "name": "subject", "value": "Venue change" },
                { "name": "body", "value": body },
            ],
            "expiresAt": 1_700_001_800,
        })
    );
}

#[test]
fn only_a_bundle_id_names_the_app_to_bring_forward() {
    assert_eq!(
        [
            "com.apple.TextEdit",
            "org.mozilla.firefox",
            "TextEdit",
            "Visual Studio Code",
            "com..broken",
            "",
        ]
        .map(is_bundle_id),
        [true, true, false, false, false, false]
    );
}

#[test]
fn a_take_on_a_task_whose_app_is_notes_activates_com_apple_notes() {
    // The task's driver's app list, as `list_apps` answers.
    let apps = serde_json::json!({ "apps": [
        { "pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes" },
        { "pid": 20, "name": "Mail", "bundle_id": "com.apple.mail" },
    ] });
    assert_eq!(
        [
            app_to_activate("Notes", Some(&apps)),
            app_to_activate("notes.app", Some(&apps)),
            app_to_activate("com.apple.mail", Some(&apps)),
            // Without the driver's list a bundle id still names its app.
            app_to_activate("com.apple.TextEdit", None),
            // A name nothing resolves brings nothing forward.
            app_to_activate("Notes", None),
            app_to_activate("Pages", Some(&apps)),
        ],
        [
            Some("com.apple.Notes".to_string()),
            Some("com.apple.Notes".to_string()),
            Some("com.apple.mail".to_string()),
            Some("com.apple.TextEdit".to_string()),
            None,
            None,
        ]
    );
}

#[test]
fn the_list_pages_newest_first_and_open_work_keeps_what_jt_was_doing_when_it_stopped() {
    let records: Vec<DelegationRecord> = (0..3)
        .map(|index| {
            let mut record = record(&format!("work {index}"), RecordStatus::Idle);
            record.updated_at += index;
            record
        })
        .collect();
    let mut left_running = record("left running", RecordStatus::Running);
    left_running.updated_at = records[0].updated_at - 1;
    let (_folder, manager) = manager_with(&[records, vec![left_running]].concat());

    let first = list(
        &manager,
        DelegationListParams {
            limit: Some(2),
            ..Default::default()
        },
    )
    .expect("first page");
    let second = list(
        &manager,
        DelegationListParams {
            cursor: first.next_cursor.clone(),
            limit: Some(2),
            ..Default::default()
        },
    )
    .expect("second page");
    let instructions = |page: &DelegationListResponse| {
        page.data
            .iter()
            .map(|delegation| delegation.instruction.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(instructions(&first), vec!["work 2", "work 1"]);
    assert!(first.next_cursor.is_some());
    assert_eq!(instructions(&second), vec!["work 0", "left running"]);
    assert_eq!(second.next_cursor, None);
    // A record left working by an earlier JT is not running now: it was interrupted.
    assert_eq!(second.data[1].status, DelegationStatus::Interrupted);

    let open = list(
        &manager,
        DelegationListParams {
            open: Some(true),
            ..Default::default()
        },
    )
    .expect("open work");
    assert_eq!(instructions(&open), vec!["left running"]);
    assert!(
        list(
            &manager,
            DelegationListParams {
                cursor: Some("9".to_string()),
                ..Default::default()
            },
        )
        .is_err()
    );
}

#[test]
fn open_work_includes_interrupted_work() {
    let records: Vec<DelegationRecord> = [
        ("left starting", RecordStatus::Starting),
        ("left running", RecordStatus::Running),
        ("left waiting", RecordStatus::Waiting),
        ("paused", RecordStatus::Paused),
        ("interrupted at shutdown", RecordStatus::Interrupted),
        ("finished", RecordStatus::Idle),
        ("stopped", RecordStatus::Stopped),
        ("failed", RecordStatus::Failed),
    ]
    .into_iter()
    .zip(0_i64..)
    .map(|((instruction, status), index)| {
        let mut record = record(instruction, status);
        // Each a millisecond older than the one before; read from the clock, two records made
        // a millisecond apart would tie, and a tie lists the later-made record first.
        record.updated_at = 1_700_000_000_000 - index;
        record
    })
    .collect();
    let (_folder, manager) = manager_with(&records);

    let open = list(
        &manager,
        DelegationListParams {
            open: Some(true),
            ..Default::default()
        },
    )
    .expect("open work");

    assert_eq!(
        open.data
            .iter()
            .map(|delegation| (delegation.instruction.as_str(), delegation.status))
            .collect::<Vec<_>>(),
        vec![
            ("left starting", DelegationStatus::Interrupted),
            ("left running", DelegationStatus::Interrupted),
            ("left waiting", DelegationStatus::Interrupted),
            ("paused", DelegationStatus::Paused),
            ("interrupted at shutdown", DelegationStatus::Interrupted),
        ]
    );
}

#[test]
fn pagination_keeps_remaining_work_when_the_cursor_record_disappears() {
    let mut older = record("older work", RecordStatus::Idle);
    older.updated_at = 100;
    let mut newer = record("newer work", RecordStatus::Idle);
    newer.updated_at = 200;
    let (folder, manager) = manager_with(&[older.clone(), newer.clone()]);
    let first = list(
        &manager,
        DelegationListParams {
            limit: Some(1),
            ..Default::default()
        },
    )
    .expect("first page");
    assert_eq!(first.data, vec![delegation(&newer)]);

    // The next page must not depend on the cursor's row still occupying a slot.
    // Finishing work similarly removes a row from an open-only list.
    std::fs::remove_file(
        folder
            .path()
            .join("delegations")
            .join(format!("{}.json", newer.id)),
    )
    .expect("remove cursor record");
    let second = list(
        &manager,
        DelegationListParams {
            cursor: first.next_cursor,
            limit: Some(1),
            ..Default::default()
        },
    )
    .expect("second page");
    assert_eq!(second.data, vec![delegation(&older)]);
    assert_eq!(second.next_cursor, None);
}

#[tokio::test]
async fn changes_go_out_at_once_and_words_at_most_once_a_second() {
    let talking = record("Write the report", RecordStatus::Idle);
    let (_folder, manager) = manager_with(std::slice::from_ref(&talking));
    let (events_tx, events_rx) = broadcast::channel(16);
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(16);
    let _forwarder = AbortOnDropHandle::new(tokio::spawn(forward(
        manager,
        events_rx,
        Arc::new(OutgoingMessageSender::new(outgoing_tx)),
    )));

    let changed = record("Fix the build", RecordStatus::Running);
    events_tx
        .send(DelegationEvent::Changed(Box::new(changed.clone())))
        .expect("send");
    let first = timeout(WAIT, outgoing_rx.recv())
        .await
        .expect("a change goes out")
        .expect("open");
    assert_eq!(notified(first), delegation(&changed));

    events_tx
        .send(DelegationEvent::Update {
            id: talking.id.clone(),
            update: Box::new(SessionUpdate::AgentMessage(Some("Writing".to_string()))),
        })
        .expect("send");
    let words = timeout(WAIT, outgoing_rx.recv())
        .await
        .expect("the first words go out")
        .expect("open");
    assert_eq!(notified(words).id, talking.id);

    // After the first emission, a burst is held until the next interval.
    for word in [" the", " report", "."] {
        events_tx
            .send(DelegationEvent::Update {
                id: talking.id.clone(),
                update: Box::new(SessionUpdate::AgentMessage(Some(word.to_string()))),
            })
            .expect("send");
    }
    assert!(
        timeout(WORDS_INTERVAL / 2, outgoing_rx.recv())
            .await
            .is_err()
    );
    let words = timeout(WAIT, outgoing_rx.recv())
        .await
        .expect("the words go out")
        .expect("open");
    assert_eq!(notified(words).id, talking.id);
    // The three updates went out as one.
    assert!(
        timeout(WORDS_INTERVAL * 2, outgoing_rx.recv())
            .await
            .is_err()
    );
}

#[test]
fn pagination_breaks_timestamp_ties_and_excludes_newer_insertions() {
    let records: Vec<_> = ["a", "b", "c"]
        .map(|id| DelegationRecord {
            id: id.to_string(),
            updated_at: 100,
            ..record(id, RecordStatus::Idle)
        })
        .into();
    let (folder, manager) = manager_with(&records);
    let first = list(
        &manager,
        DelegationListParams {
            limit: Some(1),
            ..Default::default()
        },
    )
    .expect("first page");
    assert_eq!(first.data, vec![delegation(&records[2])]);
    DelegationStore::new(folder.path().join("delegations"))
        .save(&record("new work", RecordStatus::Idle))
        .expect("insert newer work");
    let second = list(
        &manager,
        DelegationListParams {
            cursor: first.next_cursor,
            ..Default::default()
        },
    )
    .expect("second page");
    assert_eq!(
        second.data,
        vec![delegation(&records[1]), delegation(&records[0])]
    );
    assert_eq!(second.next_cursor, None);
}

#[tokio::test]
async fn a_failed_briefing_can_be_retried() {
    use codex_protocol::config_types::WebSearchMode;
    use core_test_support::responses::start_mock_server;
    use core_test_support::test_codex::test_codex;

    // With web search turned off, a briefing run fails at once and says why, before any call to
    // the model: the retried run shows it ran as JT's briefing agent.
    let brain = start_mock_server().await;
    let test = test_codex()
        .with_config(|config| {
            config
                .web_search_mode
                .set(WebSearchMode::Disabled)
                .expect("web search can be turned off");
        })
        .build(&brain)
        .await
        .expect("conversation");
    let failed = DelegationRecord {
        executor: codex_executor::BRIEFING_EXECUTOR_ID.to_string(),
        conversation_id: Some(test.session_configured.thread_id.to_string()),
        last_error: Some("The search provider did not answer.".to_string()),
        ..record(
            "A briefing with the weather in Boston and the day's main news.",
            RecordStatus::Failed,
        )
    };
    DelegationStore::new(test.codex_home_path().join("delegations"))
        .save(&failed)
        .expect("save");
    let (outgoing_tx, _outgoing_rx) = mpsc::channel(64);
    let delegations = Delegations::new(
        &test.config,
        Arc::new(OutgoingMessageSender::new(outgoing_tx)),
        Arc::clone(&test.thread_manager),
    );

    let retried = delegations
        .control(
            DelegationControlParams {
                id: failed.id.clone(),
                action: DelegationControlAction::Retry,
                expected_status: DelegationStatus::Failed,
            },
            Authority::User,
        )
        .await
        .expect("a failed briefing can be retried");
    assert_eq!(
        (
            retried.delegation.id.as_str(),
            retried.delegation.executor.as_str()
        ),
        (failed.id.as_str(), "briefing")
    );
    assert_ne!(retried.delegation.status, DelegationStatus::Failed);

    // A worker's turn ends idle, its result in its last words.
    let ended = timeout(Duration::from_secs(30), async {
        loop {
            let record = delegations.manager.get(&failed.id).expect("record");
            if matches!(record.status, RecordStatus::Idle | RecordStatus::Failed) {
                break record;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the new run ends");
    assert!(
        ended
            .last_message
            .as_deref()
            .is_some_and(|message| message
                .starts_with("The briefing could not be made: JT has no web search")),
        "{ended:?}"
    );
}

#[tokio::test]
async fn a_briefing_run_that_fails_shows_failed_and_can_be_retried() {
    use codex_core::ScheduledRun;
    use codex_core::ScheduledTask;
    use codex_executor::Authority;
    use codex_protocol::config_types::WebSearchMode;
    use core_test_support::responses::start_mock_server;
    use core_test_support::test_codex::test_codex;

    // A real run that fails: with web search turned off a briefing cannot be made.
    let brain = start_mock_server().await;
    let test = test_codex()
        .with_config(|config| {
            config
                .web_search_mode
                .set(WebSearchMode::Disabled)
                .expect("web search can be turned off");
        })
        .build(&brain)
        .await
        .expect("conversation");
    let (outgoing_tx, _outgoing_rx) = mpsc::channel(64);
    let delegations = Delegations::new(
        &test.config,
        Arc::new(OutgoingMessageSender::new(outgoing_tx)),
        Arc::clone(&test.thread_manager),
    );
    let task = ScheduledTask {
        instruction: "A briefing with the weather in Boston and the day's main news.".to_string(),
        executor: codex_executor::BRIEFING_EXECUTOR_ID.to_string(),
        app: None,
        browser: None,
        cwd: test.cwd_path().to_path_buf(),
        attachments: Vec::new(),
        conversation_id: test.session_configured.thread_id.to_string(),
        authority: Authority::AskUser,
        goal: None,
    };
    let run = ScheduledRun {
        schedule_id: "sched-briefing".to_string(),
        name: "every morning at 7".to_string(),
        due_at: "2026-10-22 07:00 EDT".to_string(),
        late: false,
    };
    let id = codex_core::start_work(
        &test.thread_manager,
        &test.config,
        task.work(&run).expect("work"),
    )
    .await
    .expect("started")
    .id;
    let ended = || async {
        timeout(Duration::from_secs(30), async {
            loop {
                let record = delegations.manager.get(&id).expect("record");
                if !record.status.is_working() {
                    break record;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the run ends")
    };

    // The task view reads it as failed, with why, and offers Retry for it.
    let failed = delegation(&ended().await);
    assert_eq!(
        (
            failed.status,
            failed.last_message.as_deref().is_some_and(|message| message
                .starts_with("The briefing could not be made: JT has no web search"))
        ),
        (DelegationStatus::Failed, true),
        "{failed:?}"
    );

    let retried = delegations
        .control(
            DelegationControlParams {
                id: id.clone(),
                action: DelegationControlAction::Retry,
                expected_status: failed.status,
            },
            crate::user_authority::Authority::User,
        )
        .await
        .expect("a failed run can be retried");
    assert_ne!(retried.delegation.status, DelegationStatus::Failed);
    // The new run fails the same way, and reads failed again.
    assert_eq!(delegation(&ended().await).status, DelegationStatus::Failed);
}

/// A stand-in for one of JT's own workers whose result says the task failed, as a worker's does
/// when its driver tool is declined: the result with its receipt, then the turn's end.
struct FailingWorker;

impl codex_executor::InProcessAgent for FailingWorker {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async move {
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": codex_executor::protocol::PROTOCOL_VERSION,
                        "agentCapabilities": { "loadSession": false },
                    }),
                    Some("session/new") => serde_json::json!({ "sessionId": "worker-session" }),
                    Some("session/prompt") => {
                        let said = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "worker-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {
                                        "type": "text",
                                        "text": "The driver tool was declined.\n\nReceipt: failed; 2 of 30 \
                                                 steps, 1s of work, 0 tokens; actions 0 succeeded, 1 \
                                                 failed, 0 unknown.",
                                    },
                                },
                            },
                        });
                        if to_client.send(said.to_string()).is_err() {
                            return;
                        }
                        serde_json::json!({ "stopReason": "end_turn" })
                    }
                    _ => continue,
                };
                let reply =
                    serde_json::json!({ "jsonrpc": "2.0", "id": message["id"], "result": result });
                if to_client.send(reply.to_string()).is_err() {
                    return;
                }
            }
        })
    }
}

#[tokio::test]
async fn a_computer_use_run_that_fails_shows_failed_and_can_be_retried() {
    let (folder, manager) = manager_with(&[]);
    let mut events = manager.subscribe();
    let request = || codex_executor::DelegateRequest {
        executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
        conversation_id: Some("thread-1".to_string()),
        call_id: None,
        call_arguments: None,
        cwd: folder.path().to_path_buf(),
        instruction: "Open the note".to_string(),
        attachments: Vec::new(),
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: codex_executor::Authority::AskUser,
        env: BTreeMap::new(),
        agent: Some(codex_executor::InProcessLaunch(Arc::new(FailingWorker))),
    };
    let id = manager.delegate(request()).await.expect("delegate").id;
    let ended = timeout(WAIT, async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await
                && record.id == id
                && record.status == RecordStatus::Idle
            {
                break *record;
            }
        }
    })
    .await
    .expect("the run ends");

    // Its record reads idle with the failure in its last words; the user sees it failed.
    assert_eq!(
        (ended.status, delegation(&ended).status),
        (RecordStatus::Idle, DelegationStatus::Failed)
    );
    let retried = manager
        .retry(
            &id,
            RecordStatus::Idle,
            &BTreeMap::new(),
            codex_executor::InProcessLaunch(Arc::new(FailingWorker)),
        )
        .await
        .expect("a failed run can be retried");
    assert_eq!(retried.attempt, 2);
}

fn interaction_option(id: &str, name: &str, kind: &str) -> InteractionOption {
    InteractionOption {
        id: id.to_string(),
        name: name.to_string(),
        kind: kind.to_string(),
    }
}

fn request_option(id: &str, name: &str, kind: DelegationOptionKind) -> DelegationRequestOption {
    DelegationRequestOption {
        id: id.to_string(),
        name: name.to_string(),
        kind,
    }
}

/// Each waiting request reaches clients as its id, its title and its options, each option by
/// JT's short handle with its name and kind; the executor's own option ids stay with JT.
#[test]
fn waiting_for_carries_id_title_and_handles() {
    let long_id = "o".repeat(5_000);
    let mut waiting = record("Tidy the downloads", RecordStatus::Waiting);
    waiting.pending = vec![
        PendingInteraction {
            id: "first".to_string(),
            tool_call_id: "call-1".to_string(),
            title: Some("Delete 3 files".to_string()),
            options: vec![
                interaction_option("allow", "Allow", "allow_once"),
                interaction_option(
                    "allow_for_session",
                    "Allow for this session",
                    "allow_always",
                ),
                interaction_option(&long_id, "Don't allow", "reject_once"),
                interaction_option("never", "Never allow", "reject_always"),
            ],
            note: None,
            draft: None,
        },
        PendingInteraction {
            id: "second".to_string(),
            tool_call_id: "call-2".to_string(),
            title: None,
            options: vec![interaction_option("_vendor", "Ask later", "_snooze")],
            note: None,
            draft: None,
        },
    ];

    let shown = delegation(&waiting).waiting_for;

    assert_eq!(
        shown,
        vec![
            DelegationRequest {
                id: "first".to_string(),
                title: "Delete 3 files".to_string(),
                options: vec![
                    request_option("1", "Allow", DelegationOptionKind::AllowOnce),
                    request_option(
                        "2",
                        "Allow for this session",
                        DelegationOptionKind::AllowAlways
                    ),
                    request_option("3", "Don't allow", DelegationOptionKind::RejectOnce),
                    request_option("4", "Never allow", DelegationOptionKind::RejectAlways),
                ],
            },
            DelegationRequest {
                id: "second".to_string(),
                title: "an action".to_string(),
                options: vec![request_option(
                    "1",
                    "Ask later",
                    DelegationOptionKind::Other
                )],
            },
        ]
    );
    let sent = serde_json::to_string(&shown).expect("serialize");
    assert!(
        !sent.contains(&long_id),
        "an executor id reached the client"
    );
}

/// A background agent's protected action is offered once or rejected, never approved for the
/// task: its request carries no lasting option, while a routine action's does. The options are
/// those JT's worker gives a `request_confirmation` of each class.
#[test]
fn a_protected_request_offers_no_task_option() {
    let confirmation = |id: &str, options: Vec<InteractionOption>| PendingInteraction {
        id: id.to_string(),
        tool_call_id: "w1".to_string(),
        title: Some("Delete the newest note?".to_string()),
        options,
        note: None,
        draft: None,
    };
    let mut waiting = record("Clear out Notes", RecordStatus::Waiting);
    waiting.pending = vec![
        confirmation(
            "protected",
            vec![
                interaction_option("Approve once", "Approve once", "allow_once"),
                interaction_option("Reject", "Reject", "reject_once"),
            ],
        ),
        confirmation(
            "routine",
            vec![
                interaction_option("Approve once", "Approve once", "allow_once"),
                interaction_option(
                    "Approve for this task",
                    "Approve for this task",
                    "allow_always",
                ),
                interaction_option("Reject", "Reject", "reject_once"),
            ],
        ),
    ];

    let kinds = delegation(&waiting)
        .waiting_for
        .into_iter()
        .map(|request| {
            (
                request.id,
                request
                    .options
                    .into_iter()
                    .map(|option| (option.id, option.kind))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(
        kinds,
        vec![
            (
                "protected".to_string(),
                vec![
                    ("1".to_string(), DelegationOptionKind::AllowOnce),
                    ("2".to_string(), DelegationOptionKind::RejectOnce),
                ],
            ),
            (
                "routine".to_string(),
                vec![
                    ("1".to_string(), DelegationOptionKind::AllowOnce),
                    ("2".to_string(), DelegationOptionKind::AllowAlways),
                    ("3".to_string(), DelegationOptionKind::RejectOnce),
                ],
            ),
        ]
    );
}

/// An agent JT serves itself whose turn asks permission for each of `raw_inputs`, offering `options` (id and kind),
/// and reports the option id each answer selects.
struct AsksPermission {
    options: Vec<(String, &'static str)>,
    /// What each of its requests carries, one request after the other.
    raw_inputs: Vec<serde_json::Value>,
    chosen: mpsc::UnboundedSender<String>,
}

impl codex_executor::InProcessAgent for AsksPermission {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let options = self
            .options
            .iter()
            .map(|(id, kind)| serde_json::json!({ "optionId": id, "name": "Choice", "kind": kind }))
            .collect::<Vec<_>>();
        let chosen = self.chosen.clone();
        let mut raw_inputs = self.raw_inputs.clone().into_iter();
        let mut asked = 0;
        Box::pin(async move {
            let mut ask = move || {
                let raw_input = raw_inputs.next()?;
                asked += 1;
                Some(
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 900 + asked,
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "asking-session",
                            "toolCall": {
                                "toolCallId": format!("call-{asked}"),
                                "title": "Delete the logs",
                                "rawInput": raw_input,
                            },
                            "options": options,
                        },
                    })
                    .to_string(),
                )
            };
            let reply = |id: &serde_json::Value, result: serde_json::Value| {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
            };
            let mut prompt = None;
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let sent = match message["method"].as_str() {
                    Some("initialize") => reply(
                        &message["id"],
                        serde_json::json!({
                            "protocolVersion": codex_executor::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        }),
                    ),
                    Some("session/new") => reply(
                        &message["id"],
                        serde_json::json!({ "sessionId": "asking-session" }),
                    ),
                    Some("session/prompt") => {
                        prompt = Some(message["id"].clone());
                        let Some(first) = ask() else { continue };
                        first
                    }
                    None if message["id"].as_i64().is_some_and(|id| id > 900) => {
                        let option = message["result"]["outcome"]["optionId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        if chosen.send(option).is_err() {
                            return;
                        }
                        if let Some(next) = ask() {
                            if to_client.send(next).is_err() {
                                return;
                            }
                            continue;
                        }
                        let Some(prompt) = prompt.take() else {
                            continue;
                        };
                        reply(&prompt, serde_json::json!({ "stopReason": "end_turn" }))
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

/// Background work whose request offers `options`, once it waits: its id, the request's id, and
/// the channel on which the agent reports the option id it is answered with.
async fn asking(
    manager: &ExecutorManager,
    folder: &tempfile::TempDir,
    options: Vec<(String, &'static str)>,
) -> (String, String, mpsc::UnboundedReceiver<String>) {
    asking_with(manager, folder, options, vec![serde_json::json!({})]).await
}

/// As [`asking`], with what each of the work's requests carries.
async fn asking_with(
    manager: &ExecutorManager,
    folder: &tempfile::TempDir,
    options: Vec<(String, &'static str)>,
    raw_inputs: Vec<serde_json::Value>,
) -> (String, String, mpsc::UnboundedReceiver<String>) {
    let (chosen, heard) = mpsc::unbounded_channel();
    let record = manager
        .delegate(codex_executor::DelegateRequest {
            executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
            conversation_id: Some("thread-1".to_string()),
            call_id: None,
            call_arguments: None,
            cwd: folder.path().to_path_buf(),
            instruction: "Delete the old logs".to_string(),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::AskUser,
            env: Default::default(),
            agent: Some(codex_executor::InProcessLaunch(Arc::new(AsksPermission {
                options,
                raw_inputs,
                chosen,
            }))),
        })
        .await
        .expect("delegate");
    let waiting = timeout(WAIT, async {
        loop {
            let current = manager.get(&record.id).expect("record");
            if !current.pending.is_empty() {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the work waits");
    let request = waiting.pending[0].id.clone();
    (record.id, request, heard)
}

fn answer(id: &str, request_id: &str, option_id: &str) -> DelegationRespondParams {
    DelegationRespondParams {
        id: id.to_string(),
        request_id: request_id.to_string(),
        option_id: option_id.to_string(),
        draft_hash: None,
    }
}

/// `delegation/respond` answers with the handle a client was shown in `waitingFor`, and the
/// executor receives its own option id for it, however long.
#[tokio::test]
async fn delegation_respond_answers_by_handle() {
    let (folder, manager) = manager_with(&[]);
    let long_id = "o".repeat(5_000);
    let (id, request, mut heard) = asking(
        &manager,
        &folder,
        vec![
            ("no".to_string(), "reject_once"),
            (long_id.clone(), "allow_once"),
        ],
    )
    .await;
    let shown = delegation(&manager.get(&id).expect("record")).waiting_for;
    let allow = shown[0]
        .options
        .iter()
        .find(|option| option.kind == DelegationOptionKind::AllowOnce)
        .expect("an allow option")
        .id
        .clone();

    let answered = respond_from_app(&manager, answer(&id, &request, &allow)).expect("answered");
    let selected = timeout(WAIT, heard.recv())
        .await
        .expect("the executor hears the answer");

    assert_eq!(
        (
            shown[0].id.as_str(),
            allow.as_str(),
            answered.delegation.waiting_for,
            selected
        ),
        (request.as_str(), "2", Vec::new(), Some(long_id))
    );
}

/// A request that no longer waits, here because the user stopped the work, is not answered.
#[tokio::test]
async fn delegation_respond_refuses_a_request_no_longer_pending() {
    let (folder, manager) = manager_with(&[]);
    let (id, request, _heard) = asking(
        &manager,
        &folder,
        vec![
            ("allow".to_string(), "allow_once"),
            ("no".to_string(), "reject_once"),
        ],
    )
    .await;
    manager.stop(&id).await.expect("stop");

    let refused = respond_from_app(&manager, answer(&id, &request, "1")).expect_err("refused");

    assert_eq!(
        (refused.code, refused.message),
        (
            crate::error_code::INVALID_REQUEST_ERROR_CODE,
            format!("delegation {id} has no waiting request `{request}`"),
        )
    );
    assert_eq!(
        manager.get(&id).expect("record").status,
        RecordStatus::Stopped
    );
}

/// Only an option the request offers answers it: a protected action's request offers approve
/// once and reject, so a third handle, as a task-wide approval would be, is refused and the
/// request still waits for an offered answer.
#[tokio::test]
async fn delegation_respond_refuses_an_option_not_offered() {
    let (folder, manager) = manager_with(&[]);
    let (id, request, mut heard) = asking(
        &manager,
        &folder,
        vec![
            ("Approve once".to_string(), "allow_once"),
            ("Reject".to_string(), "reject_once"),
        ],
    )
    .await;

    let refused = respond_from_app(&manager, answer(&id, &request, "3")).expect_err("refused");
    let raw =
        respond_from_app(&manager, answer(&id, &request, "Approve once")).expect_err("refused");
    let still = delegation(&manager.get(&id).expect("record")).waiting_for;

    assert_eq!(
        (
            refused.message,
            raw.message,
            still
                .iter()
                .map(|waiting| waiting.id.as_str())
                .collect::<Vec<_>>()
        ),
        (
            "`3` is not one of this request's choices: 1, 2".to_string(),
            "answer with the choice's `option_id` as JT gives it (1, 2), not the executor's own id"
                .to_string(),
            vec![request.as_str()],
        )
    );
    respond_from_app(&manager, answer(&id, &request, "1")).expect("an offered option answers it");
    let selected = timeout(WAIT, heard.recv())
        .await
        .expect("the executor hears the answer");
    assert_eq!(selected, Some("Approve once".to_string()));
}

/// An answer as JT.app's own process gives it.
fn respond_from_app(
    manager: &ExecutorManager,
    params: DelegationRespondParams,
) -> Result<DelegationRespondResponse, JSONRPCErrorError> {
    respond(manager, params, Authority::User)
}

/// SHA-256 of the canonical JSON of the two drafts' requests, computed outside this code.
const AT_SIX: (&str, &str) = (
    "See you at 6.",
    "eb0a658725c580095869261815436223dfde7bf42972f40aaaa08ca551f073c0",
);
const AT_SEVEN: (&str, &str) = (
    "See you at 7.",
    "f5a8114e868ce85dcbf659a91c610cf0dfe7897dc51bcf7dd93b1a3458764fb7",
);

/// A request to approve `draft`, a message to Ana and its hash, reviewed until `expires_at`.
fn asks_for(draft: (&str, &str), expires_at: i64) -> serde_json::Value {
    let (body, hash) = draft;
    serde_json::json!({
        "authorization_class": "protected_action",
        "message": "Send this message to Ana?",
        "draft": {
            "kind": "message",
            "target": "Ana in Messages",
            "fields": [{ "name": "body", "value": body }],
        },
        "draft_hash": hash,
        "expires_at": expires_at,
    })
}

fn in_half_an_hour() -> i64 {
    codex_executor::now_millis() + 30 * 60 * 1000
}

/// Work that waits on each of `drafts` in turn.
async fn drafting(
    manager: &ExecutorManager,
    folder: &tempfile::TempDir,
    raw_inputs: Vec<serde_json::Value>,
) -> (String, String, mpsc::UnboundedReceiver<String>) {
    let options = vec![
        ("Approve once".to_string(), "allow_once"),
        ("Reject".to_string(), "reject_once"),
    ];
    asking_with(manager, folder, options, raw_inputs).await
}

fn answer_draft(
    id: &str,
    request_id: &str,
    option_id: &str,
    hash: &str,
) -> DelegationRespondParams {
    DelegationRespondParams {
        draft_hash: Some(hash.to_string()),
        ..answer(id, request_id, option_id)
    }
}

/// The draft work `id` waits on once it is not request `before`.
async fn next_draft(manager: &ExecutorManager, id: &str, before: &str) -> DelegationDraft {
    timeout(WAIT, async {
        loop {
            let shown = delegation(&manager.get(id).expect("record")).waiting_draft;
            if let Some(draft) = shown
                && draft.request_id != before
            {
                break draft;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the next draft waits")
}

async fn heard_answer(heard: &mut mpsc::UnboundedReceiver<String>) -> Option<String> {
    timeout(WAIT, heard.recv())
        .await
        .expect("the agent's answer")
}

/// The HUD answers with the request and hash it was shown: approve and reject reach the agent, and
/// the first waits no more.
#[tokio::test]
async fn jt_app_approves_and_rejects_the_draft_it_shows() {
    let mut outcomes = Vec::new();
    for option in ["1", "2"] {
        let (folder, manager) = manager_with(&[]);
        let (id, request, mut heard) =
            drafting(&manager, &folder, vec![asks_for(AT_SIX, in_half_an_hour())]).await;
        let draft = delegation(&manager.get(&id).expect("record"))
            .waiting_draft
            .expect("the draft is shown");
        assert_eq!(
            (draft.request_id.as_str(), draft.hash.as_str()),
            (request.as_str(), AT_SIX.1)
        );
        let answered = respond_from_app(
            &manager,
            answer_draft(&id, &draft.request_id, option, &draft.hash),
        )
        .expect("answered");
        outcomes.push((
            answered.delegation.waiting_draft,
            heard_answer(&mut heard).await,
        ));
    }
    assert_eq!(
        outcomes,
        [
            (None, Some("Approve once".to_string())),
            (None, Some("Reject".to_string())),
        ]
    );
}

/// No other client approves, a draft or anything else, whatever it sends: with the right hash or
/// without one. It may decline, and until it does the request waits for the user.
#[tokio::test]
async fn only_the_user_approves_and_any_client_may_decline() {
    for raw_input in [asks_for(AT_SIX, in_half_an_hour()), serde_json::json!({})] {
        let (folder, manager) = manager_with(&[]);
        let (id, request, mut heard) = drafting(&manager, &folder, vec![raw_input]).await;
        let refusals = [
            answer_draft(&id, &request, "1", AT_SIX.1),
            answer(&id, &request, "1"),
            // An unknown option is no refusal of anything.
            answer(&id, &request, "9"),
        ]
        .map(|params| {
            respond(&manager, params, Authority::Client)
                .expect_err("refused")
                .message
        });
        assert_eq!(
            refusals,
            ["only the user can answer this, in JT's own window"; 3]
        );
        assert_eq!(
            manager.get(&id).expect("record").pending[0].id.as_str(),
            request
        );
        assert!(heard.try_recv().is_err(), "the agent heard an answer");

        respond(&manager, answer(&id, &request, "2"), Authority::Client).expect("declined");
        assert_eq!(heard_answer(&mut heard).await, Some("Reject".to_string()));
    }
}

/// A hash of another content is refused for either answer, and the draft still waits.
#[tokio::test]
async fn a_draft_answered_with_another_hash_still_waits() {
    let (folder, manager) = manager_with(&[]);
    let (id, request, mut heard) =
        drafting(&manager, &folder, vec![asks_for(AT_SIX, in_half_an_hour())]).await;
    let refused = ["1", "2"].map(|option| {
        respond_from_app(&manager, answer_draft(&id, &request, option, AT_SEVEN.1))
            .expect_err("refused")
            .message
    });
    assert_eq!(refused, [DRAFT_CHANGED; 2]);
    assert!(heard.try_recv().is_err(), "the agent heard an answer");
    respond_from_app(&manager, answer_draft(&id, &request, "1", AT_SIX.1)).expect("approved");
}

/// A double click repeats the answer given and reaches nothing else: the next draft, which came in
/// the meantime, still waits, and neither the first one's id nor its hash approves it.
#[tokio::test]
async fn a_second_click_never_approves_the_next_draft() {
    let (folder, manager) = manager_with(&[]);
    let (id, first, mut heard) = drafting(
        &manager,
        &folder,
        vec![
            asks_for(AT_SIX, in_half_an_hour()),
            asks_for(AT_SEVEN, in_half_an_hour()),
        ],
    )
    .await;
    let click = || respond_from_app(&manager, answer_draft(&id, &first, "1", AT_SIX.1));
    click().expect("approved");
    assert_eq!(
        heard_answer(&mut heard).await,
        Some("Approve once".to_string())
    );
    let second = next_draft(&manager, &id, &first).await;

    let repeated = click().expect("the same answer again");
    let replaced = respond_from_app(
        &manager,
        answer_draft(&id, &second.request_id, "1", AT_SIX.1),
    )
    .expect_err("refused")
    .message;
    // The first was approved: a late Reject of it is another choice.
    let answered = respond_from_app(&manager, answer_draft(&id, &first, "2", AT_SIX.1))
        .expect_err("refused")
        .message;

    assert_eq!(
        (repeated.delegation.waiting_draft, replaced, answered),
        (
            Some(second),
            DRAFT_CHANGED.to_string(),
            format!(
                "request `{first}` of delegation {id} was already answered with another choice"
            ),
        )
    );
    assert!(heard.try_recv().is_err(), "the agent heard a second answer");
}

/// After its review's thirty minutes a draft cannot be approved: it was withdrawn at its expiry.
#[tokio::test]
async fn an_expired_draft_is_not_approved() {
    let (folder, manager) = manager_with(&[]);
    let soon = codex_executor::now_millis() + 400;
    let (id, request, _heard) = drafting(&manager, &folder, vec![asks_for(AT_SIX, soon)]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;

    let refused = respond_from_app(&manager, answer_draft(&id, &request, "1", AT_SIX.1))
        .expect_err("refused")
        .message;

    assert_eq!(
        (
            refused.as_str(),
            delegation(&manager.get(&id).expect("record")).waiting_draft
        ),
        (
            "This review expired; the agent will ask again with the current draft.",
            None
        )
    );
}
