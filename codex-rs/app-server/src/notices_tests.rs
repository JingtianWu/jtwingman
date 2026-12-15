use std::time::Duration;

use codex_inbox::NewItem;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc;

use super::*;
use crate::outgoing_message::OutgoingEnvelope;
use crate::outgoing_message::OutgoingMessage;

fn raise(inbox: &Inbox, key: &str) -> InboxItem {
    let item = inbox
        .raise(NewItem::new(key, ItemKind::Finished, key))
        .unwrap()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    item
}

fn titles(response: &NoticeListResponse) -> Vec<&str> {
    response
        .data
        .iter()
        .map(|notice| notice.title.as_str())
        .collect()
}

#[test]
fn the_list_pages_most_recent_first_and_can_leave_out_what_was_read() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let first = raise(&inbox, "first");
    raise(&inbox, "second");
    raise(&inbox, "third");
    inbox.mark_read(&first.id).unwrap();

    let page = list(
        &inbox,
        NoticeListParams {
            limit: Some(2),
            ..NoticeListParams::default()
        },
    )
    .unwrap();
    let rest = list(
        &inbox,
        NoticeListParams {
            cursor: page.next_cursor.clone(),
            limit: Some(2),
            ..NoticeListParams::default()
        },
    )
    .unwrap();
    let unread = list(
        &inbox,
        NoticeListParams {
            unread: true,
            ..NoticeListParams::default()
        },
    )
    .unwrap();

    assert_eq!(titles(&page), vec!["first", "third"]);
    assert_eq!(titles(&rest), vec!["second"]);
    assert_eq!(rest.next_cursor, None);
    assert_eq!(titles(&unread), vec!["third", "second"]);
    assert!(
        list(
            &inbox,
            NoticeListParams {
                cursor: Some("not a cursor".to_string()),
                ..NoticeListParams::default()
            },
        )
        .is_err()
    );
}

#[test]
fn a_notice_carries_how_it_was_delivered_whether_it_waits_and_how_often_it_happened() {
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
    inbox
        .set_delivery(&waiting.id, codex_inbox::Delivery::Unheard)
        .unwrap();
    inbox.resolve(&waiting.id).unwrap();
    let failure = |attempt: u32| {
        NewItem::new(
            format!("delegation/dlg_2/failed/{attempt}"),
            ItemKind::Failed,
            "Fix the build",
        )
    };
    inbox
        .raise_failure("delegation/dlg_2", "tests fail", failure(1))
        .unwrap();
    inbox
        .raise_failure("delegation/dlg_2", "tests fail", failure(2))
        .unwrap();

    let listed = list(&inbox, NoticeListParams::default()).unwrap();
    let mut seen: Vec<(NoticeKind, NoticeDelivery, bool, u32)> = listed
        .data
        .iter()
        .map(|notice| {
            (
                notice.kind,
                notice.delivery,
                notice.resolved,
                notice.occurrences,
            )
        })
        .collect();
    seen.sort_by_key(|(kind, ..)| *kind == NoticeKind::Failed);

    assert_eq!(
        seen,
        vec![
            (NoticeKind::Waiting, NoticeDelivery::Unheard, true, 1),
            (NoticeKind::Failed, NoticeDelivery::Pending, false, 2),
        ]
    );
}

#[tokio::test]
async fn notice_dismiss_removes_and_notifies_every_client() {
    let data = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(data.path().join("inbox"));
    let done = raise(&inbox, "done");
    let waiting = inbox
        .raise(NewItem {
            request_id: Some("req_1".to_string()),
            ..NewItem::new(
                "delegation/dlg_1/waiting/req_1",
                ItemKind::Waiting,
                "Allow the install?",
            )
        })
        .unwrap()
        .unwrap();
    let (sender, mut sent) = mpsc::channel(16);
    let _forwarder = AbortOnDropHandle::new(tokio::spawn(forward(
        inbox.clone(),
        inbox.subscribe(),
        Arc::new(OutgoingMessageSender::new(sender)),
    )));

    let response = dismiss(
        &inbox,
        NoticeDismissParams {
            ids: vec![
                waiting.id.clone(),
                done.id.clone(),
                "ntc_missing".to_string(),
            ],
        },
    )
    .unwrap();

    assert_eq!(
        response,
        NoticeDismissResponse {
            dismissed: vec![done.id.clone()],
        }
    );
    let envelope = tokio::time::timeout(Duration::from_secs(5), sent.recv())
        .await
        .expect("the removal is sent")
        .expect("an envelope");
    let OutgoingEnvelope::Broadcast {
        message: OutgoingMessage::AppServerNotification(envelope),
    } = envelope
    else {
        panic!("expected a notification to every client, got {envelope:?}");
    };
    let ServerNotification::NoticeRemoved(removed) = envelope.notification else {
        panic!("expected notice/removed, got {:?}", envelope.notification);
    };
    assert_eq!(
        removed,
        NoticeRemovedNotification {
            ids: vec![done.id.clone()],
        }
    );
    let listed = list(&inbox, NoticeListParams::default()).unwrap();
    assert_eq!(
        listed
            .data
            .iter()
            .map(|notice| (notice.id.as_str(), notice.request_id.as_deref()))
            .collect::<Vec<_>>(),
        vec![(waiting.id.as_str(), Some("req_1"))],
        "a waiting notice not yet answered stays, with its request"
    );

    let too_many = NoticeDismissParams {
        ids: (0..=codex_inbox::MAX_ITEMS)
            .map(|number| format!("ntc_{number}"))
            .collect(),
    };
    assert!(dismiss(&inbox, too_many).is_err());
    let repeated = NoticeDismissParams {
        ids: vec![waiting.id.clone(), waiting.id.clone()],
    };
    assert!(dismiss(&inbox, repeated).is_err());
}
