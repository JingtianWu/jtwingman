//! A scheduled task's run: the host starts the stored task as background work, whose report then
//! travels like any other; a task that cannot start is news of its own.

use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use futures::future::BoxFuture;
use serde_json::Value;

use crate::job::Job;
use crate::job::Occurrence;

/// What a task's run fails with while JT has no way to start tasks.
const NOT_CONNECTED: &str = "scheduled tasks are not connected";

/// Starts scheduled tasks as background work. The host supplies it to the scheduler
/// (`crate::Scheduler::with_tasks`), and the scheduler calls it once for each run of a task.
pub trait TaskStarter: Send + Sync {
    /// Starts `task`, the job's stored task, for the run due at `occurrence`; the id of the
    /// background work it started (for a goal, of its earlier run still under way, when one is),
    /// or why it could not start.
    fn start<'a>(
        &'a self,
        job: &'a Job,
        task: &'a Value,
        occurrence: Occurrence,
    ) -> BoxFuture<'a, Result<String, String>>;
}

/// How starting one run of a task went, until it is recorded.
pub(crate) struct TaskRun(Result<String, String>);

/// Starts `task` with `starter`; without one, the run fails and says so.
pub(crate) async fn run(
    starter: Option<&dyn TaskStarter>,
    job: &Job,
    task: &Value,
    occurrence: Occurrence,
) -> TaskRun {
    TaskRun(match starter {
        Some(starter) => {
            crate::within_time_limit("starting the task", starter.start(job, task, occurrence))
                .await
                .and_then(|started| started)
        }
        None => Err(NOT_CONNECTED.to_string()),
    })
}

impl TaskRun {
    /// Records the run on `job`, the job as stored when it ends. A task that could not start
    /// raises one failed item, once for the time it was due, and the run's error is answered.
    pub(crate) fn record(self, job: &Job, occurrence: Occurrence, inbox: &Inbox) -> Option<String> {
        let error = match self.0 {
            Ok(started) => {
                tracing::info!("schedule {} started background work {started}", job.id);
                return None;
            }
            Err(error) => error,
        };
        let raised = crate::raise_item(
            inbox,
            job,
            format!(
                "{}:failed",
                crate::occurrence_key(job, occurrence.due_at_ms)
            ),
            ItemKind::Failed,
            job.name.clone(),
            format!("The scheduled task could not start: {error}"),
        );
        Some(match raised {
            Ok(()) => error,
            Err(raise_error) => format!("{error}; and could not keep the news: {raise_error}"),
        })
    }
}
