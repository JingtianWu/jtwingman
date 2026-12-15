use jiff::Timestamp;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::JobState;
use crate::Occurrence;
use crate::TypedCheck;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

fn ms(instant: &str) -> i64 {
    instant.parse::<Timestamp>().unwrap().as_millisecond()
}

/// Friday 2026-10-23, noon UTC.
fn now() -> i64 {
    ms("2026-10-23T12:00:00Z")
}

fn users(at_ms: i64) -> String {
    local_label(at_ms, &user_zone()).unwrap()
}

/// Knows one check, `{"kind":"standIn"}`.
struct StandInChecks;

impl CheckResolver for StandInChecks {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        // Resolving is all a request asks of a check; none runs here.
        if check["kind"] == "standIn" {
            Ok(Box::new(NeverRuns))
        } else {
            Err(format!("unknown check: {check}"))
        }
    }
}

struct NeverRuns;

impl TypedCheck for NeverRuns {
    fn run<'a>(
        &'a self,
        _state: Option<&'a Value>,
    ) -> futures::future::BoxFuture<'a, crate::CheckOutcome> {
        Box::pin(async {
            crate::CheckOutcome::Failed {
                error: "not run in these tests".to_string(),
            }
        })
    }
}

fn request(when: When, what: What) -> ScheduleRequest {
    ScheduleRequest {
        name: "Call Mum".to_string(),
        when,
        what,
    }
}

fn reminder() -> What {
    What::Reminder {
        text: "Call Mum about Sunday".to_string(),
    }
}

#[test]
fn a_reminder_at_a_local_time_is_in_the_users_zone() {
    let draft = request(
        When::At {
            at: "2030-03-14T17:00".to_string(),
        },
        What::Reminder {
            text: "  Call Mum about Sunday ".to_string(),
        },
    )
    .draft(&StandInChecks, now())
    .unwrap();

    let at_ms = local_time_ms("2030-03-14T17:00", &user_zone()).unwrap();
    assert_eq!(
        (
            draft.job.name.as_str(),
            &draft.job.schedule,
            &draft.job.payload,
            draft.job.state.next_run_at_ms,
        ),
        (
            "Call Mum",
            &Schedule::At { at_ms },
            &Payload::Reminder {
                text: "Call Mum about Sunday".to_string()
            },
            Some(at_ms),
        )
    );
    assert_eq!(draft.next_runs, vec![users(at_ms)]);
}

#[test]
fn in_and_every_take_durations() {
    for (duration, expected) in [
        ("500ms", 500),
        ("30s", 30_000),
        ("5m", 5 * MINUTE),
        ("2h", 2 * HOUR),
        ("1d", 24 * HOUR),
        ("1h30m", 90 * MINUTE),
        ("2m500ms", 2 * MINUTE + 500),
        ("1.5h", 90 * MINUTE),
        (" 10M ", 10 * MINUTE),
        // A lone bare number is milliseconds.
        ("90", 90),
    ] {
        assert_eq!(duration_ms(duration), Ok(expected), "{duration}");
    }

    let later = request(
        When::In {
            duration: "20m".to_string(),
        },
        reminder(),
    )
    .draft(&StandInChecks, now())
    .unwrap();
    assert_eq!(
        later.job.schedule,
        Schedule::At {
            at_ms: now() + 20 * MINUTE
        }
    );

    let repeating = request(
        When::Every {
            duration: "1h30m".to_string(),
        },
        reminder(),
    )
    .draft(&StandInChecks, now())
    .unwrap();
    assert_eq!(
        repeating.job.schedule,
        Schedule::Every {
            every_ms: 90 * MINUTE,
            anchor_ms: Some(now()),
        }
    );
    assert_eq!(
        repeating.next_runs,
        vec![
            users(now() + 90 * MINUTE),
            users(now() + 180 * MINUTE),
            users(now() + 270 * MINUTE),
        ]
    );
}

#[test]
fn a_cron_request_shows_its_next_three_runs() {
    // Weekdays at 9 in New York, asked at 8 on a Friday.
    let draft = request(
        When::Cron {
            expr: " 0 9 * * 1-5 ".to_string(),
            tz: Some("America/New_York".to_string()),
        },
        reminder(),
    )
    .draft(&StandInChecks, now())
    .unwrap();

    assert_eq!(
        draft.job.schedule,
        Schedule::Cron {
            expr: "0 9 * * 1-5".to_string(),
            tz: Some("America/New_York".to_string()),
        }
    );
    assert_eq!(
        draft.next_runs,
        vec![
            users(ms("2026-10-23T13:00:00Z")),
            users(ms("2026-10-26T13:00:00Z")),
            users(ms("2026-10-27T13:00:00Z")),
        ]
    );
}

#[test]
fn a_watch_request_must_resolve() {
    let watch = |check| {
        request(
            When::Every {
                duration: "15m".to_string(),
            },
            What::Watch { check },
        )
        .draft(&StandInChecks, now())
    };

    assert_eq!(
        watch(json!({ "kind": "standIn" })).map(|draft| draft.job.payload),
        Ok(Payload::Check {
            check: json!({ "kind": "standIn" })
        })
    );
    assert_eq!(
        watch(json!({ "kind": "script" })).map(|draft| draft.job.payload),
        Err(r#"not a watch JT can run: unknown check: {"kind":"script"}"#.to_string())
    );
}

#[test]
fn bad_requests_are_refused_with_the_reason() {
    let refused = |name: &str, when: When, what: What| {
        ScheduleRequest {
            name: name.to_string(),
            when,
            what,
        }
        .draft(&StandInChecks, now())
        .unwrap_err()
    };
    let every = |duration: &str| When::Every {
        duration: duration.to_string(),
    };
    let not_a_duration = |raw: &str| {
        format!("not a duration: \"{raw}\"; use values like 500ms, 30s, 5m, 2h, or 1h30m")
    };

    assert_eq!(
        refused(" ", every("1h"), reminder()),
        "a schedule needs a name"
    );
    assert_eq!(
        refused(
            "Call Mum",
            every("1h"),
            What::Reminder {
                text: " ".to_string()
            }
        ),
        "a reminder needs its words"
    );
    assert_eq!(
        refused("Build", every("1h"), What::Task { task: Value::Null }),
        "a task needs what to do"
    );
    for duration in ["soon", "1h30", "0m", "", "1.h", "-5m"] {
        assert_eq!(
            refused("Call Mum", every(duration), reminder()),
            not_a_duration(duration)
        );
    }
    assert_eq!(
        refused(
            "Call Mum",
            When::At {
                at: "2020-01-01T09:00".to_string()
            },
            reminder()
        ),
        "that time has already passed"
    );
    let zone = user_zone();
    assert_eq!(
        refused(
            "Call Mum",
            When::At {
                at: "2030-01-01T09:00+02:00".to_string()
            },
            reminder()
        ),
        format!(
            "\"2030-01-01T09:00+02:00\" in {zone}: not a local date and time, or one the clock \
             skips in that time zone"
        )
    );
    let cron = |expr: &str, tz: &str| When::Cron {
        expr: expr.to_string(),
        tz: Some(tz.to_string()),
    };
    assert!(
        refused("Call Mum", cron("61 * * * *", "UTC"), reminder())
            .starts_with("not a cron expression: ")
    );
    assert_eq!(
        refused("Call Mum", cron("0 9 * * *", "Mars/Olympus"), reminder()),
        "not an IANA time zone: Mars/Olympus"
    );
    // 02:30 on 2027-03-14 is skipped in New York, and the year allows no other.
    assert_eq!(
        refused(
            "Call Mum",
            cron("0 30 2 14 3 * 2027", "America/New_York"),
            reminder()
        ),
        "it would never run"
    );

    // A change is checked as a new schedule is.
    let change = |when| ScheduleChange {
        when: Some(when),
        ..ScheduleChange::default()
    };
    assert_eq!(
        change(every("soon")).edit(&StandInChecks, now()),
        Err(not_a_duration("soon"))
    );
    assert_eq!(
        change(every("2h")).edit(&StandInChecks, now()),
        Ok(JobEdit {
            schedule: Some(Schedule::Every {
                every_ms: 2 * HOUR,
                anchor_ms: None,
            }),
            ..JobEdit::default()
        })
    );
}

#[test]
fn summaries_list_paused_jobs_and_late_runs() {
    let hourly = request(
        When::Every {
            duration: "1h30m".to_string(),
        },
        reminder(),
    )
    .draft(&StandInChecks, now())
    .unwrap()
    .job;
    // Paused after a run that started ten minutes late.
    let paused = Job {
        enabled: false,
        state: JobState {
            last_run_at_ms: Some(now() + 100 * MINUTE),
            last_status: Some(RunStatus::Ok),
            ..hourly.state.clone()
        },
        last_occurrence: Some(Occurrence {
            due_at_ms: now() + 90 * MINUTE,
            late: true,
        }),
        ..hourly.clone()
    };
    let weekdays = Job {
        name: "Standup".to_string(),
        schedule: Schedule::Cron {
            expr: "0 9 * * 1-5".to_string(),
            tz: Some("America/New_York".to_string()),
        },
        payload: Payload::Task {
            task: json!({ "instruction": "Summarize the night's builds" }),
        },
        ..hourly
    };

    assert_eq!(
        Summary::of(&paused),
        Summary {
            id: paused.id.clone(),
            name: "Call Mum".to_string(),
            kind: JobKind::Reminder,
            paused: true,
            schedule: "every 1h 30m".to_string(),
            next_run: Some(users(now() + 90 * MINUTE)),
            last_run: Some(LastRun {
                at: users(now() + 100 * MINUTE),
                status: Some(RunStatus::Ok),
                error: None,
                late_from: Some(users(now() + 90 * MINUTE)),
            }),
        }
    );
    assert_eq!(
        (
            Summary::of(&weekdays).kind,
            Summary::of(&weekdays).paused,
            Summary::of(&weekdays).schedule,
            Summary::of(&weekdays).last_run,
        ),
        (
            JobKind::Task,
            false,
            "cron 0 9 * * 1-5 @ America/New_York".to_string(),
            None,
        )
    );
}

#[test]
fn a_repeating_schedule_runs_at_most_once_a_minute() {
    let draft = |when: When| request(when, reminder()).draft(&StandInChecks, now());
    let every = |duration: &str| When::Every {
        duration: duration.to_string(),
    };
    let cron = |expr: &str| When::Cron {
        expr: expr.to_string(),
        tz: Some("UTC".to_string()),
    };
    for duration in ["500ms", "30s", "59s", "59999"] {
        assert_eq!(
            draft(every(duration)).err(),
            Some(format!(
                "a repeating schedule runs at most once a minute: \"{duration}\" is less than a minute"
            )),
            "{duration}"
        );
    }
    for expr in ["* * * * * *", "*/30 * * * * *", "0,30 0 8 * * *"] {
        assert_eq!(
            draft(cron(expr)).err(),
            Some(format!(
                "a repeating schedule runs at most once a minute: \"{expr}\" runs more often"
            )),
            "{expr}"
        );
    }
    // Once a minute is allowed, as is a one-shot after a short wait.
    for when in [
        every("1m"),
        every("60s"),
        cron("* * * * *"),
        cron("15 * * * * *"),
        When::In {
            duration: "30s".to_string(),
        },
    ] {
        assert!(draft(when.clone()).is_ok(), "{when:?}");
    }
}
