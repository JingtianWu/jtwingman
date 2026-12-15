use std::time::Duration;

use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::NoticeDelivery;
use codex_app_server_protocol::NoticeListResponse;
use codex_app_server_protocol::NoticeReadResponse;
use codex_app_server_protocol::NoticeRemovedNotification;
use codex_app_server_protocol::NoticeUpdatedNotification;
use codex_app_server_protocol::RequestId;
use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DAY: i64 = 24 * 60 * 60;

/// An item stored before the backend starts.
fn raise(codex_home: &TempDir, key: &str, kind: ItemKind) -> Result<InboxItem> {
    Ok(Inbox::open(codex_home.path().join("inbox"))
        .raise(NewItem::new(key, kind, key))?
        .expect("a new item"))
}

async fn start(codex_home: &TempDir) -> Result<TestAppServer> {
    TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await
}

async fn list(server: &mut TestAppServer) -> Result<NoticeListResponse> {
    let request = server.send_request("notice/list", Some(json!({}))).await?;
    timeout(DEFAULT_TIMEOUT, server.read_response(request)).await?
}

async fn snooze(server: &mut TestAppServer, id: &str, until: i64) -> Result<Value> {
    let request = server
        .send_request("notice/snooze", Some(json!({ "id": id, "until": until })))
        .await?;
    timeout(DEFAULT_TIMEOUT, server.read_response(request)).await?
}

fn now() -> i64 {
    codex_inbox::now_millis() / 1000
}

#[tokio::test]
async fn a_snoozed_notice_leaves_the_list_and_is_announced_again_at_its_time() -> Result<()> {
    let codex_home = TempDir::new()?;
    let reminder = raise(&codex_home, "Call Mum", ItemKind::Reminder)?;
    let mut server = start(&codex_home).await?;
    let read = server
        .send_request("notice/read", Some(json!({ "id": reminder.id })))
        .await?;
    let _: NoticeReadResponse = timeout(DEFAULT_TIMEOUT, server.read_response(read)).await??;
    let _: NoticeUpdatedNotification =
        timeout(DEFAULT_TIMEOUT, server.read_notification("notice/updated")).await??;

    let until = now() + 3;
    let snoozed = snooze(&mut server, &reminder.id, until).await?;
    let removed: NoticeRemovedNotification =
        timeout(DEFAULT_TIMEOUT, server.read_notification("notice/removed")).await??;
    let while_snoozed = list(&mut server).await?;

    assert_eq!(snoozed, json!({ "id": reminder.id, "until": until }));
    assert_eq!(removed.ids, vec![reminder.id.clone()]);
    assert_eq!(while_snoozed.data, Vec::new());

    // It comes back the way a new item arrives: unread and pending, then unheard, which the
    // page posts as a notification.
    let mut arrivals = Vec::new();
    for _ in 0..2 {
        let updated: NoticeUpdatedNotification =
            timeout(DEFAULT_TIMEOUT, server.read_notification("notice/updated")).await??;
        assert!(now() >= until);
        arrivals.push((
            updated.notice.id,
            updated.notice.read,
            updated.notice.delivery,
        ));
    }
    assert_eq!(
        arrivals,
        vec![
            (reminder.id.clone(), false, NoticeDelivery::Pending),
            (reminder.id.clone(), false, NoticeDelivery::Unheard),
        ]
    );
    let back = list(&mut server).await?;
    assert_eq!(
        back.data
            .iter()
            .map(|notice| (notice.id.as_str(), notice.read))
            .collect::<Vec<_>>(),
        vec![(reminder.id.as_str(), false)]
    );
    Ok(())
}

#[tokio::test]
async fn a_snooze_missed_while_jt_was_off_ends_once_at_the_next_start() -> Result<()> {
    let codex_home = TempDir::new()?;
    let reminder = raise(&codex_home, "Call Mum", ItemKind::Reminder)?;
    let mut server = start(&codex_home).await?;
    let until = now() + 5;
    snooze(&mut server, &reminder.id, until).await?;
    drop(server);

    // Started again before the time, JT still holds it.
    let mut server = start(&codex_home).await?;
    if now() < until {
        assert_eq!(list(&mut server).await?.data, Vec::new());
    }
    drop(server);
    while now() <= until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let mut server = start(&codex_home).await?;
    let returned = timeout(DEFAULT_TIMEOUT, async {
        loop {
            if let Some(notice) = list(&mut server).await?.data.pop()
                && notice.delivery == NoticeDelivery::Unheard
            {
                return anyhow::Ok(notice);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(
        (returned.id.as_str(), returned.read),
        (reminder.id.as_str(), false)
    );
    let read = server
        .send_request("notice/read", Some(json!({ "id": reminder.id })))
        .await?;
    let read: NoticeReadResponse = timeout(DEFAULT_TIMEOUT, server.read_response(read)).await??;
    drop(server);

    // The next start finds nothing more to bring back.
    let mut server = start(&codex_home).await?;
    assert_eq!(list(&mut server).await?.data, vec![read.notice]);
    Ok(())
}

#[tokio::test]
async fn a_snooze_jt_cannot_keep_is_refused_with_the_reason() -> Result<()> {
    let codex_home = TempDir::new()?;
    let reminder = raise(&codex_home, "Call Mum", ItemKind::Reminder)?;
    let waiting = raise(&codex_home, "Allow the install?", ItemKind::Waiting)?;
    let mut server = start(&codex_home).await?;
    let soon = now() + 60;
    let mut refusals = Vec::new();
    for (id, until) in [
        ("ntc_missing", soon),
        (waiting.id.as_str(), soon),
        (reminder.id.as_str(), now() - 1),
        (reminder.id.as_str(), now() + 31 * DAY),
    ] {
        let request = server
            .send_request("notice/snooze", Some(json!({ "id": id, "until": until })))
            .await?;
        let refused = timeout(
            DEFAULT_TIMEOUT,
            server.read_stream_until_error_message(RequestId::Integer(request)),
        )
        .await??;
        refusals.push(refused.error.message);
    }

    assert_eq!(
        refusals,
        vec![
            "no notice ntc_missing".to_string(),
            format!(
                "notice {} waits for the user's answer and cannot be snoozed",
                waiting.id
            ),
            "a notice can only be snoozed until a time still to come".to_string(),
            "a notice can be snoozed for at most 30 days".to_string(),
        ]
    );
    assert_eq!(list(&mut server).await?.data.len(), 2);
    Ok(())
}
