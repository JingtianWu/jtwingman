//! JT's scheduler: jobs kept in the data folder and run when due, by the wall clock, in the
//! backend process whether or not a conversation is open. Its timer also brings the inbox's
//! snoozed items back.

mod book;
mod check;
mod check_run;
mod cron;
mod job;
mod pause;
mod reminder_run;
mod request;
mod schedule;
mod task_run;
mod zone;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use tokio::task::JoinSet;
use tokio_util::task::AbortOnDropHandle;

pub use book::JobStore;
pub use check::CheckOutcome;
pub use check::CheckResolver;
pub use check::TypedCheck;
pub use cron::CronSchedule;
pub use job::Job;
pub use job::JobEdit;
pub use job::JobState;
pub use job::Occurrence;
pub use job::Payload;
pub use job::RunStatus;
pub use pause::PAUSE_FILE;
pub use pause::PauseState;
pub use pause::is_paused;
pub use pause::keep_paused_work;
pub use pause::pause;
pub use pause::pause_changes;
pub use pause::pause_path;
pub use pause::pause_state;
pub use pause::resume;
pub use request::Draft;
pub use request::JobKind;
pub use request::LastRun;
pub use request::ScheduleChange;
pub use request::ScheduleRequest;
pub use request::Summary;
pub use request::What;
pub use request::When;
pub use schedule::Schedule;
pub use schedule::next_run_at;
pub use task_run::TaskStarter;
pub use zone::LocalTimeError;
pub use zone::local_label;
pub use zone::local_time_ms;
pub use zone::user_zone;

/// A task starter's refusal when the global pause blocks admission. Hosts return this exact
/// error so the scheduler can keep the occurrence due even if the switch changes meanwhile.
pub const PAUSED_REFUSAL: &str = "JT is paused; new work is on hold until you resume everything.";

/// The longest the timer sleeps before it reads the wall clock again. Sleeping timers stop
/// while the Mac sleeps, so a long sleep would fire late by the time the Mac slept.
pub const MAX_TIMER_DELAY: Duration = Duration::from_secs(60);
/// The wait before the next tick when a tick left a job already due, so it cannot spin.
pub const MIN_REFIRE_GAP: Duration = Duration::from_secs(2);
/// The longest one run may take: a check, or starting a task. A run past it fails, so
/// one stuck job cannot hold its place for ever.
pub(crate) const RUN_TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
/// The most runs going at once; more due jobs wait for a run to end.
const MAX_CONCURRENT_RUNS: usize = 8;

/// `run` within `RUN_TIME_LIMIT`; past it, the error says how long it may take.
pub(crate) async fn within_time_limit<T>(
    what: &str,
    run: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    tokio::time::timeout(RUN_TIME_LIMIT, run)
        .await
        .map_err(|_| {
            format!(
                "{what} took longer than {} minutes",
                RUN_TIME_LIMIT.as_secs() / 60
            )
        })
}

/// The wall clock, in Unix milliseconds.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        codex_inbox::now_millis()
    }
}

/// Runs the data folder's due jobs. Clones share it.
#[derive(Clone)]
pub struct Scheduler {
    inner: Arc<Inner>,
}

struct Inner {
    store: JobStore,
    clock: Arc<dyn Clock>,
    checks: Arc<dyn CheckResolver>,
    tasks: Option<Arc<dyn TaskStarter>>,
    inbox: Inbox,
}

impl Scheduler {
    /// A scheduler with no way to start tasks: their runs fail and say so.
    pub fn new(
        store: JobStore,
        clock: Arc<dyn Clock>,
        checks: Arc<dyn CheckResolver>,
        inbox: Inbox,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                clock,
                checks,
                tasks: None,
                inbox,
            }),
        }
    }

    /// A scheduler whose tasks `tasks` starts.
    pub fn with_tasks(
        store: JobStore,
        clock: Arc<dyn Clock>,
        checks: Arc<dyn CheckResolver>,
        tasks: Arc<dyn TaskStarter>,
        inbox: Inbox,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                clock,
                checks,
                tasks: Some(tasks),
                inbox,
            }),
        }
    }

    pub fn list(&self) -> std::io::Result<Vec<Job>> {
        self.inner.store.list()
    }

    /// Runs every enabled job whose next run has come by the wall clock, side by side, and waits
    /// for them; the time of the next run or returning item still to come, if any.
    pub async fn tick(&self) -> Option<i64> {
        let mut runs = JoinSet::new();
        for id in self.due_jobs() {
            if runs.len() >= MAX_CONCURRENT_RUNS {
                runs.join_next().await;
            }
            let scheduler = self.clone();
            runs.spawn(async move { scheduler.run(&id).await });
        }
        while runs.join_next().await.is_some() {}
        self.next_due()
    }

    /// Finds due jobs and tells of any interrupted runs recovered on the first look. While
    /// everything is paused there are none: no job is looked at, and what fell due stays due.
    fn due_jobs(&self) -> Vec<String> {
        if self.paused() {
            return Vec::new();
        }
        let inbox = &self.inner.inbox;
        // A reminder's run is its item: once that is in the inbox, the run went well.
        let reminded = |job: &Job| {
            matches!(job.payload, Payload::Reminder { .. }) && own_item_raised(inbox, job)
        };
        let due = match self.inner.store.due(self.inner.clock.now_ms(), reminded) {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!("could not read schedules: {error}");
                return Vec::new();
            }
        };
        for job in &due.cut_off {
            tell_cut_off(&self.inner.inbox, job);
        }
        due.ids
    }

    /// Starts a run of each job due by the wall clock, while fewer than `MAX_CONCURRENT_RUNS` go
    /// in `runs`; the rest stay due.
    fn start_due(&self, runs: &mut JoinSet<()>) {
        for id in self.due_jobs() {
            if runs.len() >= MAX_CONCURRENT_RUNS {
                break;
            }
            let scheduler = self.clone();
            runs.spawn(async move { scheduler.run(&id).await });
        }
    }

    /// Whether everything is paused in the data folder the schedules are kept in.
    fn paused(&self) -> bool {
        self.inner
            .store
            .folder()
            .parent()
            .is_some_and(|data_folder| pause::check_paused(data_folder, "the scheduler"))
    }

    /// The next time something is due: a run, or a snoozed item's return. The items whose snooze
    /// has ended come back first, unless everything is paused, as a due reminder then waits too.
    fn next_due(&self) -> Option<i64> {
        let returning = if self.paused() {
            None
        } else {
            self.inner
                .inbox
                .return_snoozed(self.inner.clock.now_ms())
                .unwrap_or_else(|error| {
                    tracing::warn!("could not bring back snoozed items: {error}");
                    None
                })
        };
        self.next_run().into_iter().chain(returning).min()
    }

    /// The next run of any enabled job that is not running now.
    fn next_run(&self) -> Option<i64> {
        match self.inner.store.list() {
            Ok(jobs) => jobs
                .iter()
                .filter(|job| job.enabled && !job.running)
                .filter_map(|job| job.state.next_run_at_ms)
                .min(),
            Err(error) => {
                tracing::warn!("could not read schedules: {error}");
                None
            }
        }
    }

    /// Runs one job if it is still due when it starts. Its next run is saved before the run
    /// starts, so a run JT stops in the middle of never runs the same time again; what the run
    /// did goes onto the job as stored when it ends.
    async fn run(&self, id: &str) {
        // A pause can arrive after the due scan queued this run but before it starts.
        if self.paused() {
            return;
        }
        let (started, occurrence) = match self.inner.store.start_run(id, self.inner.clock.now_ms())
        {
            Ok(Some(started)) => started,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!("could not save schedule {id}: {error}");
                return;
            }
        };
        let inbox = &self.inner.inbox;
        // A run dropped before it ends, as when the scheduler stops, is recorded as cut off.
        let mut cut_off = CutOff {
            store: &self.inner.store,
            inbox,
            started: Some(&started),
        };
        let ended = match &started.payload {
            Payload::Check { check } => {
                let run = check_run::run(
                    self.inner.checks.as_ref(),
                    check,
                    started.state.check_state.as_ref(),
                )
                .await;
                cut_off.disarm();
                self.inner.store.end_run(&started, |job, edited| {
                    run.record(
                        job,
                        occurrence.due_at_ms,
                        self.inner.clock.now_ms(),
                        edited,
                        inbox,
                    )
                })
            }
            Payload::Reminder { text } => {
                cut_off.disarm();
                self.inner.store.end_run(&started, |job, _| {
                    reminder_run::record(job, text, occurrence, inbox)
                })
            }
            Payload::Task { task } => {
                let starter = self.inner.tasks.as_deref().map(|starter| HeldByPause {
                    starter,
                    held: AtomicBool::new(false),
                });
                let run = task_run::run(
                    starter.as_ref().map(|starter| starter as &dyn TaskStarter),
                    &started,
                    task,
                    occurrence,
                )
                .await;
                cut_off.disarm();
                // A start refused because everything was paused meanwhile never ran: its time
                // stays due for after the resume.
                if starter.is_some_and(|starter| starter.held.load(Ordering::Relaxed)) {
                    self.inner.store.give_back(&started, occurrence)
                } else {
                    self.inner
                        .store
                        .end_run(&started, |job, _| run.record(job, occurrence, inbox))
                }
            }
        };
        if let Err(error) = ended {
            tracing::warn!("could not save schedule {id}: {error}");
        }
    }

    /// Ticks until dropped: at the next run, at most `MAX_TIMER_DELAY` apart so a jump of the
    /// wall clock is seen within a minute, `MIN_REFIRE_GAP` after a tick that left a job
    /// already due, at once when the jobs change or an item is snoozed, and when a run ends. Runs go on beside the
    /// timer, so a slow one holds back no other job; dropping the timer stops them.
    pub fn spawn(self) -> AbortOnDropHandle<()> {
        let mut changes = self.inner.store.subscribe();
        let mut snoozes = self.inner.inbox.snooze_changes();
        AbortOnDropHandle::new(tokio::spawn(async move {
            let mut runs = JoinSet::new();
            loop {
                self.start_due(&mut runs);
                // While everything is paused, the timer looks again at its usual longest wait.
                let delay = if self.paused() {
                    MAX_TIMER_DELAY
                } else {
                    timer_delay(self.next_due(), self.inner.clock.now_ms())
                };
                tokio::select! {
                    changed = tokio::time::timeout(delay, changes.changed()) => {
                        if matches!(changed, Ok(Err(_))) {
                            // No one can change the jobs any more: the delay, or a run's end,
                            // decides.
                            tokio::select! {
                                () = tokio::time::sleep(delay) => {}
                                Some(_) = runs.join_next() => {}
                            }
                        }
                    }
                    Ok(()) = snoozes.changed() => {}
                    Some(_) = runs.join_next() => {}
                }
            }
        }))
    }
}

/// The host's task starter, noting a start it refused while everything was paused.
struct HeldByPause<'a> {
    starter: &'a dyn TaskStarter,
    held: AtomicBool,
}

impl TaskStarter for HeldByPause<'_> {
    fn start<'a>(
        &'a self,
        job: &'a Job,
        task: &'a serde_json::Value,
        occurrence: Occurrence,
    ) -> futures::future::BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let started = self.starter.start(job, task, occurrence).await;
            if started.as_ref().is_err_and(|error| error == PAUSED_REFUSAL) {
                self.held.store(true, Ordering::Relaxed);
            }
            started
        })
    }
}

/// A run under way: recorded as cut off if it is dropped before it ends.
struct CutOff<'a> {
    store: &'a JobStore,
    inbox: &'a Inbox,
    started: Option<&'a Job>,
}

impl CutOff<'_> {
    /// The run ended and is recorded the usual way.
    fn disarm(&mut self) {
        self.started = None;
    }
}

impl Drop for CutOff<'_> {
    fn drop(&mut self) {
        if let Some(started) = self.started.take() {
            if let Err(error) = self.store.cut_off(started) {
                tracing::warn!("could not save schedule {}: {error}", started.id);
            }
            tell_cut_off(self.inbox, started);
        }
    }
}

/// Tells the user of a reminder or task whose run JT stopped in the middle of, as `job` was
/// then: one failed item for the time it was due, which says what it was for, unless the run's
/// own item for that time was raised before it stopped. A check's run stopped so raises
/// nothing: its next run checks again.
fn tell_cut_off(inbox: &Inbox, job: &Job) {
    let Some(due) = job.last_occurrence.map(|occurrence| occurrence.due_at_ms) else {
        return;
    };
    if own_item_raised(inbox, job) {
        return;
    }
    let when = zone::local_label(due, &zone::user_zone())
        .map(|label| format!(", due at {label}"))
        .unwrap_or_default();
    let (title, body) = match &job.payload {
        Payload::Reminder { text } => (
            text.clone(),
            format!("JT stopped before it could remind you of this{when}."),
        ),
        Payload::Task { .. } => (
            job.name.clone(),
            format!(
                "JT stopped while it was starting this scheduled task{when}, so it may not \
                 have started."
            ),
        ),
        Payload::Check { .. } => return,
    };
    let key = format!("{}:interrupted", occurrence_key(job, due));
    if let Err(error) = raise_item(inbox, job, key, ItemKind::Failed, title, body) {
        tracing::warn!(
            "could not tell of schedule {}'s cut-off run: {error}",
            job.id
        );
    }
}

/// Whether the news of `job`'s last run, for the time it was due, is in the inbox. When the inbox
/// cannot be read, it is taken as not.
fn own_item_raised(inbox: &Inbox, job: &Job) -> bool {
    let Some(due) = job.last_occurrence.map(|occurrence| occurrence.due_at_ms) else {
        return false;
    };
    match inbox.get(&codex_inbox::item_id(&occurrence_key(job, due))) {
        Ok(item) => item.is_some(),
        Err(error) => {
            tracing::warn!("could not read schedule {}'s news: {error}", job.id);
            false
        }
    }
}

/// Raises news of `job`'s run for the time it was `due`; the same time raises it once.
pub(crate) fn raise(
    inbox: &Inbox,
    job: &Job,
    due: i64,
    kind: ItemKind,
    body: String,
) -> std::io::Result<()> {
    raise_item(
        inbox,
        job,
        occurrence_key(job, due),
        kind,
        job.name.clone(),
        body,
    )
}

/// The key of the news of `job`'s run for the time it was `due`.
pub(crate) fn occurrence_key(job: &Job, due: i64) -> String {
    format!("schedule:{}:{due}", job.id)
}

/// Raises news of `job` under `key`: raising the same key again keeps the first item.
pub(crate) fn raise_item(
    inbox: &Inbox,
    job: &Job,
    key: String,
    kind: ItemKind,
    title: String,
    body: String,
) -> std::io::Result<()> {
    inbox
        .raise(NewItem {
            body,
            schedule_id: Some(job.id.clone()),
            ..NewItem::new(key, kind, title)
        })
        .map(|_| ())
}

/// How long the timer sleeps before the next tick.
fn timer_delay(next: Option<i64>, now: i64) -> Duration {
    let Some(next) = next else {
        return MAX_TIMER_DELAY;
    };
    let wait = u64::try_from(next.saturating_sub(now)).unwrap_or(0);
    if wait == 0 {
        MIN_REFIRE_GAP
    } else {
        Duration::from_millis(wait).min(MAX_TIMER_DELAY)
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "runs_tests.rs"]
mod runs_tests;
