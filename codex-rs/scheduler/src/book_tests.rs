use std::sync::Arc;

use codex_inbox::Inbox;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::CheckResolver;
use crate::Clock;
use crate::JobState;
use crate::Payload;
use crate::Scheduler;
use crate::TypedCheck;

const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

/// An hourly watch made at `T0`, first due an hour later.
fn hourly(name: &str) -> Job {
    Job::new(
        name.to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "pageChange", "url": "https://example.com" }),
        },
        T0,
    )
}

struct Stopped(i64);

impl Clock for Stopped {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

struct NoChecks;

impl CheckResolver for NoChecks {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        Err(format!("no checks run here: {check}"))
    }
}

#[tokio::test]
async fn stores_opened_twice_for_one_folder_share_one_book() {
    let data = tempfile::tempdir().unwrap();
    let first = JobStore::new(data.path().join("schedules"));
    let second = JobStore::new(data.path().join("schedules"));
    let heard = first.subscribe();
    let job = hourly("Watch the page");

    // A change made through one store is heard through the other.
    second.add(&job).unwrap();
    assert!(heard.has_changed().unwrap());
    assert_eq!(first.load(&job.id).unwrap(), Some(job.clone()));

    // A scheduler on the first store looks for runs JT stopped in the middle of; one on the
    // second, later, does not take a run under way for such a run.
    let scheduler = |store: &JobStore| {
        Scheduler::new(
            store.clone(),
            Arc::new(Stopped(T0)),
            Arc::new(NoChecks),
            Inbox::open(data.path().join("inbox")),
        )
    };
    scheduler(&first).tick().await;
    let under_way = Job {
        running: true,
        ..job
    };
    first.save(&under_way).unwrap();
    scheduler(&second).tick().await;

    assert_eq!(second.load(&under_way.id).unwrap(), Some(under_way));
}

#[test]
fn pausing_and_resuming_a_job() {
    let data = tempfile::tempdir().unwrap();
    let store = JobStore::new(data.path().join("schedules"));
    let made = hourly("Watch the page");
    let job = Job {
        state: JobState {
            last_status: Some(RunStatus::Error),
            last_error: Some("the page did not answer".to_string()),
            consecutive_errors: 2,
            ..made.state.clone()
        },
        ..made
    };
    store.add(&job).unwrap();
    let mut heard = store.subscribe();

    // Paused, the job keeps its next run.
    let paused = Job {
        enabled: false,
        updated_at: T0 + 10 * MINUTE,
        ..job.clone()
    };
    assert_eq!(
        store.pause(&job.id, T0 + 10 * MINUTE).unwrap(),
        Some(paused.clone())
    );
    assert!(heard.has_changed().unwrap());
    heard.mark_unchanged();
    // Pausing it again changes nothing.
    assert_eq!(
        store.pause(&job.id, T0 + 20 * MINUTE).unwrap(),
        Some(paused)
    );
    assert!(!heard.has_changed().unwrap());

    // Resumed before its time, it runs at the time it kept, its failures in a row forgiven.
    let resumed = Job {
        state: JobState {
            consecutive_errors: 0,
            ..job.state.clone()
        },
        updated_at: T0 + 30 * MINUTE,
        ..job.clone()
    };
    assert_eq!(
        store.resume(&job.id, T0 + 30 * MINUTE).unwrap(),
        Some(resumed.clone())
    );
    assert!(heard.has_changed().unwrap());
    assert_eq!(store.load(&job.id).unwrap(), Some(resumed));

    assert_eq!(store.pause("sch_missing", T0).unwrap(), None);
    assert_eq!(store.resume("sch_missing", T0).unwrap(), None);
}

#[test]
fn changing_a_schedule_recomputes_its_next_run() {
    let data = tempfile::tempdir().unwrap();
    let store = JobStore::new(data.path().join("schedules"));
    let job = hourly("Watch the page");
    store.add(&job).unwrap();
    let new_schedule = |schedule| JobEdit {
        schedule: Some(schedule),
        ..JobEdit::default()
    };

    // Renamed, the job keeps its next run.
    let renamed = Job {
        name: "Watch the shop".to_string(),
        updated_at: T0 + 10 * MINUTE,
        ..job.clone()
    };
    assert_eq!(
        store
            .update(
                &job.id,
                JobEdit {
                    name: Some("Watch the shop".to_string()),
                    ..JobEdit::default()
                },
                T0 + 10 * MINUTE,
            )
            .unwrap(),
        Some(renamed.clone())
    );

    // Every half hour from twenty minutes in: its next run is worked out again from then.
    let half_hourly = Schedule::Every {
        every_ms: 30 * MINUTE,
        anchor_ms: None,
    };
    let changed = Job {
        schedule: Schedule::Every {
            every_ms: 30 * MINUTE,
            anchor_ms: Some(T0 + 20 * MINUTE),
        },
        state: JobState {
            next_run_at_ms: Some(T0 + 50 * MINUTE),
            ..job.state.clone()
        },
        updated_at: T0 + 20 * MINUTE,
        ..renamed
    };
    assert_eq!(
        store
            .update(&job.id, new_schedule(half_hourly.clone()), T0 + 20 * MINUTE)
            .unwrap(),
        Some(changed.clone())
    );
    // The same interval given again keeps its times.
    assert_eq!(
        store
            .update(&job.id, new_schedule(half_hourly), T0 + 40 * MINUTE)
            .unwrap(),
        Some(changed.clone())
    );

    // Once, a day after it was made: its next run is that time.
    let tomorrow = Schedule::At {
        at_ms: T0 + 24 * HOUR,
    };
    assert_eq!(
        store
            .update(&job.id, new_schedule(tomorrow.clone()), T0 + 45 * MINUTE)
            .unwrap(),
        Some(Job {
            schedule: tomorrow.clone(),
            state: JobState {
                next_run_at_ms: Some(T0 + 24 * HOUR),
                ..changed.state.clone()
            },
            updated_at: T0 + 45 * MINUTE,
            ..changed
        })
    );
    assert_eq!(
        store
            .update("sch_missing", new_schedule(tomorrow), T0)
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_rescheduled_one_shot_survives_recovery_of_its_interrupted_run() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("schedules");
    let store = JobStore::new(folder.clone());
    let job = hourly("Watch the page");
    store.add(&job).unwrap();
    assert!(store.start_run(&job.id, T0 + HOUR).unwrap().is_some());
    let replacement = T0 + 3 * HOUR;
    store
        .update(
            &job.id,
            JobEdit {
                schedule: Some(Schedule::At { at_ms: replacement }),
                ..JobEdit::default()
            },
            T0 + HOUR + MINUTE,
        )
        .unwrap();

    // A fresh book recovers only the persisted file, as a new process would.
    let restarted_folder = data.path().join("restarted");
    std::fs::create_dir(&restarted_folder).unwrap();
    let filename = format!("{}.json", job.id);
    std::fs::copy(folder.join(&filename), restarted_folder.join(filename)).unwrap();
    let restarted = JobStore::new(restarted_folder);
    let scheduler = |now| {
        Scheduler::new(
            restarted.clone(),
            Arc::new(Stopped(now)),
            Arc::new(NoChecks),
            Inbox::open(data.path().join("inbox")),
        )
    };
    assert_eq!(scheduler(T0 + 2 * HOUR).tick().await, Some(replacement));
    let recovered = restarted.load(&job.id).unwrap().unwrap();
    assert!(
        recovered.enabled,
        "the operator's replacement stays enabled"
    );
    assert!(!recovered.running);
    assert_eq!(recovered.state.last_status, Some(RunStatus::Error));
    assert_eq!(recovered.state.last_error.as_deref(), Some(INTERRUPTED));
    assert_eq!(recovered.state.last_run_at_ms, Some(T0 + HOUR));

    // The replacement runs at its new time. Its own failure must still pause it;
    // the previous run's edit marker must not protect it from normal finalization.
    assert_eq!(scheduler(replacement).tick().await, None);
    let finished = restarted.load(&job.id).unwrap().unwrap();
    assert!(!finished.enabled);
    assert!(!finished.running);
    assert_eq!(finished.state.last_run_at_ms, Some(replacement));
    assert_eq!(finished.state.last_status, Some(RunStatus::Error));
    assert_ne!(finished.state.last_error.as_deref(), Some(INTERRUPTED));
}

#[test]
fn running_a_job_soon_brings_its_next_run_forward() {
    let data = tempfile::tempdir().unwrap();
    let store = JobStore::new(data.path().join("schedules"));
    let job = hourly("Watch the folder");
    let paused = hourly("Paused");
    store.add(&job).unwrap();
    store.add(&paused).unwrap();
    store.pause(&paused.id, T0).unwrap();
    let heard = store.subscribe();
    let soon = T0 + 10 * MINUTE;

    let moved = store.run_soon(&job.id, soon).unwrap();

    assert_eq!(moved.map(|job| job.state.next_run_at_ms), Some(Some(soon)));
    assert!(heard.has_changed().unwrap(), "the timer hears of it");
    // A job already due keeps its time; a paused one is left alone; an unknown one is none.
    store.run_soon(&job.id, soon + MINUTE).unwrap();
    assert_eq!(
        store.load(&job.id).unwrap().unwrap().state.next_run_at_ms,
        Some(soon)
    );
    store.run_soon(&paused.id, soon).unwrap();
    assert_eq!(
        store.load(&paused.id).unwrap().unwrap(),
        Job {
            enabled: false,
            ..paused.clone()
        }
    );
    assert_eq!(store.run_soon("sch_none", soon).unwrap(), None);
}

#[test]
fn a_run_given_back_leaves_its_time_due_and_a_one_shot_kept() {
    let folder = tempfile::tempdir().unwrap();
    let store = JobStore::new(folder.path().join("schedules"));
    let one_shot = Job::new(
        "Send the report".to_string(),
        Schedule::At { at_ms: T0 + HOUR },
        Payload::Task {
            task: json!({ "instruction": "Send the report" }),
        },
        T0,
    );
    store.add(&one_shot).unwrap();
    let (started, occurrence) = store
        .start_run(&one_shot.id, T0 + HOUR + MINUTE)
        .unwrap()
        .expect("due");

    store.give_back(&started, occurrence).unwrap();

    let kept = store.load(&one_shot.id).unwrap().expect("kept");
    assert_eq!(
        (
            kept.enabled,
            kept.running,
            kept.state.next_run_at_ms,
            kept.state.last_status,
            kept.state.last_error,
        ),
        (true, false, Some(T0 + HOUR), None, None)
    );
    // It can run again.
    assert!(
        store
            .start_run(&one_shot.id, T0 + HOUR + 2 * MINUTE)
            .unwrap()
            .is_some()
    );
}
