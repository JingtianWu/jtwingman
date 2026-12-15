use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use futures::future::BoxFuture;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use super::*;

const T0: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the stand-in check saw when it ran.
#[derive(Debug, PartialEq)]
struct Seen {
    state: Option<Value>,
    /// The job's next run as stored while the check ran.
    stored_next_run: Option<i64>,
}

struct StandIn {
    schedules: PathBuf,
    outcome: Mutex<CheckOutcome>,
    seen: mpsc::UnboundedSender<Seen>,
}

struct Shared(Arc<StandIn>);

impl TypedCheck for Shared {
    fn run<'a>(&'a self, state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome> {
        Box::pin(async move {
            let stored_next_run = JobStore::new(self.0.schedules.clone())
                .list()
                .unwrap()
                .first()
                .and_then(|job| job.state.next_run_at_ms);
            let _ = self.0.seen.send(Seen {
                state: state.cloned(),
                stored_next_run,
            });
            self.0.outcome.lock().unwrap().clone()
        })
    }
}

impl CheckResolver for Arc<StandIn> {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        if check["kind"] == "standIn" {
            Ok(Box::new(Shared(Arc::clone(self))))
        } else {
            Err(format!("unknown check: {check}"))
        }
    }
}

struct Harness {
    _data: tempfile::TempDir,
    store: JobStore,
    inbox: Inbox,
    clock: Arc<FakeClock>,
    check: Arc<StandIn>,
    seen: mpsc::UnboundedReceiver<Seen>,
    scheduler: Scheduler,
}

fn harness(outcome: CheckOutcome) -> Harness {
    let data = tempfile::tempdir().unwrap();
    let schedules = data.path().join("schedules");
    let inbox = Inbox::open(data.path().join("inbox"));
    let clock = Arc::new(FakeClock(AtomicI64::new(T0)));
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let check = Arc::new(StandIn {
        schedules: schedules.clone(),
        outcome: Mutex::new(outcome),
        seen: seen_tx,
    });
    let scheduler = Scheduler::new(
        JobStore::new(schedules.clone()),
        clock.clone(),
        Arc::new(check.clone()),
        inbox.clone(),
    );
    Harness {
        _data: data,
        store: JobStore::new(schedules),
        inbox,
        clock,
        check,
        seen,
        scheduler,
    }
}

fn hourly_check(name: &str) -> Job {
    Job::new(
        name.to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: Some(T0),
        },
        Payload::Check {
            check: json!({ "kind": "standIn" }),
        },
        T0,
    )
}

fn fired(message: &str, state: Value) -> CheckOutcome {
    CheckOutcome::Evaluated {
        fire: true,
        message: Some(message.to_string()),
        state: Some(state),
    }
}

#[test]
fn next_runs_follow_at_and_every() {
    let at = Schedule::At { at_ms: T0 + 10 };
    assert_eq!(next_run_at(&at, T0), Some(T0 + 10));
    assert_eq!(next_run_at(&at, T0 + 10), None);

    let every = |anchor_ms| Schedule::Every {
        every_ms: HOUR,
        anchor_ms,
    };
    assert_eq!(next_run_at(&every(Some(T0 + 5)), T0), Some(T0 + 5));
    assert_eq!(next_run_at(&every(Some(T0)), T0), Some(T0 + HOUR));
    assert_eq!(
        next_run_at(&every(Some(T0)), T0 + 3 * HOUR + 1),
        Some(T0 + 4 * HOUR)
    );
    assert_eq!(next_run_at(&every(None), T0), Some(T0 + HOUR));
    assert_eq!(next_run_at(&every(Some(-1)), T0), None);
    let never = Schedule::Every {
        every_ms: 0,
        anchor_ms: None,
    };
    assert_eq!(next_run_at(&never, T0), None);
}

#[test]
fn the_job_store_keeps_jobs_in_the_data_folder_soonest_first() {
    let data = tempfile::tempdir().unwrap();
    let store = JobStore::new(data.path().join("schedules"));
    let later = hourly_check("Later");
    let sooner = Job {
        state: JobState {
            next_run_at_ms: Some(T0 + 1),
            ..JobState::default()
        },
        ..hourly_check("Sooner")
    };
    let finished = Job {
        state: JobState::default(),
        ..hourly_check("Finished")
    };
    for job in [&later, &finished, &sooner] {
        store.save(job).unwrap();
    }

    let reopened = JobStore::new(data.path().join("schedules"));

    assert!(
        data.path()
            .join("schedules")
            .join(format!("{}.json", later.id))
            .is_file()
    );
    assert_eq!(
        reopened.list().unwrap(),
        vec![sooner, later.clone(), finished]
    );
    assert_eq!(reopened.load(&later.id).unwrap(), Some(later));
}

#[tokio::test]
async fn an_interval_without_an_anchor_keeps_its_creation_time_cadence() {
    let mut h = harness(fired("Changed", json!({})));
    let job = Job::new(
        "Watch the page".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "standIn" }),
        },
        T0,
    );
    h.store.save(&job).unwrap();

    // The first run is late after sleep; the next still belongs to the original cadence.
    h.clock.0.store(T0 + HOUR + 5_000, Ordering::SeqCst);
    assert_eq!(h.scheduler.tick().await, Some(T0 + 2 * HOUR));
    assert_eq!(
        h.seen.try_recv().unwrap().stored_next_run,
        Some(T0 + 2 * HOUR)
    );
    assert_eq!(
        h.store.load(&job.id).unwrap().unwrap().state.next_run_at_ms,
        Some(T0 + 2 * HOUR)
    );
}

#[tokio::test]
async fn a_due_check_runs_with_its_state_after_its_next_run_is_saved() {
    let mut h = harness(fired("Back in stock", json!({ "hash": "b" })));
    let job = Job {
        state: JobState {
            check_state: Some(json!({ "hash": "a" })),
            ..hourly_check("Watch the shop").state
        },
        ..hourly_check("Watch the shop")
    };
    h.store.save(&job).unwrap();

    assert_eq!(h.scheduler.tick().await, Some(T0 + HOUR));
    assert!(h.seen.try_recv().is_err(), "nothing is due yet");

    h.clock.0.store(T0 + HOUR, Ordering::SeqCst);
    let next = h.scheduler.tick().await;

    assert_eq!(next, Some(T0 + 2 * HOUR));
    assert_eq!(
        h.seen.try_recv().unwrap(),
        Seen {
            state: Some(json!({ "hash": "a" })),
            stored_next_run: Some(T0 + 2 * HOUR),
        }
    );
    let stored = h.store.load(&job.id).unwrap().unwrap();
    assert_eq!(
        stored.state,
        JobState {
            next_run_at_ms: Some(T0 + 2 * HOUR),
            last_run_at_ms: Some(T0 + HOUR),
            last_status: Some(RunStatus::Ok),
            last_error: None,
            consecutive_errors: 0,
            check_state: Some(json!({ "hash": "b" })),
        }
    );
    let items = h.inbox.list().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (
            items[0].kind,
            items[0].title.as_str(),
            items[0].body.as_str(),
            items[0].schedule_id.as_deref(),
        ),
        (
            ItemKind::Watch,
            "Watch the shop",
            "Back in stock",
            Some(job.id.as_str()),
        )
    );
}

#[tokio::test]
async fn a_quiet_check_raises_nothing_and_a_failed_one_keeps_its_state() {
    let mut h = harness(CheckOutcome::Evaluated {
        fire: false,
        message: None,
        state: Some(json!({ "hash": "a" })),
    });
    let job = hourly_check("Watch the page");
    h.store.save(&job).unwrap();
    h.clock.0.store(T0 + HOUR, Ordering::SeqCst);
    h.scheduler.tick().await;
    assert_eq!(h.inbox.list().unwrap(), Vec::new());

    *h.check.outcome.lock().unwrap() = CheckOutcome::Failed {
        error: "the page did not answer".to_string(),
    };
    h.clock.0.store(T0 + 2 * HOUR, Ordering::SeqCst);
    h.scheduler.tick().await;

    let state = h.store.load(&job.id).unwrap().unwrap().state;
    assert_eq!(
        (
            state.last_status,
            state.last_error.as_deref(),
            state.consecutive_errors,
            state.check_state,
        ),
        (
            Some(RunStatus::Error),
            Some("the page did not answer"),
            1,
            Some(json!({ "hash": "a" })),
        )
    );
    assert_eq!(h.seen.try_recv().unwrap().state, None);
    assert_eq!(
        h.seen.try_recv().unwrap().state,
        Some(json!({ "hash": "a" }))
    );
}

#[tokio::test]
async fn disabled_jobs_and_unknown_checks_do_not_run_a_check() {
    let mut h = harness(fired("Changed", json!({})));
    let disabled = Job {
        enabled: false,
        ..hourly_check("Paused")
    };
    let unknown = Job {
        payload: Payload::Check {
            check: json!({ "kind": "script" }),
        },
        ..hourly_check("Unknown")
    };
    h.store.save(&disabled).unwrap();
    h.store.save(&unknown).unwrap();
    h.clock.0.store(T0 + HOUR, Ordering::SeqCst);

    h.scheduler.tick().await;

    assert!(h.seen.try_recv().is_err());
    assert_eq!(h.store.load(&disabled.id).unwrap(), Some(disabled));
    let unknown = h.store.load(&unknown.id).unwrap().unwrap().state;
    assert_eq!(unknown.last_status, Some(RunStatus::Error));
    assert_eq!(h.inbox.list().unwrap(), Vec::new());
}

#[test]
fn the_timer_rechecks_the_wall_clock_at_least_every_minute() {
    assert_eq!(timer_delay(None, T0), MAX_TIMER_DELAY);
    assert_eq!(timer_delay(Some(T0 + HOUR), T0), MAX_TIMER_DELAY);
    assert_eq!(timer_delay(Some(T0 + 500), T0), Duration::from_millis(500));
    assert_eq!(timer_delay(Some(T0 - 1), T0), MIN_REFIRE_GAP);
    assert_eq!(MAX_TIMER_DELAY, Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn a_job_due_after_the_mac_slept_runs_within_a_minute_of_waking() {
    let mut h = harness(fired("Changed", json!({})));
    h.store.save(&hourly_check("Watch the page")).unwrap();
    let _timer = h.scheduler.clone().spawn();

    // The process runs ten minutes and the wall clock with it: nothing is due.
    for _ in 0..10 {
        tokio::time::advance(Duration::from_secs(60)).await;
        h.clock.0.fetch_add(60_000, Ordering::SeqCst);
    }
    assert!(h.seen.try_recv().is_err());

    // The Mac sleeps past the next run: the wall clock jumps; the process's timers did not run.
    h.clock.0.store(T0 + HOUR + 5_000, Ordering::SeqCst);
    // One second over the minute: the timer's last sleep may have begun as the jump happened.
    let seen = tokio::time::timeout(Duration::from_secs(61), h.seen.recv()).await;

    assert!(seen.is_ok(), "the job runs within a minute of waking");
    assert_eq!(h.inbox.list().unwrap().len(), 1);
}

const MINUTE: i64 = 60_000;

fn quiet() -> CheckOutcome {
    CheckOutcome::Evaluated {
        fire: false,
        message: None,
        state: None,
    }
}

fn once_at(name: &str, at_ms: i64, check: Value) -> Job {
    Job::new(
        name.to_string(),
        Schedule::At { at_ms },
        Payload::Check { check },
        T0,
    )
}

/// Lets `by` pass on the wall clock and on the process's timers alike.
async fn pass(clock: &FakeClock, by: Duration) {
    clock
        .0
        .fetch_add(i64::try_from(by.as_millis()).unwrap(), Ordering::SeqCst);
    tokio::time::advance(by).await;
}

/// Lets the timer run until it waits again.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// A change made through the job book.
type Change = Box<dyn FnOnce(&JobStore) + Send>;

/// A check that makes a change through the job book while it runs, then finds `outcome`.
struct Meanwhile {
    store: JobStore,
    change: Mutex<Option<Change>>,
    outcome: CheckOutcome,
}

struct MeanwhileRun(Arc<Meanwhile>);

impl TypedCheck for MeanwhileRun {
    fn run<'a>(&'a self, _state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome> {
        Box::pin(async move {
            let change = self.0.change.lock().unwrap().take();
            if let Some(change) = change {
                change(&self.0.store);
            }
            self.0.outcome.clone()
        })
    }
}

impl CheckResolver for Arc<Meanwhile> {
    fn resolve(&self, _check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        Ok(Box::new(MeanwhileRun(Arc::clone(self))))
    }
}

struct Midrun {
    _data: tempfile::TempDir,
    store: JobStore,
    inbox: Inbox,
    scheduler: Scheduler,
}

/// A data folder holding `job`, and a scheduler at the job's first run whose check makes
/// `change` while it runs, then finds `outcome`.
fn midrun(
    job: &Job,
    outcome: CheckOutcome,
    change: impl FnOnce(&JobStore) + Send + 'static,
) -> Midrun {
    let data = tempfile::tempdir().unwrap();
    let schedules = data.path().join("schedules");
    let store = JobStore::new(schedules.clone());
    store.add(job).unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let check = Arc::new(Meanwhile {
        store: JobStore::new(schedules.clone()),
        change: Mutex::new(Some(Box::new(change))),
        outcome,
    });
    let scheduler = Scheduler::new(
        JobStore::new(schedules),
        Arc::new(FakeClock(AtomicI64::new(T0 + HOUR))),
        Arc::new(check),
        inbox.clone(),
    );
    Midrun {
        _data: data,
        store,
        inbox,
        scheduler,
    }
}

#[tokio::test]
async fn a_pause_made_while_a_check_runs_is_kept() {
    let job = hourly_check("Watch the shop");
    let id = job.id.clone();
    let h = midrun(
        &job,
        fired("Back in stock", json!({ "hash": "b" })),
        move |store| {
            store.pause(&id, T0 + HOUR).unwrap();
        },
    );

    h.scheduler.tick().await;

    // The pause stays, and the run's own result goes onto the paused job.
    assert_eq!(
        h.store.load(&job.id).unwrap(),
        Some(Job {
            enabled: false,
            state: JobState {
                next_run_at_ms: Some(T0 + 2 * HOUR),
                last_run_at_ms: Some(T0 + HOUR),
                last_status: Some(RunStatus::Ok),
                last_error: None,
                consecutive_errors: 0,
                check_state: Some(json!({ "hash": "b" })),
            },
            last_occurrence: Some(Occurrence {
                due_at_ms: T0 + HOUR,
                late: false,
            }),
            running: false,
            updated_at: T0 + HOUR,
            ..job
        })
    );
    // What the check found is kept with its news.
    assert_eq!(h.inbox.list().unwrap().len(), 1);
}

#[tokio::test]
async fn a_job_removed_while_its_check_runs_is_not_written_back() {
    let job = hourly_check("Watch the shop");
    let id = job.id.clone();
    let h = midrun(
        &job,
        fired("Back in stock", json!({ "hash": "b" })),
        move |store| {
            assert!(store.remove(&id).unwrap());
        },
    );

    assert_eq!(h.scheduler.tick().await, None);

    assert_eq!(h.store.list().unwrap(), Vec::new());
    // The news of a job removed while it ran goes with it.
    assert_eq!(h.inbox.list().unwrap(), Vec::new());
}

#[tokio::test]
async fn an_edited_check_keeps_its_new_definition_after_the_old_run() {
    let mut job = hourly_check("Watch the page");
    job.state.check_state = Some(json!({ "hash": "a" }));
    let sale = Payload::Check {
        check: json!({ "kind": "standIn", "url": "https://example.com/sale" }),
    };
    let id = job.id.clone();
    let edit = sale.clone();
    let h = midrun(
        &job,
        fired("Changed", json!({ "hash": "b" })),
        move |store| {
            store
                .update(
                    &id,
                    JobEdit {
                        payload: Some(edit),
                        ..JobEdit::default()
                    },
                    T0 + HOUR,
                )
                .unwrap();
        },
    );

    h.scheduler.tick().await;

    // The new check stays, with no state yet: what the old check found is not its own.
    assert_eq!(
        h.store.load(&job.id).unwrap(),
        Some(Job {
            payload: sale,
            state: JobState {
                next_run_at_ms: Some(T0 + 2 * HOUR),
                last_run_at_ms: Some(T0 + HOUR),
                last_status: Some(RunStatus::Ok),
                last_error: None,
                consecutive_errors: 0,
                check_state: None,
            },
            last_occurrence: Some(Occurrence {
                due_at_ms: T0 + HOUR,
                late: false,
            }),
            running: false,
            updated_at: T0 + HOUR,
            ..job
        })
    );
}

#[tokio::test]
async fn an_interrupted_run_is_recorded_as_failed_and_not_rerun() {
    let mut h = harness(fired("Changed", json!({})));
    // JT stopped while the job's first run went; its next run had already moved on.
    let job = Job {
        state: JobState {
            next_run_at_ms: Some(T0 + 2 * HOUR),
            last_run_at_ms: Some(T0 + HOUR),
            ..JobState::default()
        },
        last_occurrence: Some(Occurrence {
            due_at_ms: T0 + HOUR,
            late: false,
        }),
        running: true,
        updated_at: T0 + HOUR,
        ..hourly_check("Watch the page")
    };
    h.store.save(&job).unwrap();
    // JT starts again ten minutes later.
    h.clock.0.store(T0 + HOUR + 10 * MINUTE, Ordering::SeqCst);

    assert_eq!(h.scheduler.tick().await, Some(T0 + 2 * HOUR));
    assert_eq!(h.scheduler.tick().await, Some(T0 + 2 * HOUR));

    assert!(
        h.seen.try_recv().is_err(),
        "the cut-off run is not run again"
    );
    assert_eq!(
        h.store.load(&job.id).unwrap(),
        Some(Job {
            state: JobState {
                last_status: Some(RunStatus::Error),
                last_error: Some("JT stopped while this ran".to_string()),
                consecutive_errors: 1,
                ..job.state.clone()
            },
            running: false,
            ..job
        })
    );
    assert_eq!(h.inbox.list().unwrap(), Vec::new());
}

#[tokio::test]
async fn a_run_more_than_five_minutes_late_is_marked_late() {
    let h = harness(quiet());
    let job = hourly_check("Watch the page");
    h.store.save(&job).unwrap();
    // The Mac woke five minutes and a second after the job's time.
    let woke = T0 + HOUR + 5 * MINUTE + 1_000;
    h.clock.0.store(woke, Ordering::SeqCst);

    h.scheduler.tick().await;

    assert_eq!(
        h.store.load(&job.id).unwrap(),
        Some(Job {
            state: JobState {
                next_run_at_ms: Some(T0 + 2 * HOUR),
                last_run_at_ms: Some(woke),
                last_status: Some(RunStatus::Ok),
                ..JobState::default()
            },
            last_occurrence: Some(Occurrence {
                due_at_ms: T0 + HOUR,
                late: true,
            }),
            updated_at: woke,
            ..job
        })
    );
}

#[tokio::test]
async fn a_run_within_five_minutes_is_on_time() {
    let h = harness(quiet());
    let job = hourly_check("Watch the page");
    h.store.save(&job).unwrap();
    // The timer was held up five minutes.
    let ran = T0 + HOUR + 5 * MINUTE;
    h.clock.0.store(ran, Ordering::SeqCst);

    h.scheduler.tick().await;

    assert_eq!(
        h.store.load(&job.id).unwrap(),
        Some(Job {
            state: JobState {
                next_run_at_ms: Some(T0 + 2 * HOUR),
                last_run_at_ms: Some(ran),
                last_status: Some(RunStatus::Ok),
                ..JobState::default()
            },
            last_occurrence: Some(Occurrence {
                due_at_ms: T0 + HOUR,
                late: false,
            }),
            updated_at: ran,
            ..job
        })
    );
}

#[tokio::test]
async fn a_job_that_missed_several_times_runs_once() {
    let mut h = harness(fired("Changed", json!({})));
    h.store.save(&hourly_check("Watch the page")).unwrap();
    // The Mac slept through five of the job's hourly times.
    h.clock
        .0
        .store(T0 + 5 * HOUR + 30 * MINUTE, Ordering::SeqCst);

    assert_eq!(h.scheduler.tick().await, Some(T0 + 6 * HOUR));
    assert_eq!(h.scheduler.tick().await, Some(T0 + 6 * HOUR));

    assert!(h.seen.try_recv().is_ok());
    assert!(h.seen.try_recv().is_err(), "it ran once");
    assert_eq!(h.inbox.list().unwrap().len(), 1);
}

#[tokio::test]
async fn a_one_shot_missed_while_asleep_runs_once() {
    let mut h = harness(fired("Time to stretch", json!({})));
    h.store
        .save(&once_at("Stretch", T0 + HOUR, json!({ "kind": "standIn" })))
        .unwrap();
    // The Mac slept through its time and woke hours later.
    h.clock.0.store(T0 + 5 * HOUR, Ordering::SeqCst);

    assert_eq!(h.scheduler.tick().await, None);
    assert_eq!(h.scheduler.tick().await, None);

    assert!(h.seen.try_recv().is_ok());
    assert!(h.seen.try_recv().is_err(), "it ran once");
    assert_eq!(h.inbox.list().unwrap().len(), 1);
}

#[tokio::test]
async fn a_job_resumed_after_its_time_runs_once_late() {
    let mut h = harness(quiet());
    let job = hourly_check("Watch the page");
    h.store.add(&job).unwrap();
    // Paused ten minutes in, it does not run in the three hours that follow.
    h.store.pause(&job.id, T0 + 10 * MINUTE).unwrap();
    h.clock.0.store(T0 + 3 * HOUR, Ordering::SeqCst);
    assert_eq!(h.scheduler.tick().await, None);
    assert!(h.seen.try_recv().is_err());

    // Resumed, the time it missed while paused runs once, late; then it keeps its hours.
    h.store.resume(&job.id, T0 + 3 * HOUR).unwrap();
    assert_eq!(h.scheduler.tick().await, Some(T0 + 4 * HOUR));
    assert_eq!(h.scheduler.tick().await, Some(T0 + 4 * HOUR));

    assert!(h.seen.try_recv().is_ok());
    assert!(h.seen.try_recv().is_err(), "it ran once");
    assert_eq!(
        h.store.load(&job.id).unwrap().unwrap().last_occurrence,
        Some(Occurrence {
            due_at_ms: T0 + HOUR,
            late: true,
        })
    );
}

#[tokio::test]
async fn a_finished_one_shot_is_removed_and_a_failed_one_is_kept_paused() {
    let h = harness(fired("Time to stretch", json!({})));
    let finished = once_at("Stretch", T0 + HOUR, json!({ "kind": "standIn" }));
    // The stand-in knows no such check, so this one's run fails.
    let failed = once_at("Check the oven", T0 + HOUR, json!({ "kind": "script" }));
    h.store.add(&finished).unwrap();
    h.store.add(&failed).unwrap();
    h.clock.0.store(T0 + HOUR, Ordering::SeqCst);

    assert_eq!(h.scheduler.tick().await, None);

    assert_eq!(
        h.store.list().unwrap(),
        vec![Job {
            enabled: false,
            state: JobState {
                next_run_at_ms: None,
                last_run_at_ms: Some(T0 + HOUR),
                last_status: Some(RunStatus::Error),
                last_error: Some(r#"unknown check: {"kind":"script"}"#.to_string()),
                consecutive_errors: 1,
                check_state: None,
            },
            last_occurrence: Some(Occurrence {
                due_at_ms: T0 + HOUR,
                late: false,
            }),
            running: false,
            updated_at: T0 + HOUR,
            ..failed
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn a_job_added_to_run_in_five_seconds_runs_then() {
    let mut h = harness(fired("Time to stretch", json!({})));
    let _timer = h.scheduler.clone().spawn();
    // With nothing to run, the timer sleeps its longest.
    settle().await;

    h.store
        .add(&once_at(
            "Stretch",
            T0 + 5_000,
            json!({ "kind": "standIn" }),
        ))
        .unwrap();
    settle().await;
    pass(&h.clock, Duration::from_secs(4)).await;
    assert!(h.seen.try_recv().is_err(), "not before its time");
    pass(&h.clock, Duration::from_secs(1)).await;
    let ran = tokio::time::timeout(Duration::from_secs(1), h.seen.recv()).await;

    assert!(
        ran.is_ok(),
        "it runs at its time, not at the timer's next minute"
    );
}

/// A check that never answers, as a page that never finishes loading.
struct Hung;

impl TypedCheck for Hung {
    fn run<'a>(&'a self, _state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome> {
        Box::pin(futures::future::pending())
    }
}

struct HungChecks;

impl CheckResolver for HungChecks {
    fn resolve(&self, _check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        Ok(Box::new(Hung))
    }
}

#[tokio::test]
async fn a_tick_runs_the_whole_due_batch_beyond_the_concurrency_limit() {
    let h = harness(quiet());
    for index in 0..9 {
        h.store
            .add(&Job::new(
                format!("Reminder {index}"),
                Schedule::At { at_ms: T0 },
                Payload::Reminder {
                    text: format!("Reminder {index}"),
                },
                T0 - MINUTE,
            ))
            .unwrap();
    }

    assert_eq!(h.scheduler.tick().await, None);
    assert_eq!(h.inbox.list().unwrap().len(), 9);
    assert!(h.store.list().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_running_check_does_not_take_the_free_slot_when_it_is_due_again() {
    let h = harness(quiet());
    let scheduler = Scheduler::new(
        h.store.clone(),
        h.clock.clone(),
        Arc::new(HungChecks),
        h.inbox.clone(),
    );
    for index in 0..7 {
        h.store
            .add(&Job::new(
                format!("Watch {index}"),
                Schedule::Every {
                    every_ms: MINUTE,
                    anchor_ms: Some(T0 - MINUTE),
                },
                Payload::Check {
                    check: json!({ "kind": "hung" }),
                },
                T0 - MINUTE,
            ))
            .unwrap();
    }
    let mut runs = JoinSet::new();
    scheduler.start_due(&mut runs);
    settle().await;
    assert!(h.store.list().unwrap().iter().all(|job| job.running));

    // Each watch is still running when its next interval passes. The eighth slot is free
    // for a reminder that became due later, even though the watches sort before it.
    h.clock.0.store(T0 + 2 * MINUTE, Ordering::SeqCst);
    h.store
        .add(&Job::new(
            "Stretch".to_string(),
            Schedule::At {
                at_ms: T0 + 2 * MINUTE,
            },
            Payload::Reminder {
                text: "Stretch".to_string(),
            },
            T0,
        ))
        .unwrap();
    scheduler.start_due(&mut runs);
    runs.join_next().await.unwrap().unwrap();

    let told = h.inbox.list().unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0].kind, told[0].title.as_str()),
        (ItemKind::Reminder, "Stretch")
    );
    runs.shutdown().await;
}

/// A data folder whose checks never answer, at `T0`.
fn hung() -> (tempfile::TempDir, JobStore, Inbox, Scheduler) {
    let data = tempfile::tempdir().unwrap();
    let store = JobStore::new(data.path().join("schedules"));
    let inbox = Inbox::open(data.path().join("inbox"));
    let scheduler = Scheduler::new(
        store.clone(),
        Arc::new(FakeClock(AtomicI64::new(T0))),
        Arc::new(HungChecks),
        inbox.clone(),
    );
    (data, store, inbox, scheduler)
}

#[tokio::test(start_paused = true)]
async fn a_slow_check_does_not_hold_back_a_reminder() {
    let (_data, store, inbox, scheduler) = hung();
    // Both came due while the Mac slept: the watch first, the reminder a minute later.
    store
        .add(&once_at(
            "Watch the shop",
            T0 - 2 * 60_000,
            json!({ "kind": "hung" }),
        ))
        .unwrap();
    store
        .add(&Job::new(
            "Stretch".to_string(),
            Schedule::At { at_ms: T0 - 60_000 },
            Payload::Reminder {
                text: "Stretch".to_string(),
            },
            T0 - HOUR,
        ))
        .unwrap();
    let mut items = inbox.subscribe();
    let ticking = tokio::spawn(async move { scheduler.tick().await });

    // Told at once, with no time passing for the stuck watch.
    let told = match tokio::time::timeout(Duration::from_secs(5), items.recv())
        .await
        .expect("the reminder is told while the watch is still stuck")
        .expect("an item")
    {
        codex_inbox::InboxEvent::Changed(item) => item,
        other => panic!("expected a raised item, got {other:?}"),
    };
    assert_eq!(
        (told.kind, told.title.as_str()),
        (ItemKind::Reminder, "Stretch")
    );
    ticking.abort();
}

#[tokio::test(start_paused = true)]
async fn a_check_that_runs_too_long_fails_its_run() {
    let (_data, store, _inbox, scheduler) = hung();
    let job = Job::new(
        "Watch the shop".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: Some(T0 - HOUR),
        },
        Payload::Check {
            check: json!({ "kind": "hung" }),
        },
        T0 - HOUR,
    );
    store.add(&job).unwrap();

    let ran = tokio::time::timeout(Duration::from_secs(60 * 60), scheduler.tick()).await;

    assert!(ran.is_ok(), "the run ends at its time limit");
    let ended = store.load(&job.id).unwrap().expect("still kept");
    assert_eq!(
        (
            ended.running,
            ended.state.last_status,
            ended.state.last_error.as_deref(),
        ),
        (
            false,
            Some(RunStatus::Error),
            Some("the check took longer than 10 minutes"),
        )
    );
}

#[tokio::test(start_paused = true)]
async fn a_run_cut_off_by_the_scheduler_stopping_is_recorded_and_can_run_again() {
    let (_data, store, _inbox, scheduler) = hung();
    let job = Job::new(
        "Watch the shop".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: Some(T0 - HOUR),
        },
        Payload::Check {
            check: json!({ "kind": "hung" }),
        },
        T0 - HOUR,
    );
    store.add(&job).unwrap();
    let timer = scheduler.clone().spawn();
    settle().await;
    assert!(store.load(&job.id).unwrap().expect("kept").running);

    drop(timer);
    // The timer and then its run are dropped as the runtime gets to them.
    for _ in 0..10 {
        settle().await;
    }

    let ended = store.load(&job.id).unwrap().expect("still kept");
    assert_eq!(
        (ended.running, ended.state.last_error.as_deref()),
        (false, Some("JT stopped while this ran"))
    );
    // The book no longer counts the run as under way, so the job's next time runs it.
    assert!(store.start_run(&job.id, T0 + HOUR).unwrap().is_some());
}

#[tokio::test]
async fn reminders_and_tasks_cut_off_by_jt_stopping_each_raise_one_failed_item() {
    let h = harness(quiet());
    let due = T0 + HOUR;
    // JT stopped while each was being run for the time it was due.
    let cut_off = |name: &str, payload: Payload| Job {
        last_occurrence: Some(Occurrence {
            due_at_ms: due,
            late: false,
        }),
        running: true,
        ..Job::new(name.to_string(), Schedule::At { at_ms: due }, payload, T0)
    };
    let reminder = cut_off(
        "Call Sam at 5",
        Payload::Reminder {
            text: "Call Sam".to_string(),
        },
    );
    let task = cut_off(
        "Summarize the build log",
        Payload::Task {
            task: json!({ "instruction": "Summarize the build log" }),
        },
    );
    h.store.save(&reminder).unwrap();
    h.store.save(&task).unwrap();
    // JT starts again ten minutes later.
    h.clock.0.store(due + 10 * MINUTE, Ordering::SeqCst);

    h.scheduler.tick().await;
    h.scheduler.tick().await;

    let mut told: Vec<_> = h
        .inbox
        .list()
        .unwrap()
        .into_iter()
        .map(|item| {
            (
                item.key,
                item.kind,
                item.title,
                item.body.starts_with("JT stopped"),
                item.schedule_id,
            )
        })
        .collect();
    told.sort_by(|a, b| a.0.cmp(&b.0));
    let mut expected = vec![
        (
            format!("schedule:{}:{due}:interrupted", reminder.id),
            ItemKind::Failed,
            "Call Sam".to_string(),
            true,
            Some(reminder.id.clone()),
        ),
        (
            format!("schedule:{}:{due}:interrupted", task.id),
            ItemKind::Failed,
            "Summarize the build log".to_string(),
            true,
            Some(task.id.clone()),
        ),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(told, expected);
    // Each stays paused with what stopped it, as a failed one-shot does.
    for id in [&reminder.id, &task.id] {
        let kept = h.store.load(id).unwrap().expect("kept paused");
        assert_eq!(
            (kept.enabled, kept.state.last_error.as_deref()),
            (false, Some("JT stopped while this ran"))
        );
    }
}

#[tokio::test]
async fn a_reminder_raised_before_jt_stopped_raises_no_cut_off_item() {
    let h = harness(quiet());
    let due = T0 + HOUR;
    let occurrence = Occurrence {
        due_at_ms: due,
        late: false,
    };
    let reminder = Job {
        last_occurrence: Some(occurrence),
        running: true,
        ..Job::new(
            "Call Sam at 5".to_string(),
            Schedule::At { at_ms: due },
            Payload::Reminder {
                text: "Call Sam".to_string(),
            },
            T0,
        )
    };
    h.store.save(&reminder).unwrap();
    // JT raised the reminder and stopped before its run was saved as ended.
    assert_eq!(
        crate::reminder_run::record(&reminder, "Call Sam", occurrence, &h.inbox),
        None
    );
    // JT starts again ten minutes later.
    h.clock.0.store(due + 10 * MINUTE, Ordering::SeqCst);

    h.scheduler.tick().await;
    h.scheduler.tick().await;

    assert_eq!(
        h.inbox
            .list()
            .unwrap()
            .into_iter()
            .map(|item| (item.key, item.kind, item.title))
            .collect::<Vec<_>>(),
        vec![(
            format!("schedule:{}:{due}", reminder.id),
            ItemKind::Reminder,
            "Call Sam".to_string(),
        )]
    );
}

#[tokio::test]
async fn a_reminder_raised_before_jt_stopped_ends_as_a_run_that_went_well() {
    let h = harness(quiet());
    let due = T0 + HOUR;
    let occurrence = Occurrence {
        due_at_ms: due,
        late: false,
    };
    let reminder = Job::new(
        "Stretch".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: Some(T0),
        },
        Payload::Reminder {
            text: "Stretch".to_string(),
        },
        T0,
    );
    let reminder = Job {
        state: JobState {
            next_run_at_ms: Some(due + HOUR),
            last_run_at_ms: Some(due),
            ..reminder.state.clone()
        },
        last_occurrence: Some(occurrence),
        running: true,
        ..reminder
    };
    h.store.save(&reminder).unwrap();
    // JT raised the reminder and stopped before its run was saved as ended.
    assert_eq!(
        crate::reminder_run::record(&reminder, "Stretch", occurrence, &h.inbox),
        None
    );
    // JT starts again ten minutes later.
    h.clock.0.store(due + 10 * MINUTE, Ordering::SeqCst);

    h.scheduler.tick().await;

    let kept = h.store.load(&reminder.id).unwrap().expect("kept");
    assert_eq!(
        (
            kept.running,
            kept.state.last_status,
            kept.state.last_error,
            kept.state.consecutive_errors,
        ),
        (false, Some(RunStatus::Ok), None, 0)
    );
}

/// A scheduler with no jobs, on a clock that stands still, and one reminder in its inbox.
fn with_a_reminder() -> (
    tempfile::TempDir,
    Inbox,
    codex_inbox::InboxItem,
    Arc<FakeClock>,
    Scheduler,
) {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let item = inbox
        .raise(NewItem::new("mum", ItemKind::Reminder, "Call Mum"))
        .unwrap()
        .unwrap();
    let clock = Arc::new(FakeClock(AtomicI64::new(codex_inbox::now_millis())));
    let scheduler = Scheduler::new(
        JobStore::new(data.path().join("schedules")),
        clock.clone(),
        Arc::new(HungChecks),
        inbox.clone(),
    );
    (data, inbox, item, clock, scheduler)
}

#[tokio::test(start_paused = true)]
async fn the_timer_brings_a_snoozed_item_back_at_its_time() {
    let (_data, inbox, item, clock, scheduler) = with_a_reminder();
    let _timer = scheduler.spawn();
    // The timer is asleep for a minute when the item is snoozed for ten seconds.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let until = clock.now_ms() + 10_000;
    inbox.snooze(&item.id, until).unwrap();
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert_eq!(inbox.list().unwrap(), Vec::new());

    clock.0.store(until, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(3)).await;

    assert_eq!(
        inbox
            .list()
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        vec![item.id]
    );
}

#[tokio::test]
async fn while_everything_is_paused_a_snoozed_item_waits_as_a_reminder_does() {
    let (data, inbox, item, clock, scheduler) = with_a_reminder();
    let until = clock.now_ms() + HOUR;
    inbox.snooze(&item.id, until).unwrap();
    assert_eq!(scheduler.tick().await, Some(until));
    clock.0.store(until + HOUR, Ordering::SeqCst);

    pause(data.path(), /*reason*/ None, until).unwrap();
    scheduler.tick().await;
    assert_eq!(inbox.list().unwrap(), Vec::new());

    resume(data.path()).unwrap();
    assert_eq!(scheduler.tick().await, None);
    assert_eq!(inbox.list().unwrap().len(), 1);
}
