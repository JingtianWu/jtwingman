//! What a delegation's executor reported doing, in JT's own form: the executor's plan, and each
//! action with its outcome. One private file per delegation beside its record, only ever
//! appended to, one JSON line per report; the task's journal is its lines read in order.

use std::io::Read as _;
use std::io::Seek as _;
use std::io::SeekFrom;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use crate::now_millis;
use crate::records::create_private_folder;
use crate::records::file_for;
use crate::records::set_private;

const EXTENSION: &str = "jsonl";

/// Where a plan step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    Pending,
    Running,
    Done,
}

/// One step of the executor's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub text: String,
    pub state: StepState,
}

/// How an action came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionOutcome {
    /// Under way.
    Running,
    Succeeded,
    Failed,
    /// Its turn, or JT, ended before the executor reported how it came out: it may or may not
    /// have happened.
    Unknown,
}

impl ActionOutcome {
    fn is_final(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

/// An action the executor took, as its reports describe it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// The executor's id for it.
    pub id: String,
    pub title: Option<String>,
    /// The executor's kind of action, such as `read`, `edit` or `execute`.
    pub kind: Option<String>,
    /// Unix milliseconds.
    pub started_at: i64,
    /// When it succeeded or failed.
    pub ended_at: Option<i64>,
    pub outcome: ActionOutcome,
    /// The run that reported this action, determined by journal order rather than wall time.
    #[serde(default = "crate::records::first_attempt")]
    pub attempt: u32,
}

/// A change to the work that someone asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlAction {
    Pause,
    Resume,
    Stop,
    Retry,
    /// The work was changed or continued with new words.
    Steer,
    /// The user took control of what the work acts on.
    Take,
    /// The user handed control back to the agent.
    Release,
}

/// Who asked for a change to the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlBy {
    /// The user, in the HUD.
    User,
    /// JT itself, as the model decided.
    Jt,
}

/// A change to the work, who asked for it and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlEvent {
    /// Unix milliseconds.
    pub at: i64,
    pub action: ControlAction,
    pub by: ControlBy,
}

/// A delegation's plan and actions, oldest action first, and the changes asked of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskJournal {
    pub plan: Vec<PlanStep>,
    pub actions: Vec<Action>,
    /// Oldest first.
    #[serde(default)]
    pub controls: Vec<ControlEvent>,
}

/// One line of the journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "camelCase")]
pub(crate) enum JournalEntry {
    /// The executor's plan, which replaces the one before.
    Plan { at: i64, steps: Vec<PlanStep> },
    /// What the executor reported of one action: its first report, or what changed.
    Action {
        at: i64,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<ActionOutcome>,
    },
    /// The turn ended, or JT found it ended: an action still under way has an unknown outcome.
    TurnEnded { at: i64 },
    /// Someone changed the work.
    Control {
        at: i64,
        action: ControlAction,
        by: ControlBy,
    },
}

impl TaskJournal {
    fn apply(&mut self, entry: JournalEntry) {
        match entry {
            JournalEntry::Plan { steps, .. } => self.plan = steps,
            JournalEntry::Action {
                at,
                id,
                title,
                kind,
                outcome,
            } => {
                // An id the executor uses again in a later run names a new action.
                let retries = self
                    .controls
                    .iter()
                    .filter(|control| control.action == ControlAction::Retry)
                    .count();
                let attempt =
                    u32::try_from(retries).map_or(u32::MAX, |retries| retries.saturating_add(1));
                let Some(action) = self
                    .actions
                    .iter_mut()
                    .find(|action| action.id == id && action.attempt == attempt)
                else {
                    let outcome = outcome.unwrap_or(ActionOutcome::Running);
                    self.actions.push(Action {
                        id,
                        title,
                        kind,
                        started_at: at,
                        ended_at: outcome.is_final().then_some(at),
                        outcome,
                        attempt,
                    });
                    return;
                };
                if title.is_some() {
                    action.title = title;
                }
                if kind.is_some() {
                    action.kind = kind;
                }
                // A late report that the action is under way never undoes an outcome already
                // known, such as one JT recorded itself.
                if let Some(outcome) = outcome
                    && (outcome != ActionOutcome::Running
                        || action.outcome == ActionOutcome::Running)
                {
                    action.outcome = outcome;
                    action.ended_at = outcome.is_final().then_some(at);
                }
            }
            JournalEntry::TurnEnded { .. } => self.settle(),
            JournalEntry::Control { at, action, by } => {
                // The earlier run is over: its actions under way never reported their outcome.
                if action == ControlAction::Retry {
                    self.settle();
                }
                self.controls.push(ControlEvent { at, action, by });
            }
        }
    }

    /// Which run of the work `action` belongs to.
    pub fn attempt_of(&self, action: &Action) -> u32 {
        action.attempt
    }

    /// No action is under way any more: those still running read unknown.
    fn settle(&mut self) {
        for action in &mut self.actions {
            if action.outcome == ActionOutcome::Running {
                action.outcome = ActionOutcome::Unknown;
            }
        }
    }
}

/// The delegations' journals, beside their records.
#[derive(Debug, Clone)]
pub(crate) struct JournalStore {
    folder: PathBuf,
}

impl JournalStore {
    pub(crate) fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
        }
    }

    fn path(&self, id: &str) -> std::io::Result<PathBuf> {
        file_for(&self.folder, id, EXTENSION).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid delegation id")
        })
    }

    /// Adds `entry` to delegation `id`'s journal, which only the user can read.
    pub(crate) fn append(&self, id: &str, entry: &JournalEntry) -> std::io::Result<()> {
        self.write(id, entry, /*durably*/ false)
    }

    /// Writes `entry` to delegation `id`'s journal; `durably`, it is on disk when this returns.
    fn write(&self, id: &str, entry: &JournalEntry, durably: bool) -> std::io::Result<()> {
        let path = self.path(id)?;
        create_private_folder(&self.folder)?;
        let mut line = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let created = !path.exists();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)?;
        if created {
            set_private(&path, 0o600)?;
        }
        // Keep the next report separate from a line cut off by a crash.
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut final_byte = [0];
            file.read_exact(&mut final_byte)?;
            if final_byte[0] != b'\n' {
                file.write_all(b"\n")?;
            }
        }
        file.write_all(&line)?;
        if durably {
            file.sync_all()?;
            // A new file is found again only once its folder's entry is on disk too. Not every
            // file system syncs a folder, so this one is best effort.
            if created
                && let Err(error) =
                    std::fs::File::open(&self.folder).and_then(|folder| folder.sync_all())
            {
                tracing::debug!("could not sync the journals' folder: {error}");
            }
        }
        Ok(())
    }

    /// Delegation `id`'s journal. When JT does not run the work (`live` false), no action of it
    /// is under way. A line that cannot be read, such as one cut off by a crash, is passed over.
    pub(crate) fn read(&self, id: &str, live: bool) -> std::io::Result<TaskJournal> {
        let bytes = match std::fs::read(self.path(id)?) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut journal = TaskJournal::default();
        for entry in bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<JournalEntry>(line).ok())
        {
            journal.apply(entry);
        }
        if !live {
            journal.settle();
        }
        Ok(journal)
    }
}

/// Where an agent JT runs itself records its own actions, in its delegation's journal: each one
/// durably before it is sent, so an action cut off by a crash or a restart is still there, with
/// an unknown outcome.
#[derive(Debug, Clone)]
pub struct ActionJournal {
    store: JournalStore,
    id: String,
}

impl crate::ExecutorManager {
    /// The action journal of the delegation JT is running in executor session `session_id`.
    pub fn action_journal(&self, session_id: &str) -> Option<ActionJournal> {
        let id = self
            .inner
            .live()
            .iter()
            .find(|(_, live)| live.session_id.0 == session_id)
            .map(|(id, _)| id.clone())?;
        Some(ActionJournal {
            store: self.inner.journal.clone(),
            id,
        })
    }
}

impl ActionJournal {
    /// Records that action `call_id` is about to be sent; it is on disk when this returns.
    pub fn sending(&self, call_id: &str, title: &str, kind: &str) -> std::io::Result<()> {
        self.store.write(
            &self.id,
            &JournalEntry::Action {
                at: now_millis(),
                id: call_id.to_string(),
                title: Some(title.to_string()),
                kind: Some(kind.to_string()),
                outcome: Some(ActionOutcome::Running),
            },
            /*durably*/ true,
        )
    }

    /// Records how action `call_id` came out; an action JT refused before sending it is recorded
    /// here alone, as failed.
    pub fn ended(
        &self,
        call_id: &str,
        title: &str,
        kind: &str,
        outcome: ActionOutcome,
    ) -> std::io::Result<()> {
        self.store.write(
            &self.id,
            &JournalEntry::Action {
                at: now_millis(),
                id: call_id.to_string(),
                title: Some(title.to_string()),
                kind: Some(kind.to_string()),
                outcome: Some(outcome),
            },
            /*durably*/ false,
        )
    }

    /// The delegation's actions as recorded now, oldest first.
    pub fn actions(&self) -> std::io::Result<Vec<Action>> {
        Ok(self.store.read(&self.id, /*live*/ true)?.actions)
    }
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
