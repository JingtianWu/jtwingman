//! Time zones: the user's, a local date and time read in a zone, and times written as a zone's
//! clock shows them.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::civil::Time;
use jiff::fmt::temporal::Pieces;
use jiff::tz::AmbiguousOffset;
use jiff::tz::TimeZone;

/// The zone JT reads times in when the system names none.
const FALLBACK_ZONE: &str = "Etc/UTC";

/// Why a local date and time names no instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalTimeError {
    /// The zone is not an IANA time zone.
    UnknownZone,
    /// Not a date and time without an offset, or one the zone's clock skips.
    NotALocalTime,
}

impl std::fmt::Display for LocalTimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownZone => "not an IANA time zone",
            Self::NotALocalTime => {
                "not a local date and time, or one the clock skips in that time zone"
            }
        })
    }
}

impl std::error::Error for LocalTimeError {}

/// The user's IANA time zone, as JT reads it from the system.
pub fn user_zone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| FALLBACK_ZONE.to_string())
}

/// The instant, in Unix milliseconds, that `local`, a date and optional time written with no
/// offset, names in the IANA zone `zone`. A time the clock shows twice names its first
/// occurrence; a time the clock skips names none.
pub fn local_time_ms(local: &str, zone: &str) -> Result<i64, LocalTimeError> {
    let zone = TimeZone::get(zone).map_err(|_| LocalTimeError::UnknownZone)?;
    let pieces = Pieces::parse(local).map_err(|_| LocalTimeError::NotALocalTime)?;
    if pieces.offset().is_some() || pieces.time_zone_annotation().is_some() {
        return Err(LocalTimeError::NotALocalTime);
    }
    let wall = pieces
        .date()
        .to_datetime(pieces.time().unwrap_or(Time::midnight()));
    first_instant(&zone, wall)
        .map(Timestamp::as_millisecond)
        .ok_or(LocalTimeError::NotALocalTime)
}

/// `at_ms` as the clock in the IANA zone `zone` shows it, written `2026-10-21 17:00 EDT`; none
/// when the zone is unknown or the time out of range.
pub fn local_label(at_ms: i64, zone: &str) -> Option<String> {
    let zone = TimeZone::get(zone).ok()?;
    let at = Timestamp::from_millisecond(at_ms).ok()?.to_zoned(zone);
    jiff::fmt::strtime::format("%Y-%m-%d %H:%M %Z", &at).ok()
}

/// The first instant `zone`'s clock shows `wall`; none when the clock skips it.
pub(crate) fn first_instant(zone: &TimeZone, wall: DateTime) -> Option<Timestamp> {
    let offset = match zone.to_ambiguous_timestamp(wall).offset() {
        AmbiguousOffset::Unambiguous { offset } | AmbiguousOffset::Fold { before: offset, .. } => {
            offset
        }
        AmbiguousOffset::Gap { .. } => return None,
    };
    offset.to_timestamp(wall).ok()
}

#[cfg(test)]
#[path = "zone_tests.rs"]
mod tests;
