//! The data folder's job book. Jobs stay one file each, read afresh every time, so a job another
//! process wrote is found. Every store opened for a folder in this process shares one book: its
//! lock serializes each change with the steps of the scheduler's runs, so neither overwrites the
//! other, and its signal tells listeners, the scheduler's timer among them, that the jobs changed.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;

use codex_inbox::RecordFolder;
use tokio::sync::watch;

use crate::job::Job;
use crate::job::JobEdit;
use crate::job::Occurrence;
use crate::job::RunStatus;
use crate::schedule::Schedule;
use crate::schedule::next_run_at;

/// The error a run is recorded with when JT stopped while it ran.
const INTERRUPTED: &str = "JT stopped while this ran";

/// A run that starts more than this long after it was due is late; within it, a busy timer is
/// still on time.
const LATE_AFTER_MS: i64 = 5 * 60 * 1000;

/// The jobs of one data folder (`<data folder>/schedules`). Clones, and every store opened for
/// the same folder in this process, share one book.
#[derive(Clone)]
pub struct JobStore {
    book: Arc<Book>,
}

struct Book {
    folder: PathBuf,
    jobs: RecordFolder<Job>,
    /// The lock every change and every step of a run takes.
    runs: Mutex<Runs>,
    changes: watch::Sender<()>,
}

/// The jobs to run now, and the runs JT stopped in the middle of, found the first time.
pub(crate) struct Due {
    pub(crate) ids: Vec<String>,
    /// Each as it was when JT stopped.
    pub(crate) cut_off: Vec<Job>,
}

/// What the book knows of the runs in this process.
#[derive(Default)]
struct Runs {
    /// The runs JT stopped in the middle of were recorded.
    recovered: bool,
    /// The jobs being run, and what was edited on each while it ran.
    running: HashMap<String, Edited>,
}

/// What was edited on a job while one of its runs went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Edited {
    /// What it runs.
    pub(crate) payload: bool,
    /// When it runs: its schedule, or a pause or resume.
    pub(crate) schedule: bool,
}

impl JobStore {
    /// The book of the jobs kept in `folder`.
    pub fn new(folder: PathBuf) -> Self {
        static BOOKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Book>>>> = OnceLock::new();
        let mut books = BOOKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let book = books.entry(folder).or_insert_with_key(|folder| {
            Arc::new(Book {
                folder: folder.clone(),
                jobs: RecordFolder::new(folder.clone(), ".job-"),
                runs: Mutex::default(),
                changes: watch::Sender::new(()),
            })
        });
        Self {
            book: Arc::clone(book),
        }
    }

    /// The folder the jobs are kept in (`<data folder>/schedules`).
    pub(crate) fn folder(&self) -> &Path {
        &self.book.folder
    }

    /// Saves the job whole, in place of any with its id.
    pub fn save(&self, job: &Job) -> io::Result<()> {
        self.locked(|_| {
            self.book.jobs.save(&job.id, job)?;
            self.changed();
            Ok(())
        })
    }

    /// Saves a new job; an error when a job already has its id.
    pub fn add(&self, job: &Job) -> io::Result<()> {
        self.locked(|_| {
            if !self.book.jobs.save_new(&job.id, job)? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("a schedule already has the id {}", job.id),
                ));
            }
            self.changed();
            Ok(())
        })
    }

    /// The job with the id; none when there is no such job.
    pub fn load(&self, id: &str) -> io::Result<Option<Job>> {
        self.book.jobs.load(id)
    }

    /// Every job, the soonest to run first; jobs that will not run come last.
    pub fn list(&self) -> io::Result<Vec<Job>> {
        let mut jobs = self.book.jobs.list()?;
        jobs.sort_by(|a, b| {
            let next = |job: &Job| job.state.next_run_at_ms.unwrap_or(i64::MAX);
            next(a).cmp(&next(b)).then_with(|| a.id.cmp(&b.id))
        });
        Ok(jobs)
    }

    /// Changes what the job is called, when it runs or what it runs, at `now_ms`. A changed
    /// schedule is a new decision: its next run is worked out again from now. A changed check
    /// starts without the old one's state. The job as it now is; none when there is no such job.
    pub fn update(&self, id: &str, edit: JobEdit, now_ms: i64) -> io::Result<Option<Job>> {
        let JobEdit {
            name,
            schedule,
            payload,
        } = edit;
        self.change(id, |job| {
            let mut renamed = false;
            if let Some(name) = name
                && name != job.name
            {
                job.name = name;
                renamed = true;
            }
            let mut edited = Edited::default();
            if let Some(payload) = payload
                && payload != job.payload
            {
                job.payload = payload;
                job.state.check_state = None;
                edited.payload = true;
            }
            if let Some(mut schedule) = schedule {
                // An interval given without its anchor keeps the old one when it is the same
                // interval given again; a new interval starts now.
                if let Schedule::Every {
                    every_ms,
                    anchor_ms,
                } = &mut schedule
                    && anchor_ms.is_none()
                {
                    let kept = match &job.schedule {
                        Schedule::Every {
                            every_ms: old_every_ms,
                            anchor_ms: old_anchor_ms,
                        } if *old_every_ms == *every_ms => *old_anchor_ms,
                        _ => None,
                    };
                    *anchor_ms = Some(kept.unwrap_or(now_ms.max(0)));
                }
                if schedule != job.schedule {
                    job.state.next_run_at_ms = next_run_at(&schedule, now_ms);
                    job.schedule = schedule;
                    edited.schedule = true;
                }
            }
            if !renamed && edited == Edited::default() {
                return None;
            }
            job.updated_at = now_ms;
            Some(edited)
        })
    }

    /// Pauses the job at `now_ms`. It keeps its next run, so resumed after that time it runs once,
    /// late.
    pub fn pause(&self, id: &str, now_ms: i64) -> io::Result<Option<Job>> {
        self.change(id, |job| {
            if !job.enabled {
                return None;
            }
            job.enabled = false;
            job.updated_at = now_ms;
            Some(Edited {
                schedule: true,
                ..Edited::default()
            })
        })
    }

    /// Resumes the job at `now_ms` and forgives its failures in a row. A next run that passed while
    /// it was paused stays due, so the job runs once, late; a job with none starts again from now.
    pub fn resume(&self, id: &str, now_ms: i64) -> io::Result<Option<Job>> {
        self.change(id, |job| {
            if job.enabled {
                return None;
            }
            job.enabled = true;
            job.state.consecutive_errors = 0;
            job.state.next_run_at_ms = job
                .state
                .next_run_at_ms
                .or_else(|| next_run_at(&job.schedule, now_ms));
            job.updated_at = now_ms;
            Some(Edited {
                schedule: true,
                ..Edited::default()
            })
        })
    }

    /// Brings the job's next run forward to `now_ms`, so the timer runs it at once. A paused job,
    /// one backing off after a failure, or one already due by then is left as it is. The job as
    /// it now is; none when there is no such job.
    pub fn run_soon(&self, id: &str, now_ms: i64) -> io::Result<Option<Job>> {
        self.change(id, |job| {
            if !job.enabled
                || job.state.consecutive_errors > 0
                || job.state.next_run_at_ms.is_some_and(|at| at <= now_ms)
            {
                return None;
            }
            job.state.next_run_at_ms = Some(now_ms);
            job.updated_at = now_ms;
            Some(Edited::default())
        })
    }

    /// Removes the job; false when there was none. A run of it under way is not written back.
    pub fn remove(&self, id: &str) -> io::Result<bool> {
        self.locked(|_| {
            // `load` checks the id, and answers none for a job that is not there.
            if self.book.jobs.load(id)?.is_none() {
                return Ok(false);
            }
            self.delete(id)?;
            self.changed();
            Ok(true)
        })
    }

    /// Tells of each change made through the store's operations; the scheduler's record of its
    /// own runs does not.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.book.changes.subscribe()
    }

    /// The jobs due by `now_ms`, the soonest first. The first look in this process records the
    /// runs JT stopped in the middle of as failed, and answers them as they were, unless a run had
    /// `done` all it does before JT stopped: that one is recorded as gone well. They are not run
    /// again: their next run was moved on when they started.
    pub(crate) fn due(&self, now_ms: i64, done: impl Fn(&Job) -> bool) -> io::Result<Due> {
        self.locked(|runs| {
            let mut cut_off = Vec::new();
            if !runs.recovered {
                for job in self.book.jobs.list()? {
                    if job.running {
                        let edited = Edited {
                            schedule: job.running_schedule_changed,
                            ..Edited::default()
                        };
                        if done(&job) {
                            self.record_end(job, None, edited)?;
                            continue;
                        }
                        cut_off.push(job.clone());
                        self.record_end(job, Some(INTERRUPTED.to_string()), edited)?;
                    }
                }
                runs.recovered = true;
            }
            Ok(Due {
                ids: self
                    .list()?
                    .into_iter()
                    .filter(|job| !runs.running.contains_key(&job.id) && is_due(job, now_ms))
                    .map(|job| job.id)
                    .collect(),
                cut_off,
            })
        })
    }

    /// Starts a run of the job when it is still due by `now_ms` and no run of it is under way in
    /// this process. Its next run is moved on from now, once however many times were missed, and
    /// the time it was due is marked as running; both are saved before the run starts. The job as
    /// started, and the time it runs for.
    pub(crate) fn start_run(&self, id: &str, now_ms: i64) -> io::Result<Option<(Job, Occurrence)>> {
        self.locked(|runs| {
            if runs.running.contains_key(id) {
                return Ok(None);
            }
            let Some(mut job) = self.book.jobs.load(id)? else {
                return Ok(None);
            };
            let due = match job.state.next_run_at_ms {
                Some(due) if is_due(&job, now_ms) => due,
                _ => return Ok(None),
            };
            let occurrence = Occurrence {
                due_at_ms: due,
                late: now_ms.saturating_sub(due) > LATE_AFTER_MS,
            };
            job.state.next_run_at_ms = next_run_at(&job.schedule, now_ms);
            job.state.last_run_at_ms = Some(now_ms);
            job.last_occurrence = Some(occurrence);
            job.running = true;
            job.running_schedule_changed = false;
            job.updated_at = now_ms;
            self.book.jobs.save(&job.id, &job)?;
            runs.running.insert(job.id.clone(), Edited::default());
            Ok(Some((job, occurrence)))
        })
    }

    /// Ends the run of `started`, the job as its run started. `record` puts the run's own result
    /// on the job as stored now, told what was edited meanwhile, and answers the run's error; it
    /// runs under the book's lock, so it must not use the store. A pause or an edit made meanwhile
    /// stays. A job removed meanwhile is not written back, and `record` is not called.
    pub(crate) fn end_run(
        &self,
        started: &Job,
        record: impl FnOnce(&mut Job, Edited) -> Option<String>,
    ) -> io::Result<()> {
        self.locked(|runs| {
            let marked = runs.running.remove(&started.id).unwrap_or_default();
            let Some(mut job) = self.book.jobs.load(&started.id)? else {
                return Ok(());
            };
            let edited = Edited {
                payload: marked.payload || job.payload != started.payload,
                schedule: marked.schedule
                    || job.running_schedule_changed
                    || job.enabled != started.enabled
                    || job.schedule != started.schedule,
            };
            job.state.last_run_at_ms = started.state.last_run_at_ms;
            job.last_occurrence = started.last_occurrence;
            let error = record(&mut job, edited);
            self.record_end(job, error, edited)
        })
    }

    /// Gives back the run of `started`, due at `occurrence`, that never ran, as when everything
    /// was paused before its task could start: no outcome is recorded, and the time it was due
    /// stays due, unless an edit meanwhile moved the job's next run. A job removed meanwhile
    /// stays removed.
    pub(crate) fn give_back(&self, started: &Job, occurrence: Occurrence) -> io::Result<()> {
        self.locked(|runs| {
            runs.running.remove(&started.id);
            let Some(mut job) = self.book.jobs.load(&started.id)? else {
                return Ok(());
            };
            job.running = false;
            job.running_schedule_changed = false;
            if job.state.next_run_at_ms == started.state.next_run_at_ms {
                job.state.next_run_at_ms = Some(occurrence.due_at_ms);
            }
            self.book.jobs.save(&job.id, &job)?;
            self.changed();
            Ok(())
        })
    }

    /// Ends the run of `started`, which stopped before it could end, as one JT stopped would be
    /// found after a restart.
    pub(crate) fn cut_off(&self, started: &Job) -> io::Result<()> {
        self.end_run(started, |_, _| Some(INTERRUPTED.to_string()))
    }

    /// Records how a run ended on its job. A one-shot is then done: removed when its run went
    /// well, kept paused with its error when it failed. One whose schedule was edited while it ran
    /// follows the edit instead.
    fn record_end(&self, mut job: Job, error: Option<String>, edited: Edited) -> io::Result<()> {
        job.running = false;
        job.running_schedule_changed = false;
        let failed = error.is_some();
        match error {
            None => {
                job.state.last_status = Some(RunStatus::Ok);
                job.state.last_error = None;
                job.state.consecutive_errors = 0;
            }
            Some(error) => {
                job.state.last_status = Some(RunStatus::Error);
                job.state.last_error = Some(error);
                job.state.consecutive_errors = job.state.consecutive_errors.saturating_add(1);
            }
        }
        if matches!(job.schedule, Schedule::At { .. }) && !edited.schedule {
            if !failed {
                return self.delete(&job.id);
            }
            job.enabled = false;
        }
        self.book.jobs.save(&job.id, &job)
    }

    /// Changes one job under the lock. `edit` changes it and says what it edited, or none when it
    /// changed nothing; a changed job is saved, a run of it under way is told, and listeners hear.
    fn change(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Job) -> Option<Edited>,
    ) -> io::Result<Option<Job>> {
        self.locked(|runs| {
            let Some(mut job) = self.book.jobs.load(id)? else {
                return Ok(None);
            };
            if let Some(edited) = edit(&mut job) {
                job.running_schedule_changed |= job.running && edited.schedule;
                self.book.jobs.save(&job.id, &job)?;
                if let Some(marked) = runs.running.get_mut(id) {
                    marked.payload |= edited.payload;
                    marked.schedule |= edited.schedule;
                }
                self.changed();
            }
            Ok(Some(job))
        })
    }

    /// Runs `f` holding the book's lock, so no change or step of a run interleaves with it.
    fn locked<T>(&self, f: impl FnOnce(&mut Runs) -> T) -> T {
        let mut runs = self
            .book
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f(&mut runs)
    }

    /// Deletes the file of a job `load` found.
    fn delete(&self, id: &str) -> io::Result<()> {
        match std::fs::remove_file(self.book.folder.join(format!("{id}.json"))) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn changed(&self) {
        self.book.changes.send_replace(());
    }
}

/// Whether the job is to run by `now_ms`.
fn is_due(job: &Job, now_ms: i64) -> bool {
    job.enabled && job.state.next_run_at_ms.is_some_and(|at| at <= now_ms)
}

#[cfg(test)]
#[path = "book_tests.rs"]
mod tests;
