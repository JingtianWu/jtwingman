//! JT's inbox: everything JT reports to the user, one stored item per key, so the same news
//! raised twice is kept once and nothing is lost when no one is listening. Items the user has
//! dealt with age out; the user may dismiss any item but waiting work, or snooze it until a time.

mod incidents;
mod records;
mod snooze;

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use serde::Deserialize;
use serde::Serialize;
use sha2::Digest as _;
use sha2::Sha256;
use tokio::sync::broadcast;
use tokio::sync::watch;

use incidents::Decision;
use incidents::Incident;
use incidents::SilentCause;
pub use records::RecordFolder;
pub use records::now_millis;
pub use snooze::MAX_SNOOZE_MS;
pub use snooze::Snooze;

/// Changes waiting for a slow subscriber before it lags.
const EVENT_CAPACITY: usize = 256;
/// Where the inbox keeps its open failure incidents.
const INCIDENTS_FOLDER: &str = "incidents";
/// How long an item the user has dealt with is kept after it was raised, and how long the key of
/// an item that left the inbox is not raised again.
pub const RETENTION_MS: i64 = 7 * 24 * 60 * 60_000;
/// The most items the user has dealt with that are kept, and the most ids one dismissal takes.
pub const MAX_ITEMS: usize = 100;

/// What an item tells the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    /// Background work finished.
    Finished,
    /// Background work failed.
    Failed,
    /// Background work waits for the user.
    Waiting,
    /// A reminder the user asked for.
    Reminder,
    /// A watch saw what it was watching for.
    Watch,
    /// Something JT runs on its own needs the user, such as a watch paused after failures.
    Attention,
    /// A summary of what the user had not dealt with. JT no longer raises these; the ones an
    /// earlier JT stored still load, so `remove_digests` can remove them.
    Digest,
}

/// How an item reached the user. JT's code decides it, never a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    /// Not yet delivered.
    #[default]
    Pending,
    /// Voice is telling it.
    Speaking,
    /// Its audio played: the user heard it. Final.
    Heard,
    /// Not heard: voice was off, on another conversation, or cut it off.
    Unheard,
    /// Kept without telling, such as a changed failure cause within the cooldown.
    Silent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    /// Derived from `key`.
    pub id: String,
    /// The news this item is: raising the same key again keeps the first item.
    pub key: String,
    pub kind: ItemKind,
    pub title: String,
    pub body: String,
    /// The conversation the news belongs to.
    pub conversation_id: Option<String>,
    /// The background work it is about.
    pub delegation_id: Option<String>,
    /// The schedule or watch that raised it.
    pub schedule_id: Option<String>,
    /// JT's id of the waiting request it asks the user about.
    #[serde(default)]
    pub request_id: Option<String>,
    pub read: bool,
    #[serde(default)]
    pub delivery: Delivery,
    /// Waiting work was answered or withdrawn; reading it does not resolve it.
    #[serde(default)]
    pub resolved: bool,
    /// How many times the news happened: a failure with the same cause counts again.
    #[serde(default = "one")]
    pub occurrences: u32,
    /// Put off until this time, in Unix milliseconds: the inbox does not list it before.
    #[serde(default)]
    pub snoozed_until: Option<i64>,
    /// Unix milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
}

fn one() -> u32 {
    1
}

impl InboxItem {
    /// Waiting work not yet answered or withdrawn: it stays until it is.
    pub fn waits(&self) -> bool {
        self.kind == ItemKind::Waiting && !self.resolved
    }

    /// The user has dealt with it: read or heard, and for waiting work answered or withdrawn.
    pub fn dealt_with(&self) -> bool {
        if self.kind == ItemKind::Waiting {
            self.resolved
        } else {
            self.read || self.resolved || self.delivery == Delivery::Heard
        }
    }
}

/// A change of the inbox, sent to subscribers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "most events carry an item, and few wait at a time"
)]
pub enum InboxEvent {
    /// The item was raised or changed, or came back from a snooze.
    Changed(InboxItem),
    /// These items left the inbox: dismissed, snoozed, or aged out.
    Removed(Vec<String>),
}

/// What a failure did to the inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureNews {
    /// A new item: the source's first failure, or a changed cause. It is `Silent` when the
    /// last alert of the source was within the cooldown.
    New(InboxItem),
    /// The same cause again: the incident's item, counted once more and not delivered again.
    Repeated(InboxItem),
}

/// An item to raise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub key: String,
    pub kind: ItemKind,
    pub title: String,
    pub body: String,
    pub conversation_id: Option<String>,
    pub delegation_id: Option<String>,
    pub schedule_id: Option<String>,
    pub request_id: Option<String>,
}

impl NewItem {
    pub fn new(key: impl Into<String>, kind: ItemKind, title: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            kind,
            title: title.into(),
            body: String::new(),
            conversation_id: None,
            delegation_id: None,
            schedule_id: None,
            request_id: None,
        }
    }
}

/// Why a key is not raised again. A key counted on an existing item is stored as `null` and kept
/// for good; the key of an item that left the inbox is kept for the retention after it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Removal {
    /// Unix milliseconds.
    removed_at: i64,
}

/// The id of the item raised with `key`.
pub fn item_id(key: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
    format!("ntc_{}", &digest[..32])
}

/// The inbox of one data folder. Clones share it.
#[derive(Clone)]
pub struct Inbox {
    inner: Arc<Inner>,
}

struct Inner {
    items: RecordFolder<InboxItem>,
    /// Keys never raised again: counted on an existing item, kept even after its incident
    /// clears; or of an item that left the inbox, until the retention after it left.
    repeats: RecordFolder<Option<Removal>>,
    /// When the first removed key is released; nothing is looked for before.
    next_release: AtomicI64,
    incidents: RecordFolder<Incident>,
    incidents_folder: PathBuf,
    events: broadcast::Sender<InboxEvent>,
    /// Marks each item snoozed, for the timer that brings it back.
    snoozes: watch::Sender<()>,
    /// Each change reads, changes and saves whole records, one at a time.
    writes: Mutex<()>,
}

impl Inbox {
    /// The inbox kept in `folder` (`<data folder>/inbox`): one per folder in the process, so
    /// every part of JT sees the same changes.
    pub fn open(folder: PathBuf) -> Self {
        static INBOXES: OnceLock<Mutex<HashMap<PathBuf, Inbox>>> = OnceLock::new();
        let inboxes = INBOXES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut inboxes = inboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inboxes
            .entry(folder.clone())
            .or_insert_with(|| Self::new(folder))
            .clone()
    }

    /// An inbox of its own on `folder`; JT opens one per folder with `open`.
    fn new(folder: PathBuf) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            inner: Arc::new(Inner {
                items: RecordFolder::new(folder.clone(), ".item-"),
                repeats: RecordFolder::new(folder.join("repeats"), ".repeat-"),
                next_release: AtomicI64::new(i64::MIN),
                incidents: RecordFolder::new(folder.join(INCIDENTS_FOLDER), ".incident-"),
                incidents_folder: folder.join(INCIDENTS_FOLDER),
                events,
                snoozes: watch::Sender::new(()),
                writes: Mutex::new(()),
            }),
        }
    }

    fn write_lock(&self) -> MutexGuard<'_, ()> {
        self.inner
            .writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Each item as it is raised or changed, and the items that leave.
    pub fn subscribe(&self) -> broadcast::Receiver<InboxEvent> {
        self.inner.events.subscribe()
    }

    /// Whether the key whose item id is `id` is not to be raised again.
    fn consumed(&self, id: &str, now: i64) -> std::io::Result<bool> {
        Ok(match self.inner.repeats.load(id)? {
            None => false,
            Some(None) => true,
            Some(Some(removal)) => now < removal.removed_at.saturating_add(RETENTION_MS),
        })
    }

    /// Tells subscribers of a saved change to `item`; a snoozed one has left the inbox for them.
    fn publish(&self, item: &InboxItem) {
        if item.snoozed_until.is_none() {
            let _ = self.inner.events.send(InboxEvent::Changed(item.clone()));
        }
    }

    /// Stores the item unless its key was raised before; the stored item when it is new.
    pub fn raise(&self, new: NewItem) -> std::io::Result<Option<InboxItem>> {
        let _writes = self.write_lock();
        self.raise_with(new, Delivery::Pending, now_millis())
    }

    fn raise_with(
        &self,
        new: NewItem,
        delivery: Delivery,
        now: i64,
    ) -> std::io::Result<Option<InboxItem>> {
        if self.consumed(&item_id(&new.key), now)? {
            return Ok(None);
        }
        let item = InboxItem {
            id: item_id(&new.key),
            key: new.key,
            kind: new.kind,
            title: new.title,
            body: new.body,
            conversation_id: new.conversation_id,
            delegation_id: new.delegation_id,
            schedule_id: new.schedule_id,
            request_id: new.request_id,
            read: false,
            delivery,
            resolved: false,
            occurrences: 1,
            snoozed_until: None,
            created_at: now,
            updated_at: now,
        };
        if !self.inner.items.save_new(&item.id, &item)? {
            return Ok(None);
        }
        self.publish(&item);
        Ok(Some(item))
    }

    /// The stored item, snoozed or not.
    pub fn get(&self, id: &str) -> std::io::Result<Option<InboxItem>> {
        self.inner.items.load(id)
    }

    /// Every item, most recently changed first, once the items the user has dealt with have
    /// aged out: those raised the retention ago or longer, and the oldest beyond `MAX_ITEMS`.
    /// Snoozed items are left out, and do not age.
    pub fn list(&self) -> std::io::Result<Vec<InboxItem>> {
        self.list_at(now_millis())
    }

    fn list_at(&self, now: i64) -> std::io::Result<Vec<InboxItem>> {
        let _writes = self.write_lock();
        let mut items = self.inner.items.list()?;
        items.retain(|item| item.snoozed_until.is_none());
        let aged = aged_out(&items, now);
        if !aged.is_empty() {
            let removed: HashSet<String> = self.remove(&aged, now)?.into_iter().collect();
            items.retain(|item| !removed.contains(&item.id));
        }
        self.release_removals(now)?;
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(items)
    }

    /// Removes each of the items the user may dismiss: any but waiting work not yet answered or
    /// withdrawn. Its key is not raised again for the retention. The ids removed, in the order
    /// given; unknown ids and waiting work are passed over.
    pub fn dismiss(&self, ids: &[String]) -> std::io::Result<Vec<String>> {
        self.dismiss_at(ids, now_millis())
    }

    fn dismiss_at(&self, ids: &[String], now: i64) -> std::io::Result<Vec<String>> {
        let _writes = self.write_lock();
        let mut dismissible = Vec::new();
        for id in ids {
            if dismissible.contains(id) {
                continue;
            }
            if let Some(item) = self.inner.items.load(id)?
                && !item.waits()
            {
                dismissible.push(item.id);
            }
        }
        self.remove(&dismissible, now)
    }

    /// Removes the summaries an earlier JT stored: what they list has items of its own.
    pub fn remove_digests(&self) -> std::io::Result<()> {
        let _writes = self.write_lock();
        let digests: Vec<String> = self
            .inner
            .items
            .list()?
            .into_iter()
            .filter(|item| item.kind == ItemKind::Digest)
            .map(|item| item.id)
            .collect();
        self.remove(&digests, now_millis()).map(drop)
    }

    /// Removes the items, keeping each key from being raised again for the retention, and tells
    /// subscribers; the ids that were stored. The caller holds the write lock.
    fn remove(&self, ids: &[String], now: i64) -> std::io::Result<Vec<String>> {
        let mut removed = Vec::new();
        for id in ids {
            self.inner
                .repeats
                .save(id, &Some(Removal { removed_at: now }))?;
            self.inner
                .next_release
                .fetch_min(now.saturating_add(RETENTION_MS), Ordering::Relaxed);
            if self.inner.items.remove(id)? {
                removed.push(id.clone());
            }
        }
        if !removed.is_empty() {
            let _ = self.inner.events.send(InboxEvent::Removed(removed.clone()));
        }
        Ok(removed)
    }

    /// Forgets the removed keys whose retention has passed, so they may be raised again. Keys
    /// counted on an existing item stay. The caller holds the write lock.
    fn release_removals(&self, now: i64) -> std::io::Result<()> {
        if now < self.inner.next_release.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut next = i64::MAX;
        for (id, record) in self.inner.repeats.entries()? {
            let Some(removal) = record else {
                continue;
            };
            let released_at = removal.removed_at.saturating_add(RETENTION_MS);
            if now >= released_at {
                self.inner.repeats.remove(&id)?;
            } else {
                next = next.min(released_at);
            }
        }
        self.inner.next_release.store(next, Ordering::Relaxed);
        Ok(())
    }

    /// Marks the item read, never resolved; the item, or none when there is no such item.
    pub fn mark_read(&self, id: &str) -> std::io::Result<Option<InboxItem>> {
        self.change(id, |item| {
            let changed = !item.read;
            item.read = true;
            changed
        })
    }

    /// Records how the item reached the user. Heard also marks it read, and stays.
    pub fn set_delivery(&self, id: &str, delivery: Delivery) -> std::io::Result<Option<InboxItem>> {
        self.change(id, |item| {
            if item.delivery == Delivery::Heard || item.delivery == delivery {
                return false;
            }
            item.delivery = delivery;
            if delivery == Delivery::Heard {
                item.read = true;
            }
            true
        })
    }

    /// Waiting work was answered or withdrawn: the item no longer waits, nor stays snoozed.
    pub fn resolve(&self, id: &str) -> std::io::Result<Option<InboxItem>> {
        self.change(id, |item| {
            let changed = !item.resolved || item.snoozed_until.is_some();
            item.resolved = true;
            item.snoozed_until = None;
            changed
        })
    }

    /// Changes the stored item when `apply` says it changed, and sends it to subscribers.
    fn change(
        &self,
        id: &str,
        apply: impl FnOnce(&mut InboxItem) -> bool,
    ) -> std::io::Result<Option<InboxItem>> {
        let _writes = self.write_lock();
        let Some(mut item) = self.inner.items.load(id)? else {
            return Ok(None);
        };
        if !apply(&mut item) {
            return Ok(Some(item));
        }
        item.updated_at = now_millis().max(item.updated_at);
        self.inner.items.save(&item.id, &item)?;
        self.publish(&item);
        Ok(Some(item))
    }

    /// A failure of `source` (such as `delegation/<id>`) with `cause`: the same cause again
    /// counts on the incident's item and is not delivered again; a changed cause raises `new`,
    /// kept silent within an hour of the source's last alert. None when `new`'s key was raised
    /// before.
    pub fn raise_failure(
        &self,
        source: &str,
        cause: &str,
        new: NewItem,
    ) -> std::io::Result<Option<FailureNews>> {
        self.raise_failure_at(source, cause, new, now_millis())
    }

    fn raise_failure_at(
        &self,
        source: &str,
        cause: &str,
        new: NewItem,
        now: i64,
    ) -> std::io::Result<Option<FailureNews>> {
        let _writes = self.write_lock();
        let key_id = item_id(&new.key);
        if self.inner.items.load(&key_id)?.is_some() || self.consumed(&key_id, now)? {
            return Ok(None);
        }
        let incident_id = incidents::incident_id(source);
        let signature = incidents::signature(cause);
        let incident = self.inner.incidents.load(&incident_id)?;
        let decision = incident
            .as_ref()
            .map_or(Decision::Alert, |incident| incident.decide(&signature, now));
        if let Decision::Repeat { item } = &decision
            && let Some(mut item) = self.inner.items.load(item)?
        {
            item.occurrences = item.occurrences.saturating_add(1);
            item.updated_at = now.max(item.updated_at);
            self.inner.items.save(&item.id, &item)?;
            self.inner.repeats.save(&key_id, &None)?;
            self.publish(&item);
            return Ok(Some(FailureNews::Repeated(item)));
        }
        // A repeat whose item is gone starts the incident again.
        let silent = decision == Decision::Silent;
        let delivery = if silent {
            Delivery::Silent
        } else {
            Delivery::Pending
        };
        let Some(item) = self.raise_with(new, delivery, now)? else {
            return Ok(None);
        };
        let incident = match incident {
            Some(incident) if silent => Incident {
                silent: Some(SilentCause {
                    signature,
                    item: item.id.clone(),
                }),
                ..incident
            },
            _ => Incident {
                source: source.to_string(),
                signature,
                alerted_item: item.id.clone(),
                alerted_at: now,
                silent: None,
            },
        };
        self.inner.incidents.save(&incident_id, &incident)?;
        Ok(Some(FailureNews::New(item)))
    }

    /// The source succeeded: its incident is over, and its next failure alerts.
    pub fn clear_failure(&self, source: &str) -> std::io::Result<()> {
        let _writes = self.write_lock();
        let path = self
            .inner
            .incidents_folder
            .join(format!("{}.json", incidents::incident_id(source)));
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// The ids of the items the user has dealt with that age out at `now`: raised the retention ago
/// or longer, or older than the newest `MAX_ITEMS`. Unread items and waiting work stay.
fn aged_out(items: &[InboxItem], now: i64) -> Vec<String> {
    let mut dealt_with: Vec<&InboxItem> = items.iter().filter(|item| item.dealt_with()).collect();
    dealt_with.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    dealt_with
        .into_iter()
        .enumerate()
        .filter(|(newer, item)| {
            *newer >= MAX_ITEMS || now >= item.created_at.saturating_add(RETENTION_MS)
        })
        .map(|(_, item)| item.id.clone())
        .collect()
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
