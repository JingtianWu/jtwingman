use pretty_assertions::assert_eq;

use super::*;

fn finished(key: &str, title: &str) -> NewItem {
    NewItem {
        body: "The build passes.".to_string(),
        delegation_id: Some("dlg_1".to_string()),
        ..NewItem::new(key, ItemKind::Finished, title)
    }
}

#[test]
fn raising_stores_one_item_per_key_in_the_data_folder() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));

    let first = inbox
        .raise(finished("done:dlg_1", "Fix the build"))
        .unwrap()
        .expect("a new key is stored");
    let again = inbox
        .raise(NewItem {
            body: "Other words".to_string(),
            ..finished("done:dlg_1", "Another title")
        })
        .unwrap();

    assert_eq!(again, None);
    assert!(
        data.path()
            .join("inbox")
            .join(format!("{}.json", first.id))
            .is_file()
    );
    assert_eq!(inbox.list().unwrap(), vec![first.clone()]);
    assert_eq!(first.id, item_id("done:dlg_1"));
    assert_eq!(
        (first.title.as_str(), first.body.as_str(), first.read),
        ("Fix the build", "The build passes.", false)
    );
}

#[test]
fn items_survive_reopening_and_list_newest_first() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let older = inbox.raise(finished("a", "Older")).unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let newer = inbox.raise(finished("b", "Newer")).unwrap().unwrap();

    let reopened = Inbox::open(data.path().join("inbox"));

    assert_eq!(reopened.list().unwrap(), vec![newer, older.clone()]);
    assert_eq!(reopened.get(&older.id).unwrap(), Some(older));
}

#[test]
fn marking_read_persists_and_unknown_items_are_none() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let item = inbox.raise(finished("a", "Done")).unwrap().unwrap();

    let read = inbox.mark_read(&item.id).unwrap().unwrap();

    assert!(read.read);
    assert!(
        Inbox::open(data.path().join("inbox"))
            .get(&item.id)
            .unwrap()
            .unwrap()
            .read
    );
    assert_eq!(inbox.mark_read("ntc_missing").unwrap(), None);
    assert_eq!(inbox.mark_read("../escape").unwrap(), None);
}

#[tokio::test]
async fn each_change_is_published_to_subscribers() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let mut events = inbox.subscribe();

    let item = inbox.raise(finished("a", "Done")).unwrap().unwrap();
    inbox.raise(finished("a", "Done")).unwrap();
    inbox.mark_read(&item.id).unwrap();
    inbox.mark_read(&item.id).unwrap();

    assert_eq!(events.recv().await.unwrap(), InboxEvent::Changed(item));
    assert!(matches!(events.recv().await.unwrap(), InboxEvent::Changed(item) if item.read));
    assert!(
        events.try_recv().is_err(),
        "unchanged items are not sent again"
    );
}

const MINUTE: i64 = 60_000;

fn failed(attempt: u32) -> NewItem {
    NewItem {
        body: "The tests fail.".to_string(),
        delegation_id: Some("dlg_1".to_string()),
        ..NewItem::new(
            format!("delegation/dlg_1/failed/{attempt}"),
            ItemKind::Failed,
            "Fix the build",
        )
    }
}

fn new_item(news: Option<FailureNews>) -> InboxItem {
    match news {
        Some(FailureNews::New(item)) => item,
        other => panic!("expected a new item, got {other:?}"),
    }
}

fn repeated_item(news: Option<FailureNews>) -> InboxItem {
    match news {
        Some(FailureNews::Repeated(item)) => item,
        other => panic!("expected a repeat, got {other:?}"),
    }
}

#[test]
fn a_waiting_item_stays_until_resolved() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let waiting = inbox
        .raise(NewItem::new(
            "delegation/dlg_1/waiting/req_1",
            ItemKind::Waiting,
            "Allow the install?",
        ))
        .unwrap()
        .unwrap();
    assert!(!waiting.resolved);

    let read = inbox.mark_read(&waiting.id).unwrap().unwrap();
    assert!(read.read);
    assert!(!read.resolved, "reading a waiting item does not answer it");

    let resolved = inbox.resolve(&waiting.id).unwrap().unwrap();
    assert!(resolved.resolved);
    assert_eq!(inbox.list().unwrap(), vec![resolved.clone()]);
    assert_eq!(
        Inbox::new(data.path().join("inbox"))
            .get(&waiting.id)
            .unwrap(),
        Some(resolved)
    );
    assert_eq!(inbox.resolve("ntc_missing").unwrap(), None);
}

#[test]
fn a_repeated_failure_is_one_incident() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();

    let first = new_item(
        inbox
            .raise_failure_at("delegation/dlg_1", "tests fail", failed(1), start)
            .unwrap(),
    );
    assert_eq!((first.delivery, first.occurrences), (Delivery::Pending, 1));
    inbox.set_delivery(&first.id, Delivery::Unheard).unwrap();

    let again = repeated_item(
        inbox
            .raise_failure_at(
                "delegation/dlg_1",
                " tests fail\n",
                failed(2),
                start + MINUTE,
            )
            .unwrap(),
    );
    // Not even after the cooldown, or after a restart, does the same cause alert again.
    let restarted = Inbox::new(data.path().join("inbox"));
    let later = repeated_item(
        restarted
            .raise_failure_at(
                "delegation/dlg_1",
                "tests fail",
                failed(3),
                start + 120 * MINUTE,
            )
            .unwrap(),
    );

    assert_eq!(again.id, first.id);
    assert_eq!((again.occurrences, again.delivery), (2, Delivery::Unheard));
    assert_eq!(
        (later.id.as_str(), later.occurrences),
        (first.id.as_str(), 3)
    );
    assert_eq!(restarted.list().unwrap(), vec![later]);
}

#[test]
fn replaying_a_failure_key_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("inbox");
    let inbox = Inbox::open(folder.clone());
    let start = now_millis();
    let source = "delegation/dlg_1";
    let first = new_item(
        inbox
            .raise_failure_at(source, "tests fail", failed(1), start)
            .unwrap(),
    );
    let mut events = inbox.subscribe();
    assert_eq!(
        inbox
            .raise_failure_at(source, "tests fail", failed(1), start + MINUTE)
            .unwrap(),
        None
    );
    assert_eq!(inbox.get(&first.id).unwrap(), Some(first));
    assert!(events.try_recv().is_err());

    let repeated = repeated_item(
        inbox
            .raise_failure_at(source, "tests fail", failed(2), start + 2 * MINUTE)
            .unwrap(),
    );
    assert_eq!(repeated.occurrences, 2);
    assert_eq!(
        events.try_recv().unwrap(),
        InboxEvent::Changed(repeated.clone())
    );

    let reopened = Inbox::new(folder);
    let mut events = reopened.subscribe();
    for cause in ["tests fail", "disk full"] {
        assert_eq!(
            reopened
                .raise_failure_at(source, cause, failed(2), start + 120 * MINUTE)
                .unwrap(),
            None
        );
    }
    assert_eq!(reopened.list().unwrap(), vec![repeated.clone()]);
    reopened.clear_failure(source).unwrap();
    assert_eq!(
        reopened
            .raise_failure(source, "tests fail", failed(2))
            .unwrap(),
        None
    );
    assert_eq!(reopened.raise(failed(2)).unwrap(), None);
    assert_eq!(reopened.list().unwrap(), vec![repeated]);
    assert!(events.try_recv().is_err());
}

#[test]
fn a_changed_cause_in_cooldown_is_kept_silent() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    let source = "delegation/dlg_1";
    new_item(
        inbox
            .raise_failure_at(source, "tests fail", failed(1), start)
            .unwrap(),
    );

    let changed = new_item(
        inbox
            .raise_failure_at(source, "disk full", failed(2), start + 10 * MINUTE)
            .unwrap(),
    );
    let changed_again = repeated_item(
        inbox
            .raise_failure_at(source, "disk full", failed(3), start + 20 * MINUTE)
            .unwrap(),
    );
    let after_cooldown = new_item(
        inbox
            .raise_failure_at(source, "disk full", failed(4), start + 61 * MINUTE)
            .unwrap(),
    );
    let next_change = new_item(
        inbox
            .raise_failure_at(source, "network down", failed(5), start + 70 * MINUTE)
            .unwrap(),
    );

    assert_eq!(changed.delivery, Delivery::Silent);
    assert_eq!(
        (changed_again.id.as_str(), changed_again.occurrences),
        (changed.id.as_str(), 2)
    );
    assert_eq!(after_cooldown.delivery, Delivery::Pending);
    assert_ne!(after_cooldown.id, changed.id);
    assert_eq!(
        next_change.delivery,
        Delivery::Silent,
        "the cooldown runs from the last alert"
    );
    // The same cause as the last alert counts on that alert's item.
    let repeat = repeated_item(
        inbox
            .raise_failure_at(source, "disk full", failed(6), start + 80 * MINUTE)
            .unwrap(),
    );
    assert_eq!(repeat.id, after_cooldown.id);
}

#[test]
fn an_alert_time_ahead_of_the_clock_does_not_hold_a_change_silent() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    new_item(
        inbox
            .raise_failure_at("delegation/dlg_1", "tests fail", failed(1), start)
            .unwrap(),
    );

    let changed = new_item(
        inbox
            .raise_failure_at(
                "delegation/dlg_1",
                "disk full",
                failed(2),
                start - 5 * MINUTE,
            )
            .unwrap(),
    );

    assert_eq!(changed.delivery, Delivery::Pending);
}

#[test]
fn a_success_clears_the_incident() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    let first = new_item(
        inbox
            .raise_failure_at("delegation/dlg_1", "tests fail", failed(1), start)
            .unwrap(),
    );

    inbox.clear_failure("delegation/dlg_1").unwrap();
    inbox.clear_failure("delegation/dlg_1").unwrap();
    let again = new_item(
        inbox
            .raise_failure_at("delegation/dlg_1", "tests fail", failed(2), start + MINUTE)
            .unwrap(),
    );

    assert_ne!(again.id, first.id);
    assert_eq!((again.delivery, again.occurrences), (Delivery::Pending, 1));
    // Another source's incident is its own.
    let other = new_item(
        inbox
            .raise_failure_at(
                "delegation/dlg_2",
                "disk full",
                failed(3),
                start + 2 * MINUTE,
            )
            .unwrap(),
    );
    assert_eq!(other.delivery, Delivery::Pending);
    assert_eq!(
        inbox
            .raise_failure_at("delegation/dlg_1", "other", failed(2), start + 3 * MINUTE)
            .unwrap(),
        None,
        "a key raised before changes nothing"
    );
}

#[test]
fn heard_marks_the_item_read_and_stays_heard() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let item = inbox.raise(finished("a", "Done")).unwrap().unwrap();
    assert_eq!((item.delivery, item.read), (Delivery::Pending, false));

    let speaking = inbox
        .set_delivery(&item.id, Delivery::Speaking)
        .unwrap()
        .unwrap();
    assert_eq!(
        (speaking.delivery, speaking.read),
        (Delivery::Speaking, false)
    );
    let heard = inbox
        .set_delivery(&item.id, Delivery::Heard)
        .unwrap()
        .unwrap();
    assert_eq!((heard.delivery, heard.read), (Delivery::Heard, true));
    let late = inbox
        .set_delivery(&item.id, Delivery::Unheard)
        .unwrap()
        .unwrap();

    assert_eq!(late, heard);
    assert_eq!(
        inbox.set_delivery("ntc_missing", Delivery::Heard).unwrap(),
        None
    );
}

#[test]
fn an_unheard_item_stays_unread() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let item = inbox.raise(finished("a", "Done")).unwrap().unwrap();

    inbox.set_delivery(&item.id, Delivery::Speaking).unwrap();
    let unheard = inbox
        .set_delivery(&item.id, Delivery::Unheard)
        .unwrap()
        .unwrap();

    assert_eq!((unheard.delivery, unheard.read), (Delivery::Unheard, false));
}

#[tokio::test]
async fn opening_a_folder_twice_shares_one_inbox() {
    let data = tempfile::tempdir().unwrap();
    let listener = Inbox::open(data.path().join("inbox"));
    let mut events = listener.subscribe();

    let item = Inbox::open(data.path().join("inbox"))
        .raise(finished("a", "Done"))
        .unwrap()
        .unwrap();
    let resolved = Inbox::open(data.path().join("inbox"))
        .resolve(&item.id)
        .unwrap()
        .unwrap();

    assert_eq!(events.recv().await.unwrap(), InboxEvent::Changed(item));
    assert_eq!(events.recv().await.unwrap(), InboxEvent::Changed(resolved));
}

#[test]
fn items_stored_before_delivery_was_kept_read_as_pending_once() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("inbox");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("ntc_old.json"),
        r#"{"id":"ntc_old","key":"old","kind":"finished","title":"Done","body":"",
            "conversationId":null,"delegationId":null,"scheduleId":null,"read":false,
            "createdAt":1,"updatedAt":1}"#,
    )
    .unwrap();

    let item = Inbox::open(folder).get("ntc_old").unwrap().unwrap();

    assert_eq!(
        (item.delivery, item.resolved, item.occurrences),
        (Delivery::Pending, false, 1)
    );
}

const DAY: i64 = 24 * 60 * MINUTE;

fn waiting(request: &str) -> NewItem {
    NewItem {
        delegation_id: Some("dlg_1".to_string()),
        request_id: Some(request.to_string()),
        ..NewItem::new(
            format!("delegation/dlg_1/waiting/{request}"),
            ItemKind::Waiting,
            "Codex waits for you",
        )
    }
}

fn ids(items: &[InboxItem]) -> Vec<String> {
    let mut ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[tokio::test]
async fn dismissing_removes_an_item_and_keeps_its_key_consumed() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("inbox");
    let inbox = Inbox::open(folder.clone());
    let done = inbox
        .raise(finished("done:dlg_1", "Done"))
        .unwrap()
        .unwrap();
    let other = inbox
        .raise(finished("done:dlg_2", "Also done"))
        .unwrap()
        .unwrap();
    let mut events = inbox.subscribe();

    let dismissed = inbox
        .dismiss(&[
            done.id.clone(),
            done.id.clone(),
            "ntc_missing".to_string(),
            "../escape".to_string(),
        ])
        .unwrap();

    assert_eq!(dismissed, vec![done.id.clone()]);
    assert_eq!(
        events.recv().await.unwrap(),
        InboxEvent::Removed(vec![done.id.clone()])
    );
    assert!(events.try_recv().is_err(), "one removal is sent once");
    assert_eq!(inbox.get(&done.id).unwrap(), None);
    assert_eq!(inbox.list().unwrap(), vec![other]);
    assert_eq!(inbox.raise(finished("done:dlg_1", "Done")).unwrap(), None);
    assert_eq!(
        Inbox::new(folder)
            .raise(finished("done:dlg_1", "Done"))
            .unwrap(),
        None,
        "a dismissed key stays consumed after a restart"
    );
    assert_eq!(inbox.dismiss(&[done.id]).unwrap(), Vec::<String>::new());
}

#[test]
fn an_unresolved_waiting_item_is_not_dismissed() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let request = inbox.raise(waiting("req_1")).unwrap().unwrap();
    let interrupted = inbox
        .raise(NewItem::new(
            "delegation/dlg_2/interrupted/1",
            ItemKind::Waiting,
            "Codex was interrupted",
        ))
        .unwrap()
        .unwrap();
    inbox.mark_read(&request.id).unwrap();
    inbox
        .set_delivery(&interrupted.id, Delivery::Heard)
        .unwrap();

    assert_eq!(
        inbox
            .dismiss(&[request.id.clone(), interrupted.id.clone()])
            .unwrap(),
        Vec::<String>::new(),
        "read or heard, waiting work is not dismissed"
    );
    assert_eq!(inbox.list().unwrap().len(), 2);

    inbox.resolve(&request.id).unwrap();
    assert_eq!(
        inbox
            .dismiss(&[request.id.clone(), interrupted.id.clone()])
            .unwrap(),
        vec![request.id]
    );
    assert_eq!(ids(&inbox.list().unwrap()), vec![interrupted.id]);
}

#[test]
fn a_waiting_item_carries_its_request_id() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));

    let item = inbox.raise(waiting("req_1")).unwrap().unwrap();

    assert_eq!(item.request_id.as_deref(), Some("req_1"));
    assert_eq!(
        Inbox::new(data.path().join("inbox"))
            .get(&item.id)
            .unwrap()
            .and_then(|item| item.request_id),
        Some("req_1".to_string())
    );
}

#[tokio::test]
async fn dealt_with_items_age_out_after_seven_days() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    let raise = |new: NewItem| {
        inbox
            .raise_with(new, Delivery::Pending, start)
            .unwrap()
            .unwrap()
    };
    let read = raise(finished("read", "Read"));
    let heard = raise(finished("heard", "Heard"));
    let answered = raise(waiting("req_1"));
    let unread = raise(finished("unread", "Unread"));
    inbox.mark_read(&read.id).unwrap();
    inbox.set_delivery(&heard.id, Delivery::Heard).unwrap();
    inbox.resolve(&answered.id).unwrap();
    let mut events = inbox.subscribe();

    assert_eq!(
        inbox.list_at(start + 7 * DAY - 1).unwrap().len(),
        4,
        "nothing ages out before seven days"
    );
    let left = inbox.list_at(start + 7 * DAY).unwrap();

    assert_eq!(ids(&left), vec![unread.id]);
    match events.recv().await.unwrap() {
        InboxEvent::Removed(removed) => assert_eq!(
            sorted(removed),
            sorted(vec![read.id.clone(), heard.id, answered.id])
        ),
        other => panic!("expected a removal, got {other:?}"),
    }
    assert_eq!(inbox.get(&read.id).unwrap(), None);
    assert_eq!(
        inbox
            .raise_with(finished("read", "Read"), Delivery::Pending, start + 7 * DAY)
            .unwrap(),
        None,
        "an aged-out key is not raised again at once"
    );
}

#[test]
fn only_the_newest_hundred_dealt_with_items_are_kept() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    let unread = inbox
        .raise_with(finished("unread", "Unread"), Delivery::Pending, start - 1)
        .unwrap()
        .unwrap();
    let read: Vec<InboxItem> = (0..=100)
        .map(|number| {
            let item = inbox
                .raise_with(
                    finished(&format!("read/{number}"), "Read"),
                    Delivery::Pending,
                    start + number,
                )
                .unwrap()
                .unwrap();
            inbox.mark_read(&item.id).unwrap().unwrap()
        })
        .collect();

    let left = inbox.list_at(start + 200).unwrap();

    let mut kept = read[1..].to_vec();
    kept.push(unread);
    assert_eq!(ids(&left), ids(&kept));
    assert_eq!(
        inbox.get(&read[0].id).unwrap(),
        None,
        "the oldest goes first"
    );
}

#[test]
fn unread_and_unresolved_items_never_age_out() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let start = now_millis();
    let raise = |new: NewItem| {
        inbox
            .raise_with(new, Delivery::Pending, start)
            .unwrap()
            .unwrap()
    };
    let unread = raise(finished("unread", "Unread"));
    let unheard = raise(finished("unheard", "Unheard"));
    let request = raise(waiting("req_1"));
    inbox.set_delivery(&unheard.id, Delivery::Unheard).unwrap();
    inbox.mark_read(&request.id).unwrap();

    let left = inbox.list_at(start + 365 * DAY).unwrap();

    assert_eq!(ids(&left), sorted(vec![unread.id, unheard.id, request.id]));
}

#[test]
fn a_dismissed_key_is_released_after_the_retention() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().join("inbox");
    let inbox = Inbox::open(folder.clone());
    let start = now_millis();
    let done = inbox
        .raise_with(finished("done:dlg_1", "Done"), Delivery::Pending, start)
        .unwrap()
        .unwrap();
    // A key counted on an existing item, stored before removals were timed.
    std::fs::create_dir_all(folder.join("repeats")).unwrap();
    let counted = item_id("delegation/dlg_1/failed/2");
    std::fs::write(
        folder.join("repeats").join(format!("{counted}.json")),
        "null\n",
    )
    .unwrap();

    let dismissed_at = start + DAY;
    assert_eq!(
        inbox
            .dismiss_at(std::slice::from_ref(&done.id), dismissed_at)
            .unwrap(),
        vec![done.id.clone()]
    );
    assert_eq!(
        inbox
            .raise_with(
                finished("done:dlg_1", "Done"),
                Delivery::Pending,
                dismissed_at + 7 * DAY - 1,
            )
            .unwrap(),
        None
    );
    inbox.list_at(dismissed_at + 7 * DAY).unwrap();
    assert!(
        !folder
            .join("repeats")
            .join(format!("{}.json", done.id))
            .exists(),
        "a released key is forgotten"
    );
    let again = inbox
        .raise_with(
            finished("done:dlg_1", "Done"),
            Delivery::Pending,
            dismissed_at + 7 * DAY,
        )
        .unwrap()
        .expect("the key is raised again after the retention");

    assert_eq!(again.id, done.id);
    assert_eq!(
        inbox
            .raise_with(failed(2), Delivery::Pending, dismissed_at + 365 * DAY)
            .unwrap(),
        None,
        "a key counted on an item stays consumed"
    );
    assert!(
        folder
            .join("repeats")
            .join(format!("{counted}.json"))
            .exists()
    );
}
