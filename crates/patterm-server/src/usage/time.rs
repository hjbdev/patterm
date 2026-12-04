//! Instants as milliseconds since the epoch, as the TypeScript server's
//! usage maths used them, and the server's local calendar days.

use laravel::time::{Timestamp, ToSpan, tz::TimeZone};

/// An ISO time as JavaScript's `Date.parse` reads it, in milliseconds.
pub fn parse_ms(text: &str) -> Option<i64> {
    text.parse::<Timestamp>()
        .ok()
        .map(Timestamp::as_millisecond)
}

/// Milliseconds as `toISOString` writes them.
pub fn iso_ms(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map_or_else(|_| String::new(), crate::time::iso)
}

pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// The last `days` days on the server's local calendar, ending today: when
/// the first starts, and each day as YYYY-MM-DD.
pub struct DayRange {
    pub since: String,
    pub days: u32,
    pub day_keys: Vec<String>,
}

pub fn day_range(days: u32, now: i64) -> DayRange {
    let zone = TimeZone::system();
    let today = Timestamp::from_millisecond(now)
        .unwrap_or_else(|_| Timestamp::now())
        .to_zoned_datetime(zone.clone())
        .date();
    let first = today
        .checked_sub(i64::from(days.saturating_sub(1)).days())
        .unwrap_or(today);
    let day_keys = (0..days)
        .filter_map(|offset| first.checked_add(i64::from(offset).days()).ok())
        .map(|day| day.to_string())
        .collect();
    let since = first
        .to_zoned_datetime(zone)
        .map_or_else(|_| iso_ms(now), |start| crate::time::iso(start.timestamp()));
    DayRange {
        since,
        days,
        day_keys,
    }
}
