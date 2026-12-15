use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_inbox::item_id;
use futures::future::BoxFuture;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use crate::CheckResolver;
use crate::Clock;
use crate::Job;
use crate::JobStore;
use crate::Occurrence;
use crate::Payload;
use crate::RunStatus;
use crate::Schedule;
use crate::Scheduler;
use crate::TaskStarter;
use crate::TypedCheck;
use crate::local_label;
use crate::user_zone;

const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct NoChecks;

impl CheckResolver for NoChecks {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        Err(format!("no checks run here: {check}"))
    }
}

/// A stand-in for the host's task starter: it keeps each start and answers `answer`.
struct StandInStarter {
    started: Mutex<Vec<(String, Value, Occurrence)>>,
    answer: Result<String, String>,
}

impl TaskStarter for StandInStarter {
    fn start<'a>(
        &'a self,
        job: &'a Job,
        task: &'a Value,
        occurrence: Occurrence,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.started
                .lock()
                .unwrap()
                .push((job.id.clone(), task.clone(), occurrence));
            self.answer.clone()
        })
    }
}

struct Harness {
    _data: tempfile::TempDir,
    store: JobStore,
    inbox: Inbox,
    clock: Arc<FakeClock>,
}

impl Harness {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        Self {
            store: JobStore::new(data.path().join("schedules")),
            inbox: Inbox::open(data.path().join("inbox")),
            clock: Arc::new(FakeClock(AtomicI64::new(T0))),
            _data: data,
        }
    }

    fn scheduler(&self) -> Scheduler {
        Scheduler::new(
            self.store.clone(),
            self.clock.clone(),
            Arc::new(NoChecks),
            self.inbox.clone(),
        )
    }

    fn scheduler_starting(&self, starter: Arc<StandInStarter>) -> Scheduler {
        Scheduler::with_tasks(
            self.store.clone(),
            self.clock.clone(),
            Arc::new(NoChecks),
            starter,
            self.inbox.clone(),
        )
    }

    /// The data folder the schedules are kept in.
    fn data(&self) -> &std::path::Path {
        self._data.path()
    }

    fn at(&self, now_ms: i64) {
        self.clock.0.store(now_ms, Ordering::SeqCst);
    }

    /// Each item as (id, kind, title, body, schedule).
    fn items(&self) -> Vec<(String, ItemKind, String, String, Option<String>)> {
        self.inbox
            .list()
            .unwrap()
            .into_iter()
            .map(|item: InboxItem| (item.id, item.kind, item.title, item.body, item.schedule_id))
            .collect()
    }
}

fn reminder(name: &str, schedule: Schedule, text: &str) -> Job {
    Job::new(
        name.to_string(),
        schedule,
        Payload::Reminder {
            text: text.to_string(),
        },
        T0,
    )
}

fn hourly_task(task: Value) -> Job {
    Job::new(
        "Check the build".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Task { task },
        T0,
    )
}

#[tokio::test]
async fn a_due_reminder_raises_one_item_with_its_words() {
    let h = Harness::new();
    let job = reminder(
        "Call Mum",
        Schedule::At { at_ms: T0 + HOUR },
        "Call Mum about Sunday",
    );
    h.store.add(&job).unwrap();
    let scheduler = h.scheduler();

    h.at(T0 + HOUR);
    scheduler.tick().await;
    scheduler.tick().await;

    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}", job.id, T0 + HOUR)),
            ItemKind::Reminder,
            "Call Mum about Sunday".to_string(),
            String::new(),
            Some(job.id.clone()),
        )]
    );
    // A one-shot reminder that was told is done.
    assert_eq!(h.store.load(&job.id).unwrap(), None);
}

#[tokio::test]
async fn a_late_reminder_says_when_it_was_due() {
    let h = Harness::new();
    let job = reminder(
        "Stretch",
        Schedule::Every {
            every_ms: 24 * HOUR,
            anchor_ms: Some(T0 + HOUR),
        },
        "Stretch your back",
    );
    h.store.add(&job).unwrap();

    // The Mac slept through the time and woke ten minutes later.
    h.at(T0 + HOUR + 10 * MINUTE);
    h.scheduler().tick().await;

    let due = local_label(T0 + HOUR, &user_zone()).unwrap();
    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}", job.id, T0 + HOUR)),
            ItemKind::Reminder,
            "Stretch your back".to_string(),
            format!("Late: it was due at {due}."),
            Some(job.id.clone()),
        )]
    );
}

#[tokio::test]
async fn a_due_task_is_started_once_with_its_saved_task() {
    let h = Harness::new();
    let task = json!({ "instruction": "Run the tests and tell me what broke" });
    let job = hourly_task(task.clone());
    h.store.add(&job).unwrap();
    let starter = Arc::new(StandInStarter {
        started: Mutex::new(Vec::new()),
        answer: Ok("dlg_1".to_string()),
    });
    let scheduler = h.scheduler_starting(starter.clone());

    h.at(T0 + HOUR);
    scheduler.tick().await;
    scheduler.tick().await;

    assert_eq!(
        *starter.started.lock().unwrap(),
        vec![(
            job.id.clone(),
            task,
            Occurrence {
                due_at_ms: T0 + HOUR,
                late: false,
            },
        )]
    );
    let state = h.store.load(&job.id).unwrap().unwrap().state;
    assert_eq!(
        (state.last_status, state.last_error, state.next_run_at_ms),
        (Some(RunStatus::Ok), None, Some(T0 + 2 * HOUR))
    );
    // Its report travels as any background work's; the scheduler raises nothing.
    assert_eq!(h.items(), Vec::new());
}

#[tokio::test]
async fn a_task_that_cannot_start_raises_one_failed_item() {
    let h = Harness::new();
    let job = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&job).unwrap();
    let starter = Arc::new(StandInStarter {
        started: Mutex::new(Vec::new()),
        answer: Err("the executor is not installed".to_string()),
    });
    let scheduler = h.scheduler_starting(starter);

    h.at(T0 + HOUR);
    scheduler.tick().await;
    scheduler.tick().await;

    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}:failed", job.id, T0 + HOUR)),
            ItemKind::Failed,
            "Check the build".to_string(),
            "The scheduled task could not start: the executor is not installed".to_string(),
            Some(job.id.clone()),
        )]
    );
    let state = h.store.load(&job.id).unwrap().unwrap().state;
    assert_eq!(
        (
            state.last_status,
            state.last_error.as_deref(),
            state.consecutive_errors
        ),
        (
            Some(RunStatus::Error),
            Some("the executor is not installed"),
            1
        )
    );
}

#[tokio::test]
async fn a_task_without_a_starter_fails_and_says_so() {
    let h = Harness::new();
    let job = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&job).unwrap();

    h.at(T0 + HOUR);
    h.scheduler().tick().await;

    let state = h.store.load(&job.id).unwrap().unwrap().state;
    assert_eq!(
        (state.last_status, state.last_error.as_deref()),
        (
            Some(RunStatus::Error),
            Some("scheduled tasks are not connected")
        )
    );
    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}:failed", job.id, T0 + HOUR)),
            ItemKind::Failed,
            "Check the build".to_string(),
            "The scheduled task could not start: scheduled tasks are not connected".to_string(),
            Some(job.id.clone()),
        )]
    );
}

#[tokio::test]
async fn nothing_fires_while_everything_is_paused() {
    let h = Harness::new();
    let starter = Arc::new(StandInStarter {
        started: Mutex::default(),
        answer: Ok("dlg_1".to_string()),
    });
    // A reminder, a task and a folder watch, all due by T0 + 1 h.
    let reminder = reminder("Call Mum", Schedule::At { at_ms: T0 + HOUR }, "Call Mum");
    let task = hourly_task(json!({ "instruction": "Run the tests" }));
    let watch = Job::new(
        "Watch the downloads folder".to_string(),
        Schedule::Every {
            every_ms: 24 * HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "newFiles", "folder": "/Users/someone/Downloads" }),
        },
        T0,
    );
    for job in [&reminder, &task, &watch] {
        h.store.add(job).unwrap();
    }
    crate::pause(h.data(), Some("deploy window"), T0).unwrap();

    h.at(T0 + HOUR);
    // A change in the watched folder asks for the watch now, as folder watches do.
    h.store.run_soon(&watch.id, T0 + HOUR).unwrap();
    let before = h.store.list().unwrap();
    let scheduler = h.scheduler_starting(starter.clone());
    scheduler.tick().await;
    scheduler.tick().await;

    // Nothing ran, and everything that fell due is still due.
    assert_eq!(h.store.list().unwrap(), before);
    assert_eq!(h.items(), Vec::new());
    assert!(starter.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pausing_before_a_queued_run_starts_keeps_it_due_until_resume() {
    let h = Harness::new();
    let job = reminder("Stretch", Schedule::At { at_ms: T0 + HOUR }, "Stretch");
    h.store.add(&job).unwrap();
    h.at(T0 + HOUR);
    let scheduler = h.scheduler();
    let mut runs = tokio::task::JoinSet::new();

    // The timer queued the due run, but its future has not been polled yet.
    scheduler.start_due(&mut runs);
    crate::pause(h.data(), None, T0 + HOUR).unwrap();
    while let Some(result) = runs.join_next().await {
        result.unwrap();
    }
    assert_eq!(h.store.load(&job.id).unwrap(), Some(job.clone()));
    assert_eq!(h.items(), Vec::new());

    h.at(T0 + HOUR + 10 * MINUTE);
    crate::resume(h.data()).unwrap();
    scheduler.tick().await;
    scheduler.tick().await;
    let due = local_label(T0 + HOUR, &user_zone()).unwrap();
    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}", job.id, T0 + HOUR)),
            ItemKind::Reminder,
            "Stretch".to_string(),
            format!("Late: it was due at {due}."),
            Some(job.id),
        )]
    );
}

#[tokio::test]
async fn due_jobs_run_once_after_resume_labelled_late() {
    let h = Harness::new();
    let starter = Arc::new(StandInStarter {
        started: Mutex::default(),
        answer: Ok("dlg_1".to_string()),
    });
    let stretch = reminder(
        "Stretch",
        Schedule::Every {
            every_ms: 24 * HOUR,
            anchor_ms: Some(T0 + HOUR),
        },
        "Stretch your back",
    );
    let task = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&stretch).unwrap();
    h.store.add(&task).unwrap();
    let scheduler = h.scheduler_starting(starter.clone());
    crate::pause(h.data(), None, T0).unwrap();

    // Both fall due while everything is paused; the user resumes ten minutes later.
    h.at(T0 + HOUR);
    scheduler.tick().await;
    h.at(T0 + HOUR + 10 * MINUTE);
    scheduler.tick().await;
    assert_eq!(h.items(), Vec::new());
    crate::resume(h.data()).unwrap();
    scheduler.tick().await;
    scheduler.tick().await;

    let due = local_label(T0 + HOUR, &user_zone()).unwrap();
    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}", stretch.id, T0 + HOUR)),
            ItemKind::Reminder,
            "Stretch your back".to_string(),
            format!("Late: it was due at {due}."),
            Some(stretch.id.clone()),
        )]
    );
    assert_eq!(
        *starter.started.lock().unwrap(),
        vec![(
            task.id.clone(),
            json!({ "instruction": "Run the tests" }),
            Occurrence {
                due_at_ms: T0 + HOUR,
                late: true,
            },
        )]
    );
}

/// A host whose first start meets the switch: everything is paused after the run's own check,
/// so the start is refused as JT refuses new work while paused. Later starts go through.
struct PausedOnFirstStart {
    data: std::path::PathBuf,
    started: Mutex<Vec<Occurrence>>,
}

impl TaskStarter for PausedOnFirstStart {
    fn start<'a>(
        &'a self,
        _job: &'a Job,
        _task: &'a Value,
        occurrence: Occurrence,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let mut started = self.started.lock().unwrap();
            started.push(occurrence);
            if started.len() == 1 {
                crate::pause(&self.data, None, T0 + HOUR).unwrap();
                return Err(crate::PAUSED_REFUSAL.to_string());
            }
            Ok("dlg_1".to_string())
        })
    }
}

#[tokio::test]
async fn a_task_whose_start_meets_the_switch_stays_due_until_resume() {
    let h = Harness::new();
    let job = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&job).unwrap();
    let starter = Arc::new(PausedOnFirstStart {
        data: h.data().to_path_buf(),
        started: Mutex::new(Vec::new()),
    });
    let scheduler = Scheduler::with_tasks(
        h.store.clone(),
        h.clock.clone(),
        Arc::new(NoChecks),
        starter.clone(),
        h.inbox.clone(),
    );

    h.at(T0 + HOUR);
    scheduler.tick().await;
    let held = h.store.load(&job.id).unwrap().unwrap();
    let news_while_paused = h.items();
    h.at(T0 + HOUR + 10 * MINUTE);
    crate::resume(h.data()).unwrap();
    scheduler.tick().await;

    assert_eq!(
        (
            held.running,
            held.state.next_run_at_ms,
            held.state.last_status,
            news_while_paused,
        ),
        (false, Some(T0 + HOUR), None, Vec::new())
    );
    // After resume it starts once for the time it was due, labelled late, and is recorded.
    assert_eq!(
        starter.started.lock().unwrap().clone(),
        vec![
            Occurrence {
                due_at_ms: T0 + HOUR,
                late: false
            },
            Occurrence {
                due_at_ms: T0 + HOUR,
                late: true
            },
        ]
    );
    let after = h.store.load(&job.id).unwrap().unwrap();
    assert_eq!(
        (after.state.last_status, h.items()),
        (Some(RunStatus::Ok), Vec::new())
    );
}

/// Changes the switch while a start is in flight, independently of why that start fails.
struct StartErrorDuringPause {
    data: std::path::PathBuf,
    error: String,
    resume_before_return: bool,
}

impl TaskStarter for StartErrorDuringPause {
    fn start<'a>(
        &'a self,
        _job: &'a Job,
        _task: &'a Value,
        _occurrence: Occurrence,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            crate::pause(&self.data, None, T0 + HOUR).unwrap();
            if self.resume_before_return {
                crate::resume(&self.data).unwrap();
            }
            Err(self.error.clone())
        })
    }
}

#[tokio::test]
async fn a_real_start_failure_during_pause_is_recorded() {
    let h = Harness::new();
    let job = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&job).unwrap();
    let scheduler = Scheduler::with_tasks(
        h.store.clone(),
        h.clock.clone(),
        Arc::new(NoChecks),
        Arc::new(StartErrorDuringPause {
            data: h.data().to_path_buf(),
            error: "the executor is not installed".to_string(),
            resume_before_return: false,
        }),
        h.inbox.clone(),
    );

    h.at(T0 + HOUR);
    scheduler.tick().await;

    let state = h.store.load(&job.id).unwrap().unwrap().state;
    assert_eq!(
        (state.last_status, state.last_error, state.next_run_at_ms),
        (
            Some(RunStatus::Error),
            Some("the executor is not installed".to_string()),
            Some(T0 + 2 * HOUR),
        )
    );
    assert_eq!(
        h.items(),
        vec![(
            item_id(&format!("schedule:{}:{}:failed", job.id, T0 + HOUR)),
            ItemKind::Failed,
            "Check the build".to_string(),
            "The scheduled task could not start: the executor is not installed".to_string(),
            Some(job.id),
        )]
    );
}

#[tokio::test]
async fn a_pause_refusal_stays_due_when_resumed_before_it_returns() {
    let h = Harness::new();
    let job = hourly_task(json!({ "instruction": "Run the tests" }));
    h.store.add(&job).unwrap();
    let scheduler = Scheduler::with_tasks(
        h.store.clone(),
        h.clock.clone(),
        Arc::new(NoChecks),
        Arc::new(StartErrorDuringPause {
            data: h.data().to_path_buf(),
            error: crate::PAUSED_REFUSAL.to_string(),
            resume_before_return: true,
        }),
        h.inbox.clone(),
    );

    h.at(T0 + HOUR);
    scheduler.tick().await;

    let kept = h.store.load(&job.id).unwrap().unwrap();
    assert_eq!(
        (
            crate::is_paused(h.data()),
            kept.running,
            kept.state.next_run_at_ms,
            kept.state.last_status,
            kept.state.last_error,
            h.items(),
        ),
        (false, false, Some(T0 + HOUR), None, None, Vec::new())
    );
}
