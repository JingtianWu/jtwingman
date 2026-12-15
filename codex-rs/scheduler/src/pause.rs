//! Pausing everything: one switch, kept as the file `paused` in the data folder, that holds the
//! background work JT would start until the user resumes. It is read from the file every time it
//! is checked, so it holds across restarts and for every process on the folder. A file that
//! cannot be read, or holds nothing JT can read, still pauses: the switch fails safe.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;

use serde::Deserialize;
use serde::Serialize;
use tokio::sync::watch;

/// The switch's file in the data folder.
pub const PAUSE_FILE: &str = "paused";

/// What the switch's file says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseState {
    /// Why everything was paused, if a reason was given.
    #[serde(default)]
    pub reason: Option<String>,
    /// When everything was paused, in Unix milliseconds.
    #[serde(default)]
    pub paused_at: Option<i64>,
    /// The background work the switch paused, which resuming everything resumes.
    #[serde(default)]
    pub paused_work: Vec<String>,
}

/// The switch's file in `data_folder`.
pub fn pause_path(data_folder: &Path) -> PathBuf {
    data_folder.join(PAUSE_FILE)
}

/// Whether everything is paused in `data_folder`; true when the file's presence cannot be told.
pub fn is_paused(data_folder: &Path) -> bool {
    pause_path(data_folder).try_exists().unwrap_or(true)
}

/// What the switch says, or none when everything runs. A paused folder whose file cannot be read
/// answers a state with nothing in it.
pub fn pause_state(data_folder: &Path) -> Option<PauseState> {
    if !is_paused(data_folder) {
        return None;
    }
    Some(
        std::fs::read(pause_path(data_folder))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default(),
    )
}

/// Pauses everything in `data_folder` at `now_ms`, for `reason`. Pausing what is already paused
/// keeps the pause as it is. When the file cannot be written whole, an empty one still pauses.
/// What the switch says now.
pub fn pause(data_folder: &Path, reason: Option<&str>, now_ms: i64) -> io::Result<PauseState> {
    if let Some(state) = pause_state(data_folder) {
        return Ok(state);
    }
    let state = PauseState {
        reason: reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_string),
        paused_at: Some(now_ms),
        paused_work: Vec::new(),
    };
    let paused = match write(data_folder, &state) {
        Ok(()) => Ok(state),
        Err(error) => {
            // Best effort, as an empty file still pauses.
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(pause_path(data_folder))
                .map(|_| PauseState::default())
                .map_err(|_| error)
        }
    };
    changed(data_folder);
    paused
}

/// Keeps `work`, the background work the switch paused, in the switch's file; nothing when
/// everything runs.
pub fn keep_paused_work(data_folder: &Path, work: Vec<String>) -> io::Result<()> {
    let Some(state) = pause_state(data_folder) else {
        return Ok(());
    };
    write(
        data_folder,
        &PauseState {
            paused_work: work,
            ..state
        },
    )?;
    changed(data_folder);
    Ok(())
}

/// Resumes everything in `data_folder`; what the switch said, or none when nothing was paused.
pub fn resume(data_folder: &Path) -> io::Result<Option<PauseState>> {
    let Some(state) = pause_state(data_folder) else {
        return Ok(None);
    };
    let resumed = match std::fs::remove_file(pause_path(data_folder)) {
        Ok(()) => Ok(Some(state)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    changed(data_folder);
    resumed
}

/// Marks each change JT makes to the switch in `data_folder`, so this process can tell its
/// clients; the switch's file says what it is now.
pub fn pause_changes(data_folder: &Path) -> watch::Receiver<()> {
    signal(data_folder).subscribe()
}

fn changed(data_folder: &Path) {
    signal(data_folder).send_replace(());
}

fn signal(data_folder: &Path) -> watch::Sender<()> {
    static SIGNALS: OnceLock<Mutex<HashMap<PathBuf, watch::Sender<()>>>> = OnceLock::new();
    SIGNALS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(data_folder.to_path_buf())
        .or_insert_with(|| watch::channel(()).0)
        .clone()
}

/// Whether `component`'s work is held in `data_folder`, logged once per pause for each component
/// and said again after a resume.
pub fn check_paused(data_folder: &Path, component: &str) -> bool {
    static LOGGED: OnceLock<Mutex<HashSet<(PathBuf, String)>>> = OnceLock::new();
    let logged = LOGGED.get_or_init(Mutex::default);
    let key = (data_folder.to_path_buf(), component.to_string());
    if !is_paused(data_folder) {
        logged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        return false;
    }
    let first = logged
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key);
    if first {
        let reason = pause_state(data_folder)
            .and_then(|state| state.reason)
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        tracing::info!(
            "{component} holds its work: everything is paused{reason} until it is resumed ({})",
            pause_path(data_folder).display()
        );
    }
    true
}

/// Writes the switch's file whole: a reader sees the old file or the new one.
fn write(data_folder: &Path, state: &PauseState) -> io::Result<()> {
    std::fs::create_dir_all(data_folder)?;
    let path = pause_path(data_folder);
    let temporary = data_folder.join(format!(".{PAUSE_FILE}-{}", uuid::Uuid::now_v7().simple()));
    let mut body = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    body.push(b'\n');
    std::fs::write(&temporary, body)?;
    std::fs::rename(&temporary, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

#[cfg(test)]
#[path = "pause_tests.rs"]
mod tests;
