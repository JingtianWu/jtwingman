use std::time::Duration;

use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::Notice;
use codex_app_server_protocol::NoticeDelivery;
use codex_app_server_protocol::NoticeKind;
use codex_app_server_protocol::NoticeListResponse;
use codex_app_server_protocol::NoticeReadResponse;
use codex_app_server_protocol::NoticeUpdatedNotification;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ScheduleListResponse;
use codex_app_server_protocol::ScheduleRunStatus;
use codex_app_server_protocol::ScheduleTiming;
use codex_app_server_protocol::ScheduledJob;
use codex_app_server_protocol::ScheduledJobKind;
use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const HOUR: i64 = 3_600_000;

#[tokio::test]
async fn notices_answer_before_any_conversation_and_reading_one_goes_to_clients() -> Result<()> {
    let codex_home = TempDir::new()?;
    let raised = Inbox::open(codex_home.path().join("inbox"))
        .raise(NewItem {
            body: "The build passes.".to_string(),
            delegation_id: Some("dlg_1".to_string()),
            conversation_id: Some("thread-1".to_string()),
            ..NewItem::new("done:dlg_1", ItemKind::Finished, "Fix the build")
        })?
        .expect("a new item");

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let listed = server.send_request("notice/list", Some(json!({}))).await?;
    let listed: NoticeListResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(listed)).await??;
    // Stored before the backend started, the item was never delivered: the inbox's listener
    // makes it unheard when it starts, with no client yet to tell.
    let waited = Inbox::open(codex_home.path().join("inbox"))
        .get(&raised.id)?
        .expect("still stored");

    let unread = Notice {
        id: raised.id.clone(),
        kind: NoticeKind::Finished,
        title: "Fix the build".to_string(),
        body: "The build passes.".to_string(),
        thread_id: Some("thread-1".to_string()),
        delegation_id: Some("dlg_1".to_string()),
        schedule_id: None,
        request_id: None,
        read: false,
        delivery: NoticeDelivery::Unheard,
        resolved: false,
        occurrences: 1,
        created_at: raised.created_at / 1000,
        updated_at: waited.updated_at / 1000,
    };
    assert_eq!(
        listed,
        NoticeListResponse {
            data: vec![unread.clone()],
            next_cursor: None,
        }
    );

    let read = server
        .send_request("notice/read", Some(json!({ "id": raised.id })))
        .await?;
    let read: NoticeReadResponse = timeout(DEFAULT_TIMEOUT, server.read_response(read)).await??;
    let updated: NoticeUpdatedNotification =
        timeout(DEFAULT_TIMEOUT, server.read_notification("notice/updated")).await??;

    let stored = Inbox::open(codex_home.path().join("inbox"))
        .get(&raised.id)?
        .expect("still stored");
    assert!(stored.read);
    assert_eq!(
        read.notice,
        Notice {
            read: true,
            updated_at: stored.updated_at / 1000,
            ..unread
        }
    );
    assert_eq!(updated.notice, read.notice);

    let unread = server
        .send_request("notice/list", Some(json!({ "unread": true })))
        .await?;
    let unread: NoticeListResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(unread)).await??;
    assert_eq!(
        unread,
        NoticeListResponse {
            data: Vec::new(),
            next_cursor: None,
        }
    );

    let missing = server
        .send_request("notice/read", Some(json!({ "id": "ntc_missing" })))
        .await?;
    timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(missing)),
    )
    .await??;
    Ok(())
}

#[tokio::test]
async fn the_scheduler_runs_a_due_job_with_no_conversation_open() -> Result<()> {
    let codex_home = TempDir::new()?;
    let now = codex_inbox::now_millis();
    // Made hourly an hour ago; its first run came due a second ago, while JT was not running.
    let made_at = now - HOUR - 1_000;
    let job = Job::new(
        "Watch the shop".to_string(),
        Schedule::Every {
            every_ms: HOUR,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "pageChange", "url": "http://127.0.0.1:9/" }),
        },
        made_at,
    );
    assert_eq!(job.state.next_run_at_ms, Some(now - 1_000));
    JobStore::new(codex_home.path().join("schedules")).save(&job)?;

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let watch = timeout(DEFAULT_TIMEOUT, async {
        loop {
            let request = server
                .send_request("schedule/list", Some(json!({})))
                .await?;
            let listed: ScheduleListResponse = server.read_response(request).await?;
            if let Some(watch) = listed.data.iter().find(|listed| listed.id == job.id)
                && watch.last_status.is_some()
            {
                return anyhow::Ok(watch.clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;

    let last_run_at = watch.last_run_at.expect("the run's time");
    assert!(last_run_at >= now / 1000);
    let next_run_at = watch.next_run_at.expect("the retry's time");
    // The retry waits two minutes from completion, which is between start and this read.
    assert!((last_run_at + 120..=codex_inbox::now_millis() / 1000 + 120).contains(&next_run_at));
    assert_eq!(
        watch,
        ScheduledJob {
            id: job.id,
            name: "Watch the shop".to_string(),
            enabled: true,
            kind: ScheduledJobKind::Watch,
            timing: ScheduleTiming::Every {
                every_seconds: 3_600,
            },
            next_run_at: Some(next_run_at),
            last_run_at: Some(last_run_at),
            // The watch ran, and its reader refused the local page without a connection.
            last_status: Some(ScheduleRunStatus::Error),
            last_error: Some(
                "http://127.0.0.1:9/ is not a public address: 127.0.0.1 is loopback".to_string(),
            ),
            created_at: made_at / 1000,
            updated_at: last_run_at,
        }
    );
    Ok(())
}

/// Rewrites the JSON record `id` of the data folder's `folder`.
fn rewrite(
    codex_home: &TempDir,
    folder: &str,
    id: &str,
    change: impl FnOnce(&mut Value),
) -> Result<()> {
    let path = codex_home.path().join(folder).join(format!("{id}.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    change(&mut record);
    std::fs::write(path, serde_json::to_vec(&record)?)?;
    Ok(())
}

/// A data folder an earlier JT left: work waiting for days, the summaries its heartbeat raised of
/// it, and that heartbeat, due again.
#[tokio::test]
async fn what_waits_is_shown_once_as_its_own_notice_with_no_summary() -> Result<()> {
    let codex_home = TempDir::new()?;
    let two_days_ago = codex_inbox::now_millis() - 48 * HOUR;
    let mut kept = Vec::new();
    {
        let inbox = Inbox::open(codex_home.path().join("inbox"));
        for (kind, title) in [
            (ItemKind::Reminder, "Call Mum"),
            (ItemKind::Failed, "Fix the build"),
            (ItemKind::Attention, "The watch paused"),
            (ItemKind::Waiting, "Allow the install?"),
            (ItemKind::Digest, "Still waiting for you"),
            (ItemKind::Digest, "Still waiting for you again"),
        ] {
            let item = inbox
                .raise(NewItem::new(title, kind, title))?
                .expect("a new item");
            rewrite(&codex_home, "inbox", &item.id, |item| {
                item["createdAt"] = json!(two_days_ago);
            })?;
            if kind != ItemKind::Digest {
                kept.push(title.to_string());
            }
        }
    }
    kept.sort();
    let heartbeat = Job {
        id: "sch_heartbeat".to_string(),
        ..Job::new(
            "Heartbeat".to_string(),
            Schedule::Every {
                every_ms: HOUR / 2,
                anchor_ms: None,
            },
            Payload::Reminder {
                text: String::new(),
            },
            two_days_ago,
        )
    };
    let call = Job::new(
        "Water the plants".to_string(),
        Schedule::At {
            at_ms: codex_inbox::now_millis() + HOUR,
        },
        Payload::Reminder {
            text: "Water the plants".to_string(),
        },
        two_days_ago,
    );
    let schedules = JobStore::new(codex_home.path().join("schedules"));
    schedules.add(&heartbeat)?;
    schedules.add(&call)?;
    rewrite(&codex_home, "schedules", &heartbeat.id, |job| {
        job["payload"] = json!({ "kind": "sweep" });
    })?;

    for _start in 0..2 {
        let mut server = TestAppServer::builder()
            .with_codex_home(codex_home.path())
            .without_auto_env()
            .build_initialized_with_timeout(DEFAULT_TIMEOUT)
            .await?;
        // Time for the scheduler's first look, which runs what came due while JT was off.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let listed = server.send_request("notice/list", Some(json!({}))).await?;
        let listed: NoticeListResponse =
            timeout(DEFAULT_TIMEOUT, server.read_response(listed)).await??;
        let mut titles: Vec<String> = listed.data.into_iter().map(|notice| notice.title).collect();
        titles.sort();
        assert_eq!(titles, kept);

        let jobs = server
            .send_request("schedule/list", Some(json!({})))
            .await?;
        let jobs: ScheduleListResponse =
            timeout(DEFAULT_TIMEOUT, server.read_response(jobs)).await??;
        assert_eq!(
            jobs.data
                .into_iter()
                .map(|job| job.name)
                .collect::<Vec<_>>(),
            vec!["Water the plants".to_string()]
        );
    }
    Ok(())
}
