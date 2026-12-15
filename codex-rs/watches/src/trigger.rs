//! Folder watches checked soon after their folder changes, not only when their interval comes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_file_watcher::FileWatcher;
use codex_file_watcher::ThrottledWatchReceiver;
use codex_file_watcher::WatchPath;
use codex_file_watcher::WatchRegistration;
use codex_scheduler::Clock;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use serde::Deserialize;
use tokio::task::JoinHandle;

use crate::Watch;

/// The shortest time between two checks a folder's changes start; changes in between are
/// gathered into the second.
#[cfg(not(test))]
const BATCH: Duration = Duration::from_secs(30);
#[cfg(test)]
const BATCH: Duration = Duration::from_millis(500);

/// How often the folders to watch are read from the job book even when it does not change.
#[cfg(not(test))]
const REREAD: Duration = Duration::from_secs(60);
#[cfg(test)]
const REREAD: Duration = Duration::from_millis(200);

/// Watches the folders of the book's enabled new-files watches and has each watch's check run
/// soon after its folder changes: at once for the first change, then at most once per 30 s with
/// the changes in between gathered into one check. The watches' intervals still run their checks
/// when no change is seen, as after a restart or while the Mac slept. Stops when dropped.
pub struct FolderTrigger {
    task: JoinHandle<()>,
}

impl FolderTrigger {
    pub fn start(store: JobStore, clock: Arc<dyn Clock>, watcher: Arc<FileWatcher>) -> Self {
        let (subscriber, receiver) = watcher.add_subscriber();
        let mut events = ThrottledWatchReceiver::new(receiver, BATCH);
        let mut book_changes = store.subscribe();
        let task = tokio::spawn(async move {
            let mut book_open = true;
            let mut reread = tokio::time::interval(REREAD);
            let mut _registration = WatchRegistration::default();
            loop {
                let folders = folder_watches(&store);
                // The new registration is made before the old one goes, so a folder still
                // watched is never let go in between.
                _registration = subscriber.register_paths(
                    folders
                        .keys()
                        .map(|folder| WatchPath {
                            path: folder.clone(),
                            recursive: false,
                        })
                        .collect(),
                );
                tokio::select! {
                    _ = reread.tick() => {}
                    changed = book_changes.changed(), if book_open => {
                        book_open = changed.is_ok();
                    }
                    event = events.recv() => {
                        let Some(event) = event else {
                            return;
                        };
                        // The change's time is when it arrives, before the book is read.
                        let now = clock.now_ms();
                        // Read again, so a watch paused or removed since is not run.
                        let folders = folder_watches(&store);
                        let changed = event.paths.iter().flat_map(|path| {
                            [Some(path.as_path()), path.parent()].into_iter().flatten()
                        });
                        let mut ids: Vec<&String> = changed
                            .filter_map(|folder| folders.get(folder))
                            .flatten()
                            .collect();
                        ids.sort();
                        ids.dedup();
                        for id in ids {
                            // A watch that cannot be brought forward still runs at its interval.
                            let _ = store.run_soon(id, now);
                        }
                    }
                }
            }
        });
        Self { task }
    }
}

impl Drop for FolderTrigger {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The folders of the book's enabled new-files watches, with the ids of the watches on each;
/// none while the book cannot be read (the scheduler's tick reports that), until the next read.
fn folder_watches(store: &JobStore) -> BTreeMap<PathBuf, Vec<String>> {
    let mut folders: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let jobs = store.list().unwrap_or_default();
    for job in jobs.into_iter().filter(|job| job.enabled) {
        #[allow(
            irrefutable_let_patterns,
            reason = "jobs run more than checks once reminders and tasks come"
        )]
        let Payload::Check { check } = &job.payload else {
            continue;
        };
        if let Ok(Watch::NewFiles { folder }) = Watch::deserialize(check)
            && folder.is_absolute()
        {
            folders.entry(folder).or_default().push(job.id);
        }
    }
    folders
}

#[cfg(test)]
#[path = "trigger_tests.rs"]
mod tests;
