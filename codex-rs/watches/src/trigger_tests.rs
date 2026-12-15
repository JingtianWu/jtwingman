use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::time::Instant;

use codex_inbox::Inbox;
use codex_scheduler::Job;
use codex_scheduler::Schedule;
use codex_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::WatchChecks;

const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

struct FakeClock(AtomicI64);

impl FakeClock {
    fn set(&self, now: i64) {
        self.0.store(now, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// An hourly watch for new files in `folder`, made at `T0`.
fn folder_watch(name: &str, folder: &Path) -> Job {
    Job::new(
        name.to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "newFiles", "folder": folder }),
        },
        T0,
    )
}

/// Waits, at most ten seconds, until `done`.
async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Lets the trigger read the book and register its folders before files change.
async fn settle() {
    tokio::time::sleep(2 * REREAD).await;
}

fn watcher() -> Arc<FileWatcher> {
    Arc::new(FileWatcher::new().expect("a file watcher"))
}

/// The bodies of the inbox's items, oldest first.
fn bodies(inbox: &Inbox) -> Vec<String> {
    let mut items = inbox.list().unwrap();
    items.sort_by_key(|item| item.created_at);
    items.into_iter().map(|item| item.body).collect()
}

#[tokio::test]
async fn a_new_file_runs_the_folder_check_soon() {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let schedules = data.path().join("schedules");
    let store = JobStore::new(schedules.clone());
    let inbox = Inbox::open(data.path().join("inbox"));
    let clock = Arc::new(FakeClock(AtomicI64::new(T0)));
    let job = folder_watch("New downloads", folder.path());
    store.add(&job).unwrap();
    let scheduler = Scheduler::new(
        JobStore::new(schedules.clone()),
        clock.clone(),
        Arc::new(WatchChecks),
        inbox.clone(),
    );
    // Its first check saves the folder's names; the next is an hour later.
    clock.set(T0 + HOUR);
    scheduler.tick().await;
    let _trigger = FolderTrigger::start(JobStore::new(schedules), clock.clone(), watcher());
    settle().await;

    std::fs::write(folder.path().join("report.pdf"), "").unwrap();

    // Its next run comes forward to now, not an hour later.
    eventually("the watch is due", || {
        store.load(&job.id).unwrap().unwrap().state.next_run_at_ms == Some(T0 + HOUR)
    })
    .await;
    scheduler.tick().await;
    assert_eq!(
        bodies(&inbox),
        vec![format!(
            "New files in {}:\n• report.pdf",
            folder.path().display()
        )]
    );
}

#[tokio::test]
async fn running_a_failed_folder_watch_soon_preserves_its_retry() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("downloads");
    let store = JobStore::new(data.path().join("schedules"));
    let clock = Arc::new(FakeClock(AtomicI64::new(T0 + HOUR)));
    let job = folder_watch("New downloads", &folder);
    store.add(&job).unwrap();
    let scheduler = Scheduler::new(
        store.clone(),
        clock.clone(),
        Arc::new(WatchChecks),
        Inbox::open(data.path().join("inbox")),
    );

    // A missing folder fails its check and gets a two-minute retry delay.
    scheduler.tick().await;
    let failed = store.load(&job.id).unwrap().unwrap();
    assert_eq!(failed.state.consecutive_errors, 1);
    assert_eq!(failed.state.next_run_at_ms, Some(T0 + HOUR + 2 * MINUTE));

    // The same operation used for a folder event must not shorten that delay.
    clock.set(T0 + HOUR + MINUTE);
    store.run_soon(&job.id, clock.now_ms()).unwrap();
    scheduler.tick().await;
    assert_eq!(store.load(&job.id).unwrap(), Some(failed));

    // A successful retry clears the failure streak; events can bring checks forward again.
    std::fs::create_dir(&folder).unwrap();
    clock.set(T0 + HOUR + 2 * MINUTE);
    scheduler.tick().await;
    assert_eq!(
        store
            .load(&job.id)
            .unwrap()
            .unwrap()
            .state
            .consecutive_errors,
        0
    );
    clock.set(T0 + HOUR + 3 * MINUTE);
    store.run_soon(&job.id, clock.now_ms()).unwrap();
    assert_eq!(
        store.load(&job.id).unwrap().unwrap().state.next_run_at_ms,
        Some(clock.now_ms())
    );
}

/// The trigger's clock, noting when it is read: once as each batch of changes arrives.
struct Reads {
    clock: Arc<FakeClock>,
    at: std::sync::Mutex<Vec<Instant>>,
}

impl Clock for Reads {
    fn now_ms(&self) -> i64 {
        self.at.lock().unwrap().push(Instant::now());
        self.clock.now_ms()
    }
}

#[tokio::test]
async fn changes_within_thirty_seconds_make_one_check() {
    let data = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let schedules = data.path().join("schedules");
    let store = JobStore::new(schedules.clone());
    let inbox = Inbox::open(data.path().join("inbox"));
    let clock = Arc::new(FakeClock(AtomicI64::new(T0 + HOUR)));
    let reads = Arc::new(Reads {
        clock: clock.clone(),
        at: std::sync::Mutex::default(),
    });
    let job = folder_watch("New scans", folder.path());
    store.add(&job).unwrap();
    let scheduler = Scheduler::new(
        JobStore::new(schedules.clone()),
        clock.clone(),
        Arc::new(WatchChecks),
        inbox.clone(),
    );
    scheduler.tick().await;
    let _trigger = FolderTrigger::start(JobStore::new(schedules), reads.clone(), watcher());
    settle().await;
    let due = || {
        let next = store.load(&job.id).unwrap().unwrap().state.next_run_at_ms;
        next.is_some_and(|next| next <= clock.now_ms())
    };

    std::fs::write(folder.path().join("scan-1.png"), "").unwrap();
    eventually("the first change runs the watch", due).await;
    // Later runs have their own times, so each check's news is its own.
    clock.set(T0 + HOUR + MINUTE);
    scheduler.tick().await;

    // Two more files right after: gathered into one more check.
    std::fs::write(folder.path().join("scan-2.png"), "").unwrap();
    std::fs::write(folder.path().join("scan-3.png"), "").unwrap();
    eventually("the later changes run the watch", due).await;
    scheduler.tick().await;

    let shown = folder.path().display();
    assert_eq!(
        bodies(&inbox),
        vec![
            format!("New files in {shown}:\n• scan-1.png"),
            format!("New files in {shown}:\n• scan-2.png\n• scan-3.png"),
        ]
    );
    // Each batch of changes arrived no sooner than the interval after the one before. The
    // trigger reads its clock as a batch arrives; the margin covers only its thread being set
    // aside between receiving the batch and reading the clock.
    let at = reads.at.lock().unwrap().clone();
    assert!(at.len() >= 2, "two batches of changes: {at:?}");
    for pair in at.windows(2) {
        let apart = pair[1] - pair[0];
        assert!(
            apart >= BATCH - Duration::from_millis(20),
            "two batches of changes came {apart:?} apart"
        );
    }
}

#[tokio::test]
async fn a_paused_or_removed_folder_watch_is_no_longer_watched() {
    let data = tempfile::tempdir().unwrap();
    let paused_folder = tempfile::tempdir().unwrap();
    let removed_folder = tempfile::tempdir().unwrap();
    let active_folder = tempfile::tempdir().unwrap();
    let schedules = data.path().join("schedules");
    let store = JobStore::new(schedules.clone());
    let clock = Arc::new(FakeClock(AtomicI64::new(T0)));
    let paused = folder_watch("Paused", paused_folder.path());
    let removed = folder_watch("Removed", removed_folder.path());
    let active = folder_watch("Active", active_folder.path());
    for job in [&paused, &removed, &active] {
        store.add(job).unwrap();
    }
    let _trigger = FolderTrigger::start(JobStore::new(schedules), clock.clone(), watcher());
    settle().await;

    store.pause(&paused.id, T0).unwrap();
    assert!(store.remove(&removed.id).unwrap());
    settle().await;
    std::fs::write(paused_folder.path().join("a.txt"), "").unwrap();
    std::fs::write(removed_folder.path().join("b.txt"), "").unwrap();
    std::fs::write(active_folder.path().join("c.txt"), "").unwrap();

    // The active watch beside them still runs soon.
    eventually("the active watch is due", || {
        store
            .load(&active.id)
            .unwrap()
            .unwrap()
            .state
            .next_run_at_ms
            == Some(T0)
    })
    .await;
    tokio::time::sleep(2 * BATCH).await;
    assert_eq!(
        store.load(&paused.id).unwrap().unwrap(),
        Job {
            enabled: false,
            ..paused
        }
    );
    assert_eq!(store.load(&removed.id).unwrap(), None);
}
