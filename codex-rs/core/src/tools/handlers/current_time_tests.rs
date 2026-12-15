use chrono::NaiveDate;
use chrono::TimeZone;
use chrono::Utc;
use codex_prompts::steps::Mode;
use codex_prompts::steps::Step;
use codex_prompts::steps::step_prompt;
use pretty_assertions::assert_eq;

use super::*;

const WINDOW_LINE: &str = "It is between 00:00 and 04:00 local time.";

/// The clock's text for a local time `date` `hour`:`minute` in Shanghai.
fn clock_at(date: (i32, u32, u32), hour: u32, minute: u32) -> String {
    let local = NaiveDate::from_ymd_opt(date.0, date.1, date.2)
        .and_then(|day| day.and_hms_opt(hour, minute, 0))
        .expect("a local time");
    let utc = Utc
        .from_local_datetime(&(local - chrono::Duration::hours(8)))
        .single()
        .expect("a UTC time");
    clock_text(&CurrentTimeReminder::new(utc), local, "Asia/Shanghai")
}

/// The clock states the user's local time with its zone and UTC for reference, and, from
/// 00:00 until 04:00 local time, that the time is within that window.
#[test]
fn the_clock_states_the_local_time_and_the_day_question_window() {
    assert_eq!(
        clock_at((2026, 10, 25), 0, 30),
        "Current time: Sunday 2026-10-25 00:30 (Asia/Shanghai)\n\
         Reference UTC: 2026-10-24 16:30:00 UTC\n\
         It is between 00:00 and 04:00 local time."
    );
    assert_eq!(
        clock_at((2026, 10, 25), 9, 5),
        "Current time: Sunday 2026-10-25 09:05 (Asia/Shanghai)\n\
         Reference UTC: 2026-10-25 01:05:00 UTC"
    );
}

/// The window's edges: 23:59 is outside, 00:00 and 03:59 inside, 04:00 outside.
#[test]
fn the_day_question_window_runs_from_midnight_until_four() {
    let edges = [
        clock_at((2026, 10, 24), 23, 59),
        clock_at((2026, 10, 25), 0, 0),
        clock_at((2026, 10, 25), 3, 59),
        clock_at((2026, 10, 25), 4, 0),
    ]
    .map(|text| text.ends_with(WINDOW_LINE));
    assert_eq!(edges, [false, true, true, false]);
}

/// The schedule guidance of both thinking modes names the window as the clock states it, so the
/// model matches the two.
#[test]
fn the_schedule_guidance_names_the_clocks_window() {
    let named = format!(
        "If it says it is {}, ask which day they mean",
        day_question_window()
    );
    for mode in [Mode::Fast, Mode::Slow] {
        let prompt = step_prompt(mode, Step::Routing, &["schedule"]);
        assert!(prompt.contains(&named), "{mode:?}: {prompt}");
    }
    assert_eq!(format!("It is {}.", day_question_window()), WINDOW_LINE);
}
