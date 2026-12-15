//! The data folder's schedules: one scheduler per process, ticking from start-up whether or
//! not a conversation is open, and listed for clients.

use std::sync::Arc;

use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ScheduleListParams;
use codex_app_server_protocol::ScheduleListResponse;
use codex_app_server_protocol::ScheduleRunStatus;
use codex_app_server_protocol::ScheduleTiming;
use codex_app_server_protocol::ScheduledJob;
use codex_app_server_protocol::ScheduledJobKind;
use codex_core::ScheduledRun;
use codex_core::ScheduledTask;
use codex_core::ThreadManager;
use codex_core::config::Config;
use codex_file_watcher::FileWatcher;
use codex_inbox::Inbox;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Occurrence;
use codex_scheduler::Payload;
use codex_scheduler::RunStatus;
use codex_scheduler::Schedule;
use codex_scheduler::Scheduler;
use codex_scheduler::SystemClock;
use codex_scheduler::TaskStarter;
use codex_watches::FolderTrigger;
use codex_watches::WatchChecks;
use futures::future::BoxFuture;
use serde_json::Value;
use tokio_util::task::AbortOnDropHandle;

use crate::error_code::internal_error;
use crate::error_code::invalid_request;

/// A page when the client names no size.
const DEFAULT_PAGE: usize = 50;

pub(crate) struct Schedules {
    scheduler: Scheduler,
    _timer: AbortOnDropHandle<()>,
    /// Runs folder watches soon after their folders change.
    _folders: FolderTrigger,
}

impl Schedules {
    /// The data folder's scheduler, its timer running; firings go to `inbox`, and scheduled
    /// tasks start as background work of `threads`' process.
    pub(crate) fn new(config: &Config, inbox: Inbox, threads: Arc<ThreadManager>) -> Self {
        let store = JobStore::new(config.codex_home.as_path().join("schedules"));
        let tasks = DelegationStarter {
            threads,
            config: config.clone(),
        };
        let scheduler = Scheduler::with_tasks(
            store,
            Arc::new(SystemClock),
            Arc::new(WatchChecks),
            Arc::new(tasks),
            inbox,
        );
        let timer = scheduler.clone().spawn();
        let folders = FolderTrigger::start(
            JobStore::new(config.codex_home.as_path().join("schedules")),
            Arc::new(SystemClock),
            Arc::new(FileWatcher::new().unwrap_or_else(|error| {
                tracing::warn!("folder watches run only at their intervals: {error}");
                FileWatcher::noop()
            })),
        );
        Self {
            scheduler,
            _timer: timer,
            _folders: folders,
        }
    }

    pub(crate) fn list(
        &self,
        params: ScheduleListParams,
    ) -> Result<ScheduleListResponse, JSONRPCErrorError> {
        list(&self.scheduler, params)
    }
}

/// Starts scheduled tasks as delegations, with no conversation's turn needed.
struct DelegationStarter {
    threads: Arc<ThreadManager>,
    config: Config,
}

impl TaskStarter for DelegationStarter {
    fn start<'a>(
        &'a self,
        job: &'a Job,
        task: &'a Value,
        occurrence: Occurrence,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let task: ScheduledTask = serde_json::from_value(task.clone())
                .map_err(|error| format!("the saved task cannot be read: {error}"))?;
            let run = ScheduledRun {
                schedule_id: job.id.clone(),
                name: job.name.clone(),
                // In the user's zone; in UTC when JT cannot read it.
                due_at: codex_scheduler::local_label(
                    occurrence.due_at_ms,
                    &codex_scheduler::user_zone(),
                )
                .or_else(|| codex_scheduler::local_label(occurrence.due_at_ms, "UTC"))
                .unwrap_or_default(),
                late: occurrence.late,
            };
            // A goal's run is judged once it ends.
            task.start(&self.threads, &self.config, &run)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

fn scheduled_job(job: &Job) -> ScheduledJob {
    ScheduledJob {
        id: job.id.clone(),
        name: job.name.clone(),
        enabled: job.enabled,
        kind: match job.payload {
            Payload::Check { .. } => ScheduledJobKind::Watch,
            Payload::Reminder { .. } => ScheduledJobKind::Reminder,
            Payload::Task { .. } => ScheduledJobKind::Task,
        },
        timing: match &job.schedule {
            Schedule::At { at_ms } => ScheduleTiming::At { at: at_ms / 1000 },
            Schedule::Every { every_ms, .. } => ScheduleTiming::Every {
                every_seconds: every_ms / 1000,
            },
            Schedule::Cron { expr, tz } => ScheduleTiming::Cron {
                expr: expr.clone(),
                tz: tz.clone(),
            },
        },
        next_run_at: job.state.next_run_at_ms.map(|at| at / 1000),
        last_run_at: job.state.last_run_at_ms.map(|at| at / 1000),
        last_status: job.state.last_status.map(|status| match status {
            RunStatus::Ok => ScheduleRunStatus::Ok,
            RunStatus::Error => ScheduleRunStatus::Error,
        }),
        last_error: job.state.last_error.clone(),
        created_at: job.created_at / 1000,
        updated_at: job.updated_at / 1000,
    }
}

/// Where a job stands in the list: by its next run, a job that will not run after all others.
fn position(job: &Job) -> i64 {
    job.state.next_run_at_ms.unwrap_or(i64::MAX)
}

fn list(
    scheduler: &Scheduler,
    params: ScheduleListParams,
) -> Result<ScheduleListResponse, JSONRPCErrorError> {
    let ScheduleListParams { cursor, limit } = params;
    let jobs = scheduler
        .list()
        .map_err(|error| internal_error(format!("failed to read schedules: {error}")))?;
    let anchor = cursor
        .as_deref()
        .map(|cursor| {
            let (position, id) = cursor
                .split_once('|')
                .filter(|(_, id)| !id.is_empty())
                .ok_or_else(|| invalid_request(format!("invalid cursor: {cursor}")))?;
            let position = position
                .parse::<i64>()
                .map_err(|_| invalid_request(format!("invalid cursor: {cursor}")))?;
            Ok((position, id))
        })
        .transpose()?;
    // The scheduler lists the soonest to run first, ties by id; a page continues after the last
    // row's values, so a job that ran between pages is not skipped.
    let jobs: Vec<Job> = jobs
        .into_iter()
        .filter(|job| anchor.is_none_or(|anchor| (position(job), job.id.as_str()) > anchor))
        .collect();
    let page = limit.map_or(DEFAULT_PAGE, |limit| limit.max(1) as usize);
    let end = page.min(jobs.len());
    Ok(ScheduleListResponse {
        data: jobs[..end].iter().map(scheduled_job).collect(),
        next_cursor: (end < jobs.len()).then(|| {
            let last = &jobs[end - 1];
            format!("{}|{}", position(last), last.id)
        }),
    })
}

#[cfg(test)]
#[path = "schedules_tests.rs"]
mod tests;
