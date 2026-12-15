use jiff::Timestamp;
use pretty_assertions::assert_eq;

use super::*;
use crate::Schedule;
use crate::next_run_at;

fn at(instant: &str) -> Timestamp {
    instant.parse().unwrap()
}

/// When `expr` in the zone `tz` next runs after `now`.
fn next_run(expr: &str, tz: &str, now: &str) -> Option<Timestamp> {
    CronSchedule::new(expr, Some(tz))
        .unwrap()
        .next_after(at(now).as_millisecond())
        .map(|next| Timestamp::from_millisecond(next).unwrap())
}

/// One test per daylight-saving case: in `tz`, `expr` next runs after `now` at `next`.
macro_rules! next_runs {
    ($($name:ident: $tz:literal, $expr:literal, $now:literal => $next:expr;)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(next_run($expr, $tz, $now), $next.map(at));
            }
        )*
    };
}

next_runs! {
    new_york_repeated_hour_retains_the_later_same_day_reminder:
        "America/New_York", "30 1,3 * * *", "2026-11-01T06:15:00Z" => Some("2026-11-01T08:30:00Z");
    new_york_repeated_hour_retains_six_field_reminders:
        "America/New_York", "15 30 1,3 * * *", "2026-11-01T06:15:00Z" => Some("2026-11-01T08:30:15Z");
    new_york_repeated_hour_skips_duplicate_per_minute_occurrences:
        "America/New_York", "* * * * *", "2026-11-01T06:15:00Z" => Some("2026-11-01T07:00:00Z");
    new_york_repeated_hour_skips_duplicate_per_second_occurrences:
        "America/New_York", "* * * * * *", "2026-11-01T06:15:00Z" => Some("2026-11-01T07:00:00Z");
    oslo_repeated_hour_retains_the_later_same_day_reminder:
        "Europe/Oslo", "30 2,4 * * *", "2026-10-25T01:15:00Z" => Some("2026-10-25T03:30:00Z");
    lord_howe_schedules_the_first_occurrence_of_a_half_hour_fold:
        "Australia/Lord_Howe", "45 1 * * *", "2026-04-04T14:40:00Z" => Some("2026-04-04T14:45:00Z");
    lord_howe_repeated_half_hour_retains_the_later_same_day_reminder:
        "Australia/Lord_Howe", "45 1,2 * * *", "2026-04-04T15:10:00Z" => Some("2026-04-04T16:15:00Z");
    lord_howe_repeated_half_hour_skips_duplicate_per_second_occurrences:
        "Australia/Lord_Howe", "* * * * * *", "2026-04-04T15:10:00Z" => Some("2026-04-04T15:30:00Z");
    new_york_skips_a_nonexistent_spring_forward_reminder:
        "America/New_York", "30 2 * * *", "2027-03-14T06:45:00Z" => Some("2027-03-15T06:30:00Z");
    new_york_never_runs_a_reminder_from_its_spring_forward_gap:
        "America/New_York", "30 2 * * *", "2027-03-14T07:10:00Z" => Some("2027-03-15T06:30:00Z");
    new_york_keeps_the_valid_occurrence_before_its_spring_forward_gap:
        "America/New_York", "45 1,2,3 * * *", "2027-03-14T07:05:00Z" => Some("2027-03-14T07:45:00Z");
    new_york_keeps_six_field_occurrences_before_its_spring_forward_gap:
        "America/New_York", "15 45 1,2,3 * * *", "2027-03-14T07:05:00Z" => Some("2027-03-14T07:45:15Z");
    new_york_keeps_the_final_matching_second_before_its_spring_forward_gap:
        "America/New_York", "59 59 1,2,3 * * *", "2027-03-14T07:05:00Z" => Some("2027-03-14T07:59:59Z");
    new_york_preserves_the_final_valid_second_before_a_spring_forward_gap:
        "America/New_York", "59 59 1,2 * * *", "2027-03-14T07:05:00Z" => Some("2027-03-15T05:59:59Z");
    oslo_skips_a_nonexistent_spring_forward_reminder:
        "Europe/Oslo", "30 2 * * *", "2026-03-29T00:45:00Z" => Some("2026-03-30T00:30:00Z");
    lord_howe_keeps_the_valid_boundary_after_its_half_hour_spring_gap:
        "Australia/Lord_Howe", "15,30 2 * * *", "2026-10-03T15:20:00Z" => Some("2026-10-03T15:30:00Z");
    lord_howe_keeps_a_valid_later_occurrence_after_its_half_hour_spring_gap:
        "Australia/Lord_Howe", "15,35 2 * * *", "2026-10-03T15:20:00Z" => Some("2026-10-03T15:35:00Z");
    lord_howe_never_runs_a_reminder_from_its_half_hour_spring_gap:
        "Australia/Lord_Howe", "15 2 * * *", "2026-10-03T15:32:00Z" => Some("2026-10-04T15:15:00Z");
    lord_howe_keeps_the_valid_occurrence_before_its_half_hour_spring_gap:
        "Australia/Lord_Howe", "15,45 1,2 * * *", "2026-10-03T15:35:00Z" => Some("2026-10-03T15:45:00Z");
    lord_howe_keeps_six_field_occurrences_before_its_half_hour_spring_gap:
        "Australia/Lord_Howe", "10 15,45 1,2 * * *", "2026-10-03T15:35:00Z" => Some("2026-10-03T15:45:10Z");
    antarctica_schedules_the_first_occurrence_of_a_two_hour_fold:
        "Antarctica/Troll", "0 2 * * *", "2026-10-24T23:30:00Z" => Some("2026-10-25T00:00:00Z");
    antarctica_skips_every_repeated_occurrence_in_a_two_hour_fold:
        "Antarctica/Troll", "0 1,2,4 * * *", "2026-10-25T01:30:00Z" => Some("2026-10-25T04:00:00Z");
    antarctica_skips_duplicate_per_second_occurrences_in_a_two_hour_fold:
        "Antarctica/Troll", "* * * * * *", "2026-10-25T01:30:00.250Z" => Some("2026-10-25T03:00:00Z");
    antarctica_keeps_the_valid_reminder_after_its_two_hour_spring_gap:
        "Antarctica/Troll", "30 2,3 * * *", "2026-03-29T00:30:00Z" => Some("2026-03-29T01:30:00Z");
    antarctica_keeps_the_valid_occurrence_before_its_two_hour_spring_gap:
        "Antarctica/Troll", "45 0,1,2,3,4 * * *", "2026-03-29T01:10:00Z" => Some("2026-03-29T01:45:00Z");
    antarctica_keeps_six_field_occurrences_before_its_two_hour_spring_gap:
        "Antarctica/Troll", "15 45 0,1,2,3,4 * * *", "2026-03-29T01:10:00Z" => Some("2026-03-29T01:45:15Z");
    new_york_skips_a_nonexistent_annual_reminder_after_multiple_offset_changes:
        "America/New_York", "30 2 14 3 *", "2026-07-01T00:00:00Z" => Some("2028-03-14T06:30:00Z");
    new_york_skips_a_nonexistent_historical_annual_reminder:
        "America/New_York", "30 2 8 3 *", "2026-07-01T00:00:00Z" => Some("2027-03-08T07:30:00Z");
    moscow_keeps_valid_annual_reminders_beyond_multiple_historical_rule_changes:
        "Europe/Moscow", "30 2 * 3 SUN#L", "2007-03-01T00:00:00Z" => Some("2012-03-24T22:30:00Z");
    skips_nonexistent_future_occurrences:
        "America/New_York", "30 2 * 3 SUN#2", "2026-01-01T00:00:00Z" => None::<&str>;
    skips_nonexistent_future_occurrences_with_seconds:
        "America/New_York", "0 30 2 * 3 SUN#2", "2026-01-01T00:00:00Z" => None::<&str>;
    never_spills_a_nonexistent_year_limited_reminder_into_another_year:
        "America/New_York", "0 30 2 14 3 * 2027", "2026-07-01T00:00:00Z" => None::<&str>;
    a_year_limited_reminder_already_run_in_its_repeated_hour_does_not_run_again:
        "America/New_York", "0 30 1 1 11 * 2026", "2026-11-01T06:15:00Z" => None::<&str>;
}

#[test]
fn cron_next_runs_in_the_jobs_time_zone() {
    // Saturday 2025-12-13: the next Wednesday at 09:00 in Los Angeles is 17:00 UTC.
    assert_eq!(
        next_run("0 9 * * 3", "America/Los_Angeles", "2025-12-13T00:00:00Z"),
        Some(at("2025-12-17T17:00:00Z"))
    );
}

#[test]
fn cron_does_not_roll_back_a_year() {
    // 08:00 in Shanghai: the next 08:00 is the following day, not a past year.
    assert_eq!(
        next_run("0 8 * * *", "Asia/Shanghai", "2026-03-01T00:00:00Z"),
        Some(at("2026-03-02T00:00:00Z"))
    );
}

#[test]
fn a_cron_run_does_not_come_due_again_in_its_second() {
    let noon = "0 0 12 * * *";
    for now in [
        "2026-02-08T12:00:00Z",
        "2026-02-08T12:00:00.021Z",
        "2026-02-08T12:00:00.999Z",
        "2026-02-08T12:00:01Z",
    ] {
        assert_eq!(
            next_run(noon, "UTC", now),
            Some(at("2026-02-09T12:00:00Z")),
            "{now}"
        );
    }
    assert_eq!(
        next_run(noon, "UTC", "2026-02-08T11:59:59.500Z"),
        Some(at("2026-02-08T12:00:00Z"))
    );
}

#[test]
fn day_of_month_and_day_of_week_match_either() {
    // Tuesday 2026-10-13: "the 15th or a Monday" runs on Thursday the 15th, then Monday the 19th.
    let either = |now| next_run("0 9 15 * 1", "UTC", now);
    assert_eq!(
        either("2026-10-13T10:00:00Z"),
        Some(at("2026-10-15T09:00:00Z"))
    );
    assert_eq!(
        either("2026-10-15T10:00:00Z"),
        Some(at("2026-10-19T09:00:00Z"))
    );
    // `+` asks for both: the next 15th that is a Monday.
    assert_eq!(
        next_run("0 9 15 * +1", "UTC", "2026-10-13T10:00:00Z"),
        Some(at("2027-02-15T09:00:00Z"))
    );
}

#[test]
fn a_cron_job_without_a_zone_uses_the_users_zone() {
    let now = at("2026-10-21T16:00:00Z").as_millisecond();
    let daily = |tz| Schedule::Cron {
        expr: "0 9 * * *".to_string(),
        tz,
    };

    assert_eq!(
        next_run_at(&daily(None), now),
        next_run_at(&daily(Some(user_zone())), now)
    );
    assert!(next_run_at(&daily(None), now).is_some());
}

#[test]
fn bad_expressions_and_zones_have_no_next_run() {
    let now = at("2026-10-21T16:00:00Z").as_millisecond();
    let cron = |expr: &str, tz: &str| Schedule::Cron {
        expr: expr.to_string(),
        tz: Some(tz.to_string()),
    };

    assert_eq!(next_run_at(&cron("61 * * * *", "UTC"), now), None);
    assert_eq!(next_run_at(&cron("0 9 * * *", "Mars/Olympus"), now), None);
    assert!(CronSchedule::new("0 9 * * *", Some("Mars/Olympus")).is_err());
}
