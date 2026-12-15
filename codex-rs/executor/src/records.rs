//! What JT keeps of each delegation: enough to find, observe, control and resume the executor's
//! work, which the executor itself holds. One private JSON file per delegation.

use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use serde::Serialize;

/// How the executor approaches the work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strategy {
    /// Ordinary execution.
    #[default]
    Execute,
    /// Plan first.
    Plan,
    /// A persistent objective the executor keeps working toward.
    Goal,
}

/// What JT lets the executor do without asking, from JT's own policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Authority {
    /// The executor asks before anything beyond its workspace; the user decides.
    #[default]
    AskUser,
    /// The executor asks, and JT refuses: JT's policy never asks the user.
    RefuseAll,
    /// The user gave JT full access; the executor needs to ask nothing.
    FullAccess,
    /// The executor's own reviewer decides, where it has one; otherwise JT's approvals reviewer
    /// decides its commands first, and the user decides the rest.
    Reviewed,
    /// The conversation is read-only: the executor runs only in a mode that asks before any
    /// change, and the user decides each.
    ReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DelegationStatus {
    Starting,
    /// A turn is running.
    Running,
    /// A turn waits for the user's answer.
    Waiting,
    /// The user paused it; it waits for them to resume it.
    Paused,
    /// JT stopped while it worked; it waits for the user to resume or retry it, and never runs
    /// again by itself.
    Interrupted,
    /// No turn is running; the session stays open for more.
    Idle,
    /// The user stopped it.
    Stopped,
    /// The executor failed or exited.
    Failed,
}

impl DelegationStatus {
    /// Whether more can be sent to it.
    pub fn is_open(self) -> bool {
        !matches!(self, Self::Stopped | Self::Failed)
    }

    /// Whether JT is doing the work: it starts, runs or waits for the user.
    pub fn is_working(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Waiting)
    }
}

/// An executor request that waits for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInteraction {
    /// JT's id for it, unique within the delegation.
    pub id: String,
    pub tool_call_id: String,
    pub title: Option<String>,
    pub options: Vec<InteractionOption>,
    /// Why JT's approvals reviewer left the request to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The exact content the agent asks the user to approve, kept whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<PendingDraft>,
}

/// What an agent will send, post, submit or book once the user approves it, word for word: the
/// agent's words, data and never the user's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDraft {
    /// What the content is: a message, a post, a form, a booking or another thing.
    pub kind: String,
    /// Where it goes: a recipient, a site or a place.
    pub target: String,
    /// The whole content, field by field.
    pub fields: Vec<DraftField>,
    /// SHA-256 of the request, which an answer must name: an answer to another version is not
    /// an answer to this one.
    pub hash: String,
    /// Unix milliseconds; after this the review can no longer be approved.
    pub expires_at: i64,
}

/// One field of a draft and its exact text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionOption {
    pub id: String,
    pub name: String,
    /// The protocol's kind: `allow_once`, `allow_always`, `reject_once`, `reject_always`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationRecord {
    pub id: String,
    pub executor: String,
    /// The JT conversation that delegated it.
    pub conversation_id: Option<String>,
    /// The model's call that started it; news of the work answers that call.
    #[serde(default)]
    pub call_id: Option<String>,
    /// The original delegate arguments, retained for later updates of that call.
    #[serde(default)]
    pub call_arguments: Option<String>,
    /// The delegation whose coding agent started this one through JT's own tools.
    #[serde(default)]
    pub parent_id: Option<String>,
    /// The executor's session, once it has one.
    pub session_id: Option<String>,
    pub cwd: PathBuf,
    pub instruction: String,
    /// The latest goal JT set, including its attachments; the original instruction stays for
    /// retry. Older records used the original instruction for both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_objective: Option<String>,
    /// What done means for work run as a goal, as it was asked for; the goal's objective
    /// carries it as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<crate::GoalContract>,
    /// The executor's own goal as it last reported it, for work it runs as a goal, with the
    /// token budget asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalRecord>,
    /// Where JT's own loop stands on a goal it drives for an executor without goal control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_loop: Option<GoalLoop>,
    pub strategy: Strategy,
    #[serde(default)]
    pub authority: Authority,
    pub status: DelegationStatus,
    /// Unix milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
    pub last_stop_reason: Option<String>,
    pub last_error: Option<String>,
    /// The executor's latest message, kept short for status.
    pub last_message: Option<String>,
    pub pending: Vec<PendingInteraction>,
    /// Which run of the work this is: the first, then one more for each retry.
    #[serde(default = "first_attempt")]
    pub attempt: u32,
    /// Who controls what the work acts on: JT's agent, or the user who took control of it.
    #[serde(default)]
    pub holder: Holder,
    /// The user handed control back, and the agent has not looked at its target since: it
    /// acts on nothing it saw before.
    #[serde(default)]
    pub resume_observation_required: bool,
}

/// Where an executor's goal stands: what it has spent and whether it is met, blocked or out of
/// budget. The executor keeps the goal; JT keeps its latest report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRecord {
    pub status: GoalStatus,
    /// Tokens the goal may spend; none without a budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    pub time_used_seconds: i64,
    /// Unix milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalStatus {
    /// The executor works toward it.
    Active,
    /// The user paused it.
    Paused,
    /// The executor can make no progress without the user.
    Blocked,
    /// The executor ran out of usage before the goal was met.
    UsageLimited,
    /// The goal spent its token budget.
    BudgetLimited,
    /// The goal is met.
    Complete,
}

impl GoalStatus {
    /// Whether the goal has ended: met, blocked, or out of budget or usage.
    pub fn is_end(self) -> bool {
        matches!(
            self,
            Self::Blocked | Self::UsageLimited | Self::BudgetLimited | Self::Complete
        )
    }
}

/// JT's own loop toward a goal, for an executor that offers no goal control: its turns since
/// the goal was set or resumed, and its judge's failures in a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalLoop {
    /// Turns judged since the goal was set or last resumed.
    pub turns_used: u32,
    /// The judge's unreadable answers in a row.
    pub consecutive_parse_failures: u32,
    /// The judge's failed calls in a row.
    pub consecutive_transport_failures: u32,
}

/// Who controls what a background agent's work acts on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Holder {
    /// JT's agent acts.
    #[default]
    Agent,
    /// The user took control; the agent waits for them to hand it back.
    User,
}

pub(crate) fn first_attempt() -> u32 {
    1
}

pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

/// Whether a draft's review that ends at `expires_at` has expired at `now` (both Unix
/// milliseconds): from its expiry on. Every check of a review's expiry asks this, so the timer's
/// withdrawal, an answer and the worker agree at the very millisecond.
pub fn review_expired(expires_at: i64, now: i64) -> bool {
    now >= expires_at
}

impl DelegationRecord {
    pub fn new(executor: &str, cwd: PathBuf, instruction: String, strategy: Strategy) -> Self {
        let now = now_millis();
        Self {
            id: format!("dlg_{}", uuid::Uuid::now_v7().simple()),
            executor: executor.to_string(),
            conversation_id: None,
            call_id: None,
            call_arguments: None,
            parent_id: None,
            session_id: None,
            cwd,
            instruction,
            goal_objective: None,
            contract: None,
            goal: None,
            goal_loop: None,
            strategy,
            authority: Authority::default(),
            status: DelegationStatus::Starting,
            created_at: now,
            updated_at: now,
            last_stop_reason: None,
            last_error: None,
            last_message: None,
            pending: Vec::new(),
            attempt: first_attempt(),
            holder: Holder::Agent,
            resume_observation_required: false,
        }
    }
}

/// The folder of delegation records.
#[derive(Debug, Clone)]
pub struct DelegationStore {
    folder: PathBuf,
}

impl DelegationStore {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// The folder the records, and what is kept beside them, live in.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    fn path(&self, id: &str) -> Option<PathBuf> {
        file_for(&self.folder, id, "json")
    }

    /// Writes the record privately: the folder only the user can open, the file only the user
    /// can read, replaced whole so a reader never sees half of it.
    pub fn save(&self, record: &DelegationRecord) -> std::io::Result<()> {
        let path = self.path(&record.id).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid delegation id")
        })?;
        create_private_folder(&self.folder)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".delegation-")
            .tempfile_in(&self.folder)?;
        set_private(temporary.path(), 0o600)?;
        let json = serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?;
        temporary.write_all(&json)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn load(&self, id: &str) -> std::io::Result<Option<DelegationRecord>> {
        let Some(path) = self.path(id) else {
            return Ok(None);
        };
        read_record(&path)
    }

    /// Every record, most recently updated first; unreadable files are passed over.
    pub fn list(&self) -> std::io::Result<Vec<DelegationRecord>> {
        let entries = match std::fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut records: Vec<DelegationRecord> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter_map(|path| read_record(&path).ok().flatten())
            .collect();
        // Ties go by id, newest first, as `delegation/list` orders them.
        records.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(records)
    }
}

fn read_record(path: &Path) -> std::io::Result<Option<DelegationRecord>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(std::io::Error::other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The file in `folder` for delegation `id`, with `extension`; none for an id that is not one
/// JT makes.
pub(crate) fn file_for(folder: &Path, id: &str, extension: &str) -> Option<PathBuf> {
    let safe = !id.is_empty()
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_');
    safe.then(|| folder.join(format!("{id}.{extension}")))
}

pub(crate) fn create_private_folder(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    set_private(folder, 0o700)
}

pub(crate) fn set_private(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
