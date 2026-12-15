use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

const MINUTE: i64 = 60_000;
const MADE_AT: i64 = 1_700_000_000_000;

fn watch(name: &str, schedule: Schedule) -> Job {
    Job::new(
        name.to_string(),
        schedule,
        Payload::Check {
            check: json!({ "kind": "pageChange", "url": "https://example.com" }),
        },
        MADE_AT,
    )
}

/// Once, `after` the jobs were made.
fn at(after: i64) -> Schedule {
    Schedule::At {
        at_ms: MADE_AT + after,
    }
}

/// A scheduler on a data folder holding `jobs`; its timer is not started.
fn scheduler_with(jobs: &[Job]) -> (tempfile::TempDir, Scheduler) {
    let data = tempfile::tempdir().expect("data folder");
    let store = JobStore::new(data.path().join("schedules"));
    for job in jobs {
        store.save(job).expect("save");
    }
    let scheduler = Scheduler::new(
        store,
        Arc::new(SystemClock),
        Arc::new(WatchChecks),
        Inbox::open(data.path().join("inbox")),
    );
    (data, scheduler)
}

fn names(page: &ScheduleListResponse) -> Vec<&str> {
    page.data.iter().map(|job| job.name.as_str()).collect()
}

#[test]
fn the_list_pages_the_soonest_first_and_what_will_not_run_last() {
    let hourly = watch(
        "Every hour",
        Schedule::Every {
            every_ms: 60 * MINUTE,
            anchor_ms: None,
        },
    );
    let once = watch("In ten minutes", at(10 * MINUTE));
    let weekdays = watch(
        "Weekdays at 8",
        Schedule::Cron {
            expr: "0 8 * * 1-5".to_string(),
            tz: Some("America/New_York".to_string()),
        },
    );
    let (_data, scheduler) = scheduler_with(&[weekdays, hourly, once.clone()]);

    let first = list(
        &scheduler,
        ScheduleListParams {
            limit: Some(2),
            ..Default::default()
        },
    )
    .expect("first page");
    let rest = list(
        &scheduler,
        ScheduleListParams {
            cursor: first.next_cursor.clone(),
            limit: Some(2),
        },
    )
    .expect("second page");

    assert_eq!(names(&first), vec!["In ten minutes", "Every hour"]);
    assert_eq!(names(&rest), vec!["Weekdays at 8"]);
    assert_eq!(rest.next_cursor, None);
    // Times are Unix seconds.
    assert_eq!(
        first.data[0],
        ScheduledJob {
            id: once.id,
            name: "In ten minutes".to_string(),
            enabled: true,
            kind: ScheduledJobKind::Watch,
            timing: ScheduleTiming::At { at: 1_700_000_600 },
            next_run_at: Some(1_700_000_600),
            last_run_at: None,
            last_status: None,
            last_error: None,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        }
    );
    assert_eq!(
        (&first.data[1].timing, first.data[1].next_run_at),
        (
            &ScheduleTiming::Every {
                every_seconds: 3_600
            },
            Some(1_700_003_600)
        )
    );
    assert_eq!(
        (&rest.data[0].timing, rest.data[0].next_run_at),
        (
            &ScheduleTiming::Cron {
                expr: "0 8 * * 1-5".to_string(),
                tz: Some("America/New_York".to_string()),
            },
            // Made Tuesday 2023-11-14 17:13 EST: next Wednesday 08:00 EST, 13:00 UTC.
            Some(1_700_053_200)
        )
    );
    assert!(
        list(
            &scheduler,
            ScheduleListParams {
                cursor: Some("not a cursor".to_string()),
                ..Default::default()
            },
        )
        .is_err()
    );
}

#[test]
fn a_job_that_runs_between_pages_skips_none_of_the_rest() {
    let first_job = watch("First", at(MINUTE));
    let (data, scheduler) = scheduler_with(&[
        first_job.clone(),
        watch("Second", at(2 * MINUTE)),
        watch("Third", at(3 * MINUTE)),
    ]);
    let first = list(
        &scheduler,
        ScheduleListParams {
            limit: Some(1),
            ..Default::default()
        },
    )
    .expect("first page");
    assert_eq!(names(&first), vec!["First"]);

    // The first job runs, and its next run moves after the others.
    let mut ran = first_job;
    ran.state.next_run_at_ms = Some(MADE_AT + 4 * MINUTE);
    JobStore::new(data.path().join("schedules"))
        .save(&ran)
        .expect("save the run");
    let rest = list(
        &scheduler,
        ScheduleListParams {
            cursor: first.next_cursor,
            ..Default::default()
        },
    )
    .expect("the rest");

    assert_eq!(names(&rest), vec!["Second", "Third", "First"]);
    assert_eq!(rest.next_cursor, None);
}

#[test]
fn schedule_list_shows_reminders_and_tasks() {
    let reminder = Job::new(
        "Call Mum".to_string(),
        at(10 * MINUTE),
        Payload::Reminder {
            text: "Call Mum about Sunday".to_string(),
        },
        MADE_AT,
    );
    let task = Job::new(
        "Check the build".to_string(),
        at(20 * MINUTE),
        Payload::Task {
            task: json!({ "instruction": "Run the tests" }),
        },
        MADE_AT,
    );
    let (_data, scheduler) = scheduler_with(&[task, reminder]);

    let listed = list(&scheduler, ScheduleListParams::default()).expect("the list");

    assert_eq!(
        listed
            .data
            .iter()
            .map(|job| (job.name.as_str(), job.kind))
            .collect::<Vec<_>>(),
        vec![
            ("Call Mum", ScheduledJobKind::Reminder),
            ("Check the build", ScheduledJobKind::Task),
        ]
    );
}
