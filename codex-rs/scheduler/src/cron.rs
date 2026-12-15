//! Cron expressions and when one next runs in its IANA time zone. The expression matches the
//! zone's wall clock: a time the clock skips never runs, and a time the clock shows twice runs
//! once, at its first occurrence, so nothing runs again while the clock goes back over times
//! that already passed.

use croner::Cron;
use croner::parser::CronParser;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::zone::first_instant;
use crate::zone::user_zone;

/// A cron expression (five fields, or six with seconds first, with an optional year last) in
/// its time zone. Day of month and day of week match either, unless day of week starts with `+`.
pub struct CronSchedule {
    cron: Cron,
    zone: TimeZone,
}

impl CronSchedule {
    /// `expr` in the IANA zone `tz`, the user's when none; an error says why either is not one.
    pub fn new(expr: &str, tz: Option<&str>) -> Result<Self, String> {
        let cron = CronParser::new()
            .parse(expr)
            .map_err(|error| format!("not a cron expression: {error}"))?;
        let name = tz
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(user_zone, str::to_string);
        let zone = TimeZone::get(&name).map_err(|_| format!("not an IANA time zone: {name}"))?;
        Ok(Self { cron, zone })
    }

    /// The first run after `now_ms`, in Unix milliseconds; none when there is no more.
    pub fn next_after(&self, now_ms: i64) -> Option<i64> {
        let now = Timestamp::from_millisecond(now_ms).ok()?;
        // The search starts at the wall clock's current second; a run in it has already begun.
        let mut wall = now
            .to_zoned(self.zone.clone())
            .datetime()
            .with()
            .subsec_nanosecond(0)
            .build()
            .ok()?;
        let mut inclusive = true;
        loop {
            let matched = self.cron.find_next_occurrence(&wall, inclusive).ok()?;
            if let Some(first) = first_instant(&self.zone, matched)
                && first > now
            {
                return Some(first.as_millisecond());
            }
            wall = matched;
            inclusive = false;
        }
    }
}

#[cfg(test)]
#[path = "cron_tests.rs"]
mod tests;
