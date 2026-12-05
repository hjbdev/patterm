//! Routine schedules are local wall-clock times in an IANA time zone, so
//! 16:30 stays 16:30 across daylight-saving changes. Days use JavaScript's
//! numbering: 0 is Sunday. A one-off sets `run_at`, an instant, and ignores
//! days. Times are Unix milliseconds, as the TypeScript server's were.

use std::sync::LazyLock;

use jiff::Timestamp;
use jiff::civil;
use jiff::fmt::temporal::{Pieces, PiecesOffset};
use jiff::tz::{Offset, TimeZone};
use regex::Regex;

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

static TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([01]\d|2[0-3]):[0-5]\d$").expect("time pattern"));
/// An offset zone, which `Intl` accepts beside IANA names.
static OFFSET_ZONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([+-])(\d{2})(?::?(\d{2}))?$").expect("offset pattern"));
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*(date|weekday|since|last_run_at)\s*\}\}").expect("placeholder pattern")
});

/// When a routine runs.
#[derive(Clone, Copy, Debug)]
pub struct Schedule<'a> {
    pub days: &'a [i64],
    pub time: &'a str,
    pub timezone: &'a str,
    pub run_at: Option<&'a str>,
}

/// `HH:MM` in 24-hour time.
pub fn is_time(text: &str) -> bool {
    TIME.is_match(text)
}

/// The zone `name` names, as `Intl.DateTimeFormat` reads it: an IANA name
/// in any case, or an offset such as `+01:00`.
pub fn zone(name: &str) -> Option<TimeZone> {
    if let Some(offset) = OFFSET_ZONE.captures(name) {
        let hours: i32 = offset[2].parse().ok()?;
        let minutes: i32 = offset.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
        if hours > 23 || minutes > 59 {
            return None;
        }
        let sign = if &offset[1] == "-" { -1 } else { 1 };
        return Offset::from_seconds(sign * (hours * 3_600 + minutes * 60))
            .ok()
            .map(TimeZone::fixed);
    }
    if name.is_empty() {
        return None;
    }
    TimeZone::get(name).ok()
}

/// The server's zone, as the TypeScript server's `Intl` default named it.
pub fn default_zone() -> String {
    std::env::var("TZ")
        .ok()
        .map(|name| name.trim_start_matches(':').to_owned())
        .filter(|name| zone(name).is_some())
        .or_else(|| {
            TimeZone::try_system()
                .ok()
                .and_then(|system| system.iana_name().map(str::to_owned))
        })
        .unwrap_or_else(|| "UTC".to_owned())
}

/// The first run strictly after `after`, or `None` when no day is chosen,
/// the time doesn't read, or a one-off's time has passed.
pub fn next_run(schedule: Schedule<'_>, after: i64) -> Option<i64> {
    if let Some(run_at) = schedule.run_at.filter(|run_at| !run_at.is_empty()) {
        return parse_iso(run_at).filter(|at| *at > after);
    }
    if schedule.days.is_empty() || !is_time(schedule.time) {
        return None;
    }
    let zone = zone(schedule.timezone)?;
    let (hours, minutes) = hours_minutes(schedule.time)?;
    let today = Timestamp::from_millisecond(after)
        .ok()?
        .to_zoned_datetime(zone.clone());
    let start = today.date();
    for offset in 0..=7 {
        let day = start
            .checked_add(jiff::Span::new().days(offset))
            .ok()?;
        let weekday = i64::from(day.weekday().to_sunday_zero_offset());
        if !schedule.days.contains(&weekday) {
            continue;
        }
        let at = zoned_to_utc(day, hours, minutes, &zone)?;
        if at > after {
            return Some(at);
        }
    }
    None
}

/// The values a run's prompt fills in.
#[derive(Clone, Copy, Debug)]
pub struct PromptValues<'a> {
    pub scheduled_for: i64,
    pub timezone: &'a str,
    pub last_run_at: Option<i64>,
    pub since: Option<i64>,
}

/// Fills `{{date}}`, `{{weekday}}`, `{{since}}` and `{{last_run_at}}`. A
/// first run has no previous run, so both of those fall back to the start
/// of that day.
pub fn render_prompt(template: &str, values: PromptValues<'_>) -> String {
    let Some(zone) = zone(values.timezone) else {
        return template.to_owned();
    };
    let Ok(scheduled) = Timestamp::from_millisecond(values.scheduled_for) else {
        return template.to_owned();
    };
    let today = scheduled.to_zoned_datetime(zone.clone());
    let date = format!(
        "{}-{:02}-{:02}",
        today.year(),
        today.month(),
        today.day()
    );
    let start_of_day = format!("{date} 00:00");
    let local = |at: Option<i64>| {
        at.and_then(|at| format_in(at, &zone))
            .unwrap_or_else(|| start_of_day.clone())
    };
    let since = local(values.since);
    let last_run_at = local(values.last_run_at);
    let weekday = WEEKDAYS[usize::try_from(today.weekday().to_sunday_zero_offset()).unwrap_or(0)];
    PLACEHOLDER
        .replace_all(template, |found: &regex::Captures<'_>| match &found[1] {
            "date" => date.clone(),
            "weekday" => weekday.to_owned(),
            "since" => since.clone(),
            _ => last_run_at.clone(),
        })
        .into_owned()
}

/// `YYYY-MM-DD HH:MM` in `timezone`, or `None` for an unknown zone.
pub fn format_local(at: i64, timezone: &str) -> Option<String> {
    format_in(at, &zone(timezone)?)
}

fn format_in(at: i64, zone: &TimeZone) -> Option<String> {
    let local = Timestamp::from_millisecond(at)
        .ok()?
        .to_zoned_datetime(zone.clone());
    Some(format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute()
    ))
}

/// A stored time, as `Date.parse` reads `toISOString`'s output.
pub fn parse_iso(text: &str) -> Option<i64> {
    text.parse::<Timestamp>().ok().map(|at| at.as_millisecond())
}

/// A `run_at` as zod's `datetime({ offset: true })` accepts it, as an
/// instant. `Err` for one the pattern takes but `Date` doesn't, such as an
/// offset of 24 hours.
pub fn parse_run_at(text: &str) -> Option<Result<i64, ()>> {
    if !text.contains('T') {
        return None;
    }
    let pieces = Pieces::parse(text).ok()?;
    if pieces.time_zone_annotation().is_some() {
        return None;
    }
    let time = pieces.time()?;
    let offset = match pieces.offset()? {
        PiecesOffset::Zulu => {
            if !text.ends_with('Z') {
                return None;
            }
            Offset::UTC
        }
        PiecesOffset::Numeric(off) => {
            let seconds = off.offset().seconds();
            if seconds.abs() >= 86_400 {
                return Some(Err(()));
            }
            if seconds % 60 != 0 {
                return None;
            }
            // Zod's `datetime({ offset: true })` requires both hours and minutes.
            let tail = text.rsplit(['+', '-']).next()?;
            let digits = tail.bytes().filter(u8::is_ascii_digit).count();
            if digits != 4 {
                return None;
            }
            off.offset()
        }
        _ => return None,
    };
    let ts = TimeZone::fixed(offset)
        .to_timestamp(pieces.date().to_datetime(time))
        .ok()?;
    Some(Ok(ts.as_millisecond()))
}

/// `toISOString`'s form of `at`.
pub fn iso(at: i64) -> Option<String> {
    Timestamp::from_millisecond(at).ok().map(crate::time::iso)
}

/// A one-off's time: its `run_at` as `HH:MM` in `timezone`.
pub fn once_time(run_at: i64, timezone: &str) -> Option<String> {
    format_local(run_at, timezone).map(|local| local[11..].to_owned())
}

fn hours_minutes(time: &str) -> Option<(i8, i8)> {
    let (hours, minutes) = time.split_once(':')?;
    Some((hours.parse().ok()?, minutes.parse().ok()?))
}

/// A wall-clock time in `zone` as an instant. A repeated time (when clocks
/// go back) resolves to its first occurrence. A time skipped when clocks go
/// forward resolves later by the size of the gap.
fn zoned_to_utc(day: civil::Date, hour: i8, minute: i8, zone: &TimeZone) -> Option<i64> {
    let wall = day.at(hour, minute, 0, 0);
    Some(
        zone.to_ambiguous_timestamp(wall)
            .compatible()
            .ok()?
            .as_millisecond(),
    )
}
