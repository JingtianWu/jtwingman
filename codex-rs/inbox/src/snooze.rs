//! Putting an item off: it leaves the inbox until a time the user chose, then comes back as news
//! not yet delivered. The time is kept with the item, so it holds across restarts, and is cleared
//! in the save that brings the item back, so it ends once.

use tokio::sync::watch;

use crate::Delivery;
use crate::Inbox;
use crate::InboxEvent;
use crate::now_millis;

/// The furthest ahead an item can be snoozed.
pub const MAX_SNOOZE_MS: i64 = 30 * 24 * 60 * 60_000;

/// What became of a request to snooze an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snooze {
    /// The item left the inbox until the time asked for.
    Snoozed,
    /// There is no such item.
    Unknown,
    /// Waiting work not yet answered or withdrawn stays until it is.
    Waits,
    /// The time is not still to come.
    Past,
    /// The time is more than `MAX_SNOOZE_MS` ahead.
    TooFar,
}

impl Inbox {
    /// Puts an item the user may dismiss off until `until`, in Unix milliseconds; subscribers hear
    /// it removed. Snoozing a snoozed item moves its time.
    pub fn snooze(&self, id: &str, until: i64) -> std::io::Result<Snooze> {
        self.snooze_at(id, until, now_millis())
    }

    fn snooze_at(&self, id: &str, until: i64, now: i64) -> std::io::Result<Snooze> {
        let _writes = self.write_lock();
        let Some(mut item) = self.inner.items.load(id)? else {
            return Ok(Snooze::Unknown);
        };
        if item.waits() {
            return Ok(Snooze::Waits);
        }
        if until <= now {
            return Ok(Snooze::Past);
        }
        if until > now.saturating_add(MAX_SNOOZE_MS) {
            return Ok(Snooze::TooFar);
        }
        let listed = item.snoozed_until.replace(until).is_none();
        item.updated_at = now.max(item.updated_at);
        self.inner.items.save(&item.id, &item)?;
        if listed {
            let _ = self
                .inner
                .events
                .send(InboxEvent::Removed(vec![item.id.clone()]));
        }
        self.inner.snoozes.send_replace(());
        Ok(Snooze::Snoozed)
    }

    /// Brings back each item whose snooze ends by `now`, unread and not yet delivered, and tells
    /// subscribers as for a new item; the time of the next snooze to end, if any.
    pub fn return_snoozed(&self, now: i64) -> std::io::Result<Option<i64>> {
        let _writes = self.write_lock();
        let mut next: Option<i64> = None;
        for mut item in self.inner.items.list()? {
            let Some(until) = item.snoozed_until else {
                continue;
            };
            if until > now {
                next = Some(next.map_or(until, |next| next.min(until)));
                continue;
            }
            item.snoozed_until = None;
            item.read = false;
            item.delivery = Delivery::Pending;
            item.updated_at = now.max(item.updated_at);
            self.inner.items.save(&item.id, &item)?;
            self.publish(&item);
        }
        Ok(next)
    }

    /// Marks each item snoozed in this process.
    pub fn snooze_changes(&self) -> watch::Receiver<()> {
        self.inner.snoozes.subscribe()
    }
}

#[cfg(test)]
#[path = "snooze_tests.rs"]
mod tests;
