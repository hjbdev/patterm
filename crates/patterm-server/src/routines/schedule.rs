//! Routine schedules are local wall-clock times in an IANA time zone, so
//! 16:30 stays 16:30 across daylight-saving changes. Days use JavaScript's
//! numbering: 0 is Sunday. A one-off sets `run_at`, an instant, and ignores
//! days. Times are Unix milliseconds, as the TypeScript server's were.

use std::sync::LazyLock;

use laravel::time::Timestamp;
use laravel::time::civil;
use laravel::time::tz::{Offset, TimeZone};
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
const DAY_MS: i64 = 86_400_000;

static TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([01]\d|2[0-3]):[0-5]\d$").expect("time pattern"));
/// An offset zone, which `Intl` accepts beside IANA names.
static OFFSET_ZONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([+-])(\d{2})(?::?(\d{2}))?$").expect("offset pattern"));
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*(date|weekday|since|last_run_at)\s*\}\}").expect("placeholder pattern")
});
/// zod 3's `datetime({ offset: true })`, which checks leap years too.
static DATETIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29",
        r"|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))",
        r"T(?:[01]\d|2[0-3]):[0-5]\d(?::[0-5]\d(?:\.\d+)?)?",
        r"(?:Z|[+-]\d{2}:?\d{2})$",
    ))
    .expect("datetime pattern")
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
    let today = parts(after, &zone)?;
    let start = civil::Date::new(today.year, today.month, today.day).ok()?;
    for offset in 0..=7 {
        let day = start
            .checked_add(laravel::time::Span::new().days(offset))
            .ok()?;
        let weekday = i64::from(day.weekday().to_sunday_zero_offset());
        if !schedule.days.contains(&weekday) {
            continue;
        }
        let at = zoned_to_utc(day.year(), day.month(), day.day(), hours, minutes, &zone)?;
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
    let Some(today) = parts(values.scheduled_for, &zone) else {
        return template.to_owned();
    };
    let date = format!("{}-{:02}-{:02}", today.year, today.month, today.day);
    let start_of_day = format!("{date} 00:00");
    let local = |at: Option<i64>| {
        at.and_then(|at| format_in(at, &zone))
            .unwrap_or_else(|| start_of_day.clone())
    };
    let since = local(values.since);
    let last_run_at = local(values.last_run_at);
    let weekday = WEEKDAYS[usize::try_from(today.weekday).unwrap_or(0)];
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
    let parts = parts(at, zone)?;
    Some(format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        parts.year, parts.month, parts.day, parts.hour, parts.minute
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
    if !DATETIME.is_match(text) {
        return None;
    }
    let (local, offset) = match text.strip_suffix('Z') {
        Some(local) => (local, 0),
        None => {
            // The pattern ends in the offset; the date's dashes come before
            // the `T`.
            let split = text.rfind(['+', '-'])?;
            let (local, offset) = text.split_at(split);
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let digits: String = offset.chars().filter(char::is_ascii_digit).collect();
            let (hours, minutes) = digits.split_at(2);
            let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
            if hours > 23 || minutes > 59 {
                return Some(Err(()));
            }
            (local, sign * (hours * 60 + minutes))
        }
    };
    let (date, time) = local.split_once('T')?;
    let mut date = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut clock = clock.split(':').map(str::parse::<i64>);
    let (hour, minute) = (clock.next()?.ok()?, clock.next()?.ok()?);
    let second = clock.next().transpose().ok()?.unwrap_or(0);
    // `Date` keeps milliseconds and drops the rest.
    let millis: i64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    let wall = utc_ms(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
    )?;
    Some(Ok(wall + second * 1_000 + millis - offset * 60_000))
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

#[derive(Clone, Copy, Debug)]
struct Parts {
    year: i16,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    /// 0 is Sunday.
    weekday: i8,
}

fn parts(at: i64, zone: &TimeZone) -> Option<Parts> {
    let local = Timestamp::from_millisecond(at)
        .ok()?
        .to_zoned_datetime(zone.clone());
    Some(Parts {
        year: local.year(),
        month: local.month(),
        day: local.day(),
        hour: local.hour(),
        minute: local.minute(),
        weekday: local.weekday().to_sunday_zero_offset(),
    })
}

fn utc_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Option<i64> {
    let wall = civil::DateTime::new(year, month, day, hour, minute, 0, 0).ok()?;
    Some(TimeZone::UTC.to_timestamp(wall).ok()?.as_millisecond())
}

/// A wall-clock time in `zone` as an instant. A repeated time (when clocks
/// go back) resolves to its first occurrence. A time skipped when clocks go
/// forward resolves later by the size of the gap, in every zone: 02:30 in a
/// one-hour gap starting at 02:00 becomes 03:30.
fn zoned_to_utc(
    year: i16,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    zone: &TimeZone,
) -> Option<i64> {
    let wall = utc_ms(year, month, day, hour, minute)?;
    // Offsets a day either side of the approximate instant bracket any
    // transition near it, in zones up to UTC±14; transitions are never that
    // close together.
    let approximate = wall - offset_at(wall, zone)?;
    let before = wall - offset_at(approximate - DAY_MS, zone)?;
    let after = wall - offset_at(approximate + DAY_MS, zone)?;
    let matches = [before, after].into_iter().filter(|at| {
        parts(*at, zone).is_some_and(|parts| parts.hour == hour && parts.minute == minute)
    });
    // In a gap neither offset reproduces the time; the earlier offset lands
    // after the gap.
    Some(matches.min().unwrap_or(before))
}

fn offset_at(at: i64, zone: &TimeZone) -> Option<i64> {
    let parts = parts(at, zone)?;
    let as_utc = utc_ms(parts.year, parts.month, parts.day, parts.hour, parts.minute)?;
    Some(as_utc - at.div_euclid(60_000) * 60_000)
}
