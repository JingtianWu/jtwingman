use pretty_assertions::assert_eq;
use tokio::sync::broadcast::error::TryRecvError;

use super::*;
use crate::FailureNews;
use crate::InboxItem;
use crate::ItemKind;
use crate::NewItem;
use crate::RETENTION_MS;

const T0: i64 = 1_800_000_000_000;
const HOUR: i64 = 60 * 60_000;

fn raise(inbox: &Inbox, key: &str, kind: ItemKind) -> InboxItem {
    let _writes = inbox.write_lock();
    inbox
        .raise_with(NewItem::new(key, kind, key), Delivery::Pending, T0)
        .unwrap()
        .unwrap()
}

fn listed(inbox: &Inbox, now: i64) -> Vec<InboxItem> {
    inbox.list_at(now).unwrap()
}

#[test]
fn a_snoozed_item_returns_once_unread_and_undelivered_also_after_a_restart() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("inbox");
    let inbox = Inbox::new(folder.clone());
    let mut events = inbox.subscribe();
    let item = raise(&inbox, "Call Mum", ItemKind::Reminder);
    let heard = inbox.set_delivery(&item.id, Delivery::Heard).unwrap();
    assert!(heard.is_some_and(|item| item.read));
    events = events.resubscribe();

    // Longer than a dealt-with item is kept: a snoozed one does not age out.
    let until = T0 + RETENTION_MS + HOUR;
    let snoozed = inbox.snooze_at(&item.id, until, T0 + HOUR).unwrap();

    assert_eq!(snoozed, Snooze::Snoozed);
    assert_eq!(
        events.try_recv(),
        Ok(InboxEvent::Removed(vec![item.id.clone()]))
    );
    assert_eq!(listed(&inbox, until - 1), Vec::new());
    assert_eq!(inbox.return_snoozed(until - 1).unwrap(), Some(until));

    // JT starts again, after the time.
    let restarted = Inbox::new(folder.clone());
    let mut events = restarted.subscribe();
    let late = until + 3 * HOUR;
    assert_eq!(restarted.return_snoozed(late).unwrap(), None);
    let returned = restarted.get(&item.id).unwrap().unwrap();
    assert_eq!(
        returned,
        InboxItem {
            updated_at: returned.updated_at,
            ..item
        }
    );
    assert!(returned.updated_at >= late);
    assert_eq!(events.try_recv(), Ok(InboxEvent::Changed(returned.clone())));
    assert_eq!(listed(&restarted, late), vec![returned]);

    // Never twice, in this process or the next.
    assert_eq!(restarted.return_snoozed(late + HOUR).unwrap(), None);
    assert_eq!(Inbox::new(folder).return_snoozed(late).unwrap(), None);
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn only_an_item_that_can_be_dismissed_is_snoozed_to_a_time_within_thirty_days() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::new(data.path().join("inbox"));
    let reminder = raise(&inbox, "Call Mum", ItemKind::Reminder);
    let waiting = raise(&inbox, "Allow the install?", ItemKind::Waiting);
    let snooze = |id: &str, until: i64| inbox.snooze_at(id, until, T0).unwrap();

    assert_eq!(snooze("ntc_missing", T0 + HOUR), Snooze::Unknown);
    assert_eq!(snooze("../escape", T0 + HOUR), Snooze::Unknown);
    assert_eq!(snooze(&waiting.id, T0 + HOUR), Snooze::Waits);
    assert_eq!(snooze(&reminder.id, T0), Snooze::Past);
    assert_eq!(snooze(&reminder.id, i64::MIN), Snooze::Past);
    assert_eq!(snooze(&reminder.id, T0 + MAX_SNOOZE_MS + 1), Snooze::TooFar);
    assert_eq!(listed(&inbox, T0).len(), 2, "a refusal changes nothing");
    assert_eq!(snooze(&reminder.id, T0 + MAX_SNOOZE_MS), Snooze::Snoozed);
}

#[test]
fn dismissing_or_resolving_a_snoozed_item_ends_its_snooze() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::new(data.path().join("inbox"));
    let dismissed = raise(&inbox, "Call Mum", ItemKind::Reminder);
    let resolved = raise(&inbox, "The watch paused", ItemKind::Attention);
    for item in [&dismissed, &resolved] {
        inbox.snooze_at(&item.id, T0 + HOUR, T0).unwrap();
    }

    assert_eq!(
        inbox
            .dismiss_at(std::slice::from_ref(&dismissed.id), T0)
            .unwrap(),
        vec![dismissed.id.clone()]
    );
    inbox.resolve(&resolved.id).unwrap();
    let mut events = inbox.subscribe();

    assert_eq!(inbox.return_snoozed(T0 + 2 * HOUR).unwrap(), None);
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(inbox.get(&dismissed.id).unwrap(), None);
    let kept = inbox.get(&resolved.id).unwrap().unwrap();
    assert_eq!((kept.resolved, kept.snoozed_until), (true, None));
}

#[test]
fn changes_to_a_snoozed_item_do_not_bring_it_back() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::new(data.path().join("inbox"));
    let failure = |attempt: u32| {
        inbox
            .raise_failure(
                "delegation/dlg_1",
                "tests fail",
                NewItem::new(format!("failed/{attempt}"), ItemKind::Failed, "Fix it"),
            )
            .unwrap()
    };
    let Some(FailureNews::New(item)) = failure(1) else {
        panic!("a new item");
    };
    inbox.snooze(&item.id, now_millis() + HOUR).unwrap();
    let mut events = inbox.subscribe();

    // Voice finishes telling it, and the same failure happens again.
    inbox.set_delivery(&item.id, Delivery::Heard).unwrap();
    failure(2);
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(inbox.list().unwrap(), Vec::new());

    inbox.return_snoozed(now_millis() + 2 * HOUR).unwrap();
    let back = inbox.list().unwrap();
    assert_eq!(
        back.iter()
            .map(|item| (item.read, item.delivery, item.occurrences))
            .collect::<Vec<_>>(),
        vec![(false, Delivery::Pending, 2)]
    );
}

#[test]
fn a_snoozed_item_can_be_put_off_again() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::new(data.path().join("inbox"));
    let item = raise(&inbox, "Call Mum", ItemKind::Reminder);

    inbox.snooze_at(&item.id, T0 + HOUR, T0).unwrap();
    inbox.snooze_at(&item.id, T0 + 2 * HOUR, T0).unwrap();

    assert_eq!(
        inbox.return_snoozed(T0 + HOUR).unwrap(),
        Some(T0 + 2 * HOUR)
    );
}

#[test]
fn an_item_stored_before_snoozes_still_loads() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::new(data.path().join("inbox"));
    let item = raise(&inbox, "Call Mum", ItemKind::Reminder);
    let path = data.path().join("inbox").join(format!("{}.json", item.id));
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored
        .as_object_mut()
        .unwrap()
        .remove("snoozedUntil")
        .expect("the new field");
    std::fs::write(&path, stored.to_string()).unwrap();

    assert_eq!(listed(&inbox, T0), vec![item]);
}
