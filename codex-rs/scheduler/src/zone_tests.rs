use jiff::Timestamp;
use pretty_assertions::assert_eq;

use super::*;

fn ms(instant: &str) -> i64 {
    instant.parse::<Timestamp>().unwrap().as_millisecond()
}

#[test]
fn local_dates_and_times_are_read_in_their_zone() {
    for (local, zone, instant) in [
        ("2026-03-23", "UTC", "2026-03-23T00:00:00Z"),
        ("2026-03-23", "Asia/Shanghai", "2026-03-22T16:00:00Z"),
        ("2026-03-23", "America/New_York", "2026-03-23T04:00:00Z"),
        ("2026-03-23t23:00:00", "Europe/Oslo", "2026-03-23T22:00:00Z"),
        ("2026-03-23T00:30:00", "Europe/Oslo", "2026-03-22T23:30:00Z"),
        ("2026-03-29T01:30:00", "Europe/Oslo", "2026-03-29T00:30:00Z"),
        ("2026-03-23T00:30:00.250", "UTC", "2026-03-23T00:30:00.250Z"),
        (
            "2026-03-23T23:00:00.123",
            "Europe/Oslo",
            "2026-03-23T22:00:00.123Z",
        ),
    ] {
        assert_eq!(
            local_time_ms(local, zone),
            Ok(ms(instant)),
            "{local} in {zone}"
        );
    }
    // A time with its own offset is not a local time.
    assert_eq!(
        local_time_ms("2026-03-23T23:00:00+02:00", "Europe/Oslo"),
        Err(LocalTimeError::NotALocalTime)
    );
    assert_eq!(
        local_time_ms("2030-01-01T09:00:00", "Invalid/Timezone"),
        Err(LocalTimeError::UnknownZone)
    );
}

#[test]
fn a_local_time_in_a_fold_is_its_first_occurrence() {
    for (local, zone, instant) in [
        ("2026-10-25T02:30:00", "Europe/Oslo", "2026-10-25T00:30:00Z"),
        (
            "2026-10-25T02:30:00.250",
            "Europe/Oslo",
            "2026-10-25T00:30:00.250Z",
        ),
        (
            "2026-11-01T01:30:00",
            "America/New_York",
            "2026-11-01T05:30:00Z",
        ),
        // A half-hour fold.
        (
            "2026-04-05T01:45:00",
            "Australia/Lord_Howe",
            "2026-04-04T14:45:00Z",
        ),
    ] {
        assert_eq!(
            local_time_ms(local, zone),
            Ok(ms(instant)),
            "{local} in {zone}"
        );
    }
}

#[test]
fn a_local_time_in_a_gap_is_refused() {
    for (local, zone) in [
        ("2026-03-29T02:30:00", "Europe/Oslo"),
        // A half-hour gap.
        ("2026-10-04T02:15:00", "Australia/Lord_Howe"),
        // Samoa skipped this whole day.
        ("2011-12-30", "Pacific/Apia"),
    ] {
        assert_eq!(
            local_time_ms(local, zone),
            Err(LocalTimeError::NotALocalTime),
            "{local} in {zone}"
        );
    }
}

#[test]
fn due_times_read_in_the_users_zone() {
    let five_pm_in_new_york = ms("2026-10-21T21:00:00Z");
    assert_eq!(
        local_label(five_pm_in_new_york, "America/New_York").as_deref(),
        Some("2026-10-21 17:00 EDT")
    );
    assert_eq!(
        local_label(five_pm_in_new_york, "Europe/Oslo").as_deref(),
        Some("2026-10-21 23:00 CEST")
    );
    assert_eq!(
        local_label(ms("2026-12-01T22:00:00Z"), "America/New_York").as_deref(),
        Some("2026-12-01 17:00 EST")
    );

    // The user's zone is the one the system names, as JT reads it for its own sense of time.
    let users = user_zone();
    if let Ok(system) = iana_time_zone::get_timezone() {
        assert_eq!(users, system);
    }
    assert!(local_label(five_pm_in_new_york, &users).is_some());
}
