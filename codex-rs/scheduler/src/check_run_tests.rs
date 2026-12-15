use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use futures::future::BoxFuture;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::Clock;
use crate::JobStore;
use crate::Payload;
use crate::Schedule;
use crate::Scheduler;
use crate::TypedCheck;

const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A check that answers what the test set. Clones share it.
#[derive(Clone)]
struct Answers {
    outcome: Arc<Mutex<CheckOutcome>>,
    clock: Arc<FakeClock>,
    elapsed_ms: Arc<AtomicI64>,
}

impl TypedCheck for Answers {
    fn run<'a>(&'a self, _state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome> {
        let outcome = self.outcome.lock().unwrap().clone();
        self.clock
            .0
            .fetch_add(self.elapsed_ms.load(Ordering::SeqCst), Ordering::SeqCst);
        Box::pin(async move { outcome })
    }
}

impl CheckResolver for Answers {
    fn resolve(&self, _check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        Ok(Box::new(self.clone()))
    }
}

fn failing() -> CheckOutcome {
    CheckOutcome::Failed {
        error: "the page did not answer".to_string(),
    }
}

fn fine() -> CheckOutcome {
    CheckOutcome::Evaluated {
        fire: false,
        message: None,
        state: None,
    }
}

/// An hourly watch made at `T0`, its check answering what the test sets, with its data folder.
struct Harness {
    _data: tempfile::TempDir,
    store: JobStore,
    inbox: Inbox,
    clock: Arc<FakeClock>,
    answers: Answers,
    scheduler: Scheduler,
    id: String,
}

impl Harness {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let store = JobStore::new(data.path().join("schedules"));
        let inbox = Inbox::open(data.path().join("inbox"));
        let clock = Arc::new(FakeClock(AtomicI64::new(T0)));
        let answers = Answers {
            outcome: Arc::new(Mutex::new(failing())),
            clock: clock.clone(),
            elapsed_ms: Arc::new(AtomicI64::new(0)),
        };
        let job = Job::new(
            "Watch the shop".to_string(),
            Schedule::Every {
                every_ms: HOUR,
                anchor_ms: None,
            },
            Payload::Check {
                check: json!({ "kind": "standIn" }),
            },
            T0,
        );
        store.save(&job).unwrap();
        let scheduler = Scheduler::new(
            JobStore::new(data.path().join("schedules")),
            clock.clone(),
            Arc::new(answers.clone()),
            inbox.clone(),
        );
        Self {
            _data: data,
            store,
            inbox,
            clock,
            answers,
            scheduler,
            id: job.id,
        }
    }

    /// Ticks at `now` with the check answering `outcome`; the job as stored after.
    async fn run_at(&self, now: i64, outcome: CheckOutcome) -> Job {
        *self.answers.outcome.lock().unwrap() = outcome;
        self.clock.0.store(now, Ordering::SeqCst);
        self.scheduler.tick().await;
        self.store.load(&self.id).unwrap().unwrap()
    }

    /// The notices raised, as (key, title, body), in key order.
    fn notices(&self) -> Vec<(String, String, String)> {
        let mut notices: Vec<_> = self
            .inbox
            .list()
            .unwrap()
            .into_iter()
            .map(|item| {
                assert_eq!(item.kind, ItemKind::Attention, "{item:?}");
                (item.key, item.title, item.body)
            })
            .collect();
        notices.sort();
        notices
    }
}

#[tokio::test]
async fn failure_backoff_starts_when_the_check_finishes() {
    let h = Harness::new();
    h.answers.elapsed_ms.store(3 * MINUTE, Ordering::SeqCst);
    let started = T0 + HOUR;
    let job = h.run_at(started, failing()).await;
    assert_eq!(
        (job.state.last_run_at_ms, job.state.next_run_at_ms),
        (Some(started), Some(started + 5 * MINUTE))
    );
}

#[tokio::test]
async fn failures_back_off_by_doubling_minutes() {
    let h = Harness::new();
    let mut at = T0 + HOUR;
    let mut waits = Vec::new();
    for _ in 0..4 {
        let job = h.run_at(at, failing()).await;
        let next = job.state.next_run_at_ms.expect("a next run");
        waits.push((
            job.state.consecutive_errors,
            (next - at) / MINUTE,
            job.enabled,
        ));
        at = next;
    }
    // Not the hourly schedule: 2, 4, 8 and 16 minutes after each failed run.
    assert_eq!(
        waits,
        vec![(1, 2, true), (2, 4, true), (3, 8, true), (4, 16, true)]
    );
}

#[tokio::test]
async fn the_fifth_failure_pauses_the_watch_with_one_notice() {
    let h = Harness::new();
    let mut at = T0 + HOUR;
    let mut dues = Vec::new();
    for _ in 0..5 {
        dues.push(at);
        let job = h.run_at(at, failing()).await;
        at = job.state.next_run_at_ms.expect("a next run");
    }
    let fifth = dues[4];
    let paused = h.store.load(&h.id).unwrap().unwrap();
    assert_eq!(
        (
            paused.enabled,
            paused.state.consecutive_errors,
            paused.state.next_run_at_ms,
        ),
        (false, 5, Some(fifth + 32 * MINUTE))
    );

    // Paused, it no longer runs.
    let later = h.run_at(fifth + 2 * HOUR, failing()).await;
    assert_eq!(later.state.last_run_at_ms, Some(fifth));

    let id = &h.id;
    let first = dues[0];
    assert_eq!(
        h.notices(),
        vec![
            (
                format!("schedule:{id}:{first}:failing"),
                "Watch needs attention".to_string(),
                "Watch the shop: the page did not answer. Checking again in 2 minutes.".to_string(),
            ),
            (
                format!("schedule:{id}:{fifth}:paused"),
                "Watch paused after repeated failures".to_string(),
                "Watch the shop: the page did not answer. Paused after 5 failed checks in a \
                 row; resume it to check again."
                    .to_string(),
            ),
        ]
    );
}

#[tokio::test]
async fn one_notice_per_failure_streak() {
    let h = Harness::new();
    let mut at = T0 + HOUR;
    let first = at;
    for _ in 0..3 {
        let job = h.run_at(at, failing()).await;
        at = job.state.next_run_at_ms.expect("a next run");
    }
    let job = h.run_at(at, fine()).await;
    let second = job.state.next_run_at_ms.expect("a next run");
    h.run_at(second, failing()).await;

    let id = &h.id;
    let keys: Vec<String> = h.notices().into_iter().map(|(key, ..)| key).collect();
    let mut expected = vec![
        format!("schedule:{id}:{first}:failing"),
        format!("schedule:{id}:{second}:failing"),
    ];
    expected.sort();
    assert_eq!(keys, expected);
}

#[tokio::test]
async fn a_success_ends_the_streak() {
    let h = Harness::new();
    let first = T0 + HOUR;
    let job = h.run_at(first, failing()).await;
    let job = h
        .run_at(job.state.next_run_at_ms.expect("a next run"), failing())
        .await;
    let recovered_at = job.state.next_run_at_ms.expect("a next run");
    let recovered = h.run_at(recovered_at, fine()).await;
    // Back on the hourly schedule, the streak over.
    assert_eq!(
        (
            recovered.state.consecutive_errors,
            recovered.state.last_status,
            recovered.state.next_run_at_ms,
        ),
        (0, Some(crate::RunStatus::Ok), Some(T0 + 2 * HOUR))
    );
    // The next failure is the first of a new streak.
    let failed = h.run_at(T0 + 2 * HOUR, failing()).await;
    assert_eq!(
        (failed.state.consecutive_errors, failed.state.next_run_at_ms),
        (1, Some(T0 + 2 * HOUR + 2 * MINUTE))
    );
}
