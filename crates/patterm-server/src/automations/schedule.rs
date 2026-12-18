//! Trigger parsing, validation, and next-run calculation for automations.
//!
//! Supports one-shot timestamps/offsets (`At`), fixed intervals (`Every`), and
//! 5-field cron expressions (`Cron`) evaluated in an IANA or offset timezone.

use jiff::civil::{Date, Time};
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use patterm_protocol::automations::AutomationTrigger;

use crate::error::{AppError, AppResult};
use crate::routines::schedule::{default_zone, zone};
use crate::time::iso;

const MIN_INTERVAL_SECS: i64 = 10;
const MAX_INTERVAL_SECS: i64 = 30 * 24 * 60 * 60;

/// Resolves and validates the timezone for an automation from its trigger,
/// explicit `timezone` field, or the host default.
pub fn resolve_timezone(trigger: &AutomationTrigger, explicit: Option<&str>) -> AppResult<String> {
    let raw = match trigger {
        AutomationTrigger::At { tz, .. }
        | AutomationTrigger::Every { tz, .. }
        | AutomationTrigger::Cron { tz, .. } => tz.as_deref(),
    }
    .or(explicit)
    .map(str::trim)
    .filter(|value| !value.is_empty());

    let tz = match raw {
        Some(value) => value.to_owned(),
        None => default_zone(),
    };
    if zone(&tz).is_none() {
        return Err(AppError::refused(format!("unknown timezone: {tz}")));
    }
    Ok(tz)
}

/// Validates and normalizes `trigger` at creation/update time (for example,
/// resolving relative `At` offsets like `"+5m"` into concrete ISO instants).
pub fn normalize_trigger(
    trigger: &AutomationTrigger,
    timezone: &str,
    now_ms: i64,
) -> AppResult<AutomationTrigger> {
    match trigger {
        AutomationTrigger::At { at, tz } => {
            let instant = parse_at(at.trim(), timezone, now_ms)?;
            Ok(AutomationTrigger::At {
                at: iso(instant),
                tz: tz.clone(),
            })
        }
        AutomationTrigger::Every { every, tz } => {
            let secs = parse_interval_secs(every)?;
            let _ = secs;
            Ok(AutomationTrigger::Every {
                every: every.trim().to_owned(),
                tz: tz.clone(),
            })
        }
        AutomationTrigger::Cron { cron, tz } => {
            let _ = CronExpr::parse(cron)?;
            Ok(AutomationTrigger::Cron {
                cron: cron.trim().to_owned(),
                tz: tz.clone(),
            })
        }
    }
}

/// Validates an optional expiry timestamp string and returns normalized UTC ISO.
pub fn normalize_expires(raw: Option<&str>, timezone: &str) -> AppResult<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let ts = parse_instant(raw, timezone)?;
    Ok(Some(iso(ts)))
}

/// Computes the next run instant (UTC ISO) strictly after `after_ms`, returning
/// `None` if a one-shot trigger has already passed or if the next run exceeds
/// `expires_at`.
pub fn next_run_at(
    trigger: &AutomationTrigger,
    timezone: &str,
    expires_at: Option<&str>,
    after_ms: i64,
) -> AppResult<Option<String>> {
    let expires_ms = expires_at
        .filter(|value| !value.trim().is_empty())
        .map(|value| parse_instant(value, timezone))
        .transpose()?
        .map(|ts| ts.as_millisecond());

    let next_ms = match trigger {
        AutomationTrigger::At { at, .. } => {
            let target = parse_instant(at, timezone)?.as_millisecond();
            (target > after_ms).then_some(target)
        }
        AutomationTrigger::Every { every, .. } => {
            let interval_ms = parse_interval_secs(every)? * 1_000;
            Some(after_ms.saturating_add(interval_ms))
        }
        AutomationTrigger::Cron { cron, .. } => {
            let expr = CronExpr::parse(cron)?;
            let tz = zone(timezone)
                .ok_or_else(|| AppError::refused(format!("unknown timezone: {timezone}")))?;
            expr.next_after(after_ms, &tz)
        }
    };

    Ok(next_ms.and_then(|ms| {
        if expires_ms.is_some_and(|limit| ms > limit) {
            None
        } else {
            Timestamp::from_millisecond(ms).ok().map(iso)
        }
    }))
}

/// Returns a concise human-readable description of the trigger for UI & approval cards.
pub fn format_trigger(trigger: &AutomationTrigger, timezone: &str) -> String {
    match trigger {
        AutomationTrigger::At { at, .. } => format!("Once at {at} ({timezone})"),
        AutomationTrigger::Every { every, .. } => format!("Every {every} ({timezone})"),
        AutomationTrigger::Cron { cron, .. } => format!("Cron `{cron}` ({timezone})"),
    }
}

/// Parses an `Every` interval string (`10s`, `5m`, `2h`, `1d`, `1h30m`, or raw seconds).
pub fn parse_interval_secs(raw: &str) -> AppResult<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::refused("every interval must not be empty"));
    }
    if let Ok(plain) = trimmed.parse::<i64>() {
        return check_interval_bounds(plain);
    }

    let mut total_secs: i64 = 0;
    let mut num_buf = String::new();
    let mut saw_part = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        if num_buf.is_empty() {
            return Err(AppError::refused(format!("invalid interval: {raw}")));
        }
        let qty: i64 = num_buf
            .parse()
            .map_err(|_| AppError::refused(format!("invalid interval: {raw}")))?;
        num_buf.clear();
        let unit = match ch.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3_600,
            'd' => 86_400,
            'w' => 7 * 86_400,
            _ => {
                return Err(AppError::refused(format!(
                    "invalid interval unit in: {raw}"
                )));
            }
        };
        total_secs = total_secs
            .checked_add(qty.saturating_mul(unit))
            .ok_or_else(|| AppError::refused("interval is too large"))?;
        saw_part = true;
    }
    if !num_buf.is_empty() || !saw_part {
        return Err(AppError::refused(format!("invalid interval: {raw}")));
    }
    check_interval_bounds(total_secs)
}

fn check_interval_bounds(secs: i64) -> AppResult<i64> {
    if secs < MIN_INTERVAL_SECS {
        return Err(AppError::refused(format!(
            "interval must be at least {MIN_INTERVAL_SECS} seconds"
        )));
    }
    if secs > MAX_INTERVAL_SECS {
        return Err(AppError::refused(format!(
            "interval must be at most {} days",
            MAX_INTERVAL_SECS / 86_400
        )));
    }
    Ok(secs)
}

fn parse_at(raw: &str, timezone: &str, now_ms: i64) -> AppResult<Timestamp> {
    if let Some(rel) = raw.strip_prefix('+') {
        let secs = parse_unbounded_duration_secs(rel.trim())?;
        let target_ms = now_ms.saturating_add(secs.saturating_mul(1_000));
        return Timestamp::from_millisecond(target_ms)
            .map_err(|_| AppError::refused("invalid relative timestamp"));
    }
    if !raw.contains('-')
        && !raw.contains(':')
        && let Ok(secs) = parse_unbounded_duration_secs(raw)
    {
        let target_ms = now_ms.saturating_add(secs.saturating_mul(1_000));
        return Timestamp::from_millisecond(target_ms)
            .map_err(|_| AppError::refused("invalid relative timestamp"));
    }
    parse_instant(raw, timezone)
}

fn parse_unbounded_duration_secs(raw: &str) -> AppResult<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::refused("relative delay must not be empty"));
    }
    if let Ok(plain) = trimmed.parse::<i64>() {
        return if plain >= 0 {
            Ok(plain)
        } else {
            Err(AppError::refused("relative delay must be non-negative"))
        };
    }
    let mut total: i64 = 0;
    let mut num = String::new();
    let mut saw = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        if ch.is_ascii_digit() {
            num.push(ch);
            continue;
        }
        if num.is_empty() {
            return Err(AppError::refused(format!("invalid delay: {raw}")));
        }
        let qty: i64 = num
            .parse()
            .map_err(|_| AppError::refused(format!("invalid delay: {raw}")))?;
        num.clear();
        let unit = match ch.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3_600,
            'd' => 86_400,
            _ => return Err(AppError::refused(format!("invalid delay unit in: {raw}"))),
        };
        total = total.saturating_add(qty.saturating_mul(unit));
        saw = true;
    }
    if !num.is_empty() || !saw {
        return Err(AppError::refused(format!("invalid delay: {raw}")));
    }
    Ok(total)
}

fn parse_instant(raw: &str, timezone: &str) -> AppResult<Timestamp> {
    if let Ok(ts) = raw.parse::<Timestamp>() {
        return Ok(ts);
    }
    if let Ok(zoned) = raw.parse::<ZonedDateTime>() {
        return Ok(zoned.timestamp());
    }
    let tz =
        zone(timezone).ok_or_else(|| AppError::refused(format!("unknown timezone: {timezone}")))?;
    if let Ok(dt) = raw.parse::<jiff::civil::DateTime>() {
        return tz
            .to_ambiguous_timestamp(dt)
            .compatible()
            .map_err(|_| AppError::refused(format!("invalid timestamp: {raw}")));
    }
    if let Ok(date) = raw.parse::<Date>() {
        let dt = date.to_datetime(Time::midnight());
        return tz
            .to_ambiguous_timestamp(dt)
            .compatible()
            .map_err(|_| AppError::refused(format!("invalid timestamp: {raw}")));
    }
    Err(AppError::refused(format!("invalid timestamp: {raw}")))
}

#[derive(Clone, Debug)]
struct CronField {
    allowed: Vec<bool>,
    offset: i8,
    wildcard: bool,
}

impl CronField {
    fn parse(
        raw: &str,
        min: i8,
        max: i8,
        names: &[(&str, i8)],
        wrap_seven: bool,
    ) -> AppResult<Self> {
        let trimmed = raw.trim();
        let len = usize::try_from(max - min + 1).unwrap_or(0);
        let mut allowed = vec![false; len];
        if trimmed == "*" {
            allowed.fill(true);
            return Ok(Self {
                allowed,
                offset: min,
                wildcard: true,
            });
        }
        for part in trimmed.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(AppError::refused(format!("invalid cron field: {raw}")));
            }
            let (range_part, step) = match part.split_once('/') {
                Some((left, right)) => {
                    let step: i8 = right
                        .parse()
                        .ok()
                        .filter(|value| *value > 0)
                        .ok_or_else(|| AppError::refused(format!("invalid cron step: {part}")))?;
                    (left, step)
                }
                None => (part, 1),
            };
            let (start, end) = if range_part == "*" {
                (min, max)
            } else if let Some((a, b)) = range_part.split_once('-') {
                let start = parse_cron_atom(a, names, wrap_seven)?;
                let end = parse_cron_atom(b, names, wrap_seven)?;
                if start < min || end > max || start > end {
                    return Err(AppError::refused(format!(
                        "out-of-range cron field: {part}"
                    )));
                }
                (start, end)
            } else {
                let single = parse_cron_atom(range_part, names, wrap_seven)?;
                if single < min || single > max {
                    return Err(AppError::refused(format!(
                        "out-of-range cron value: {part}"
                    )));
                }
                if step > 1 {
                    (single, max)
                } else {
                    (single, single)
                }
            };
            let mut value = start;
            while value <= end {
                if let Ok(idx) = usize::try_from(value - min)
                    && idx < allowed.len()
                {
                    allowed[idx] = true;
                }
                match value.checked_add(step) {
                    Some(next) => value = next,
                    None => break,
                }
            }
        }
        if !allowed.iter().any(|bit| *bit) {
            return Err(AppError::refused(format!("empty cron field: {raw}")));
        }
        Ok(Self {
            allowed,
            offset: min,
            wildcard: false,
        })
    }

    fn matches(&self, value: i8) -> bool {
        usize::try_from(value - self.offset)
            .ok()
            .and_then(|idx| self.allowed.get(idx).copied())
            .unwrap_or(false)
    }
}

fn parse_cron_atom(raw: &str, names: &[(&str, i8)], wrap_seven: bool) -> AppResult<i8> {
    let lower = raw.trim().to_ascii_lowercase();
    for &(name, val) in names {
        if lower == name {
            return Ok(val);
        }
    }
    let parsed: i8 = lower
        .parse()
        .map_err(|_| AppError::refused(format!("invalid cron value: {raw}")))?;
    if wrap_seven && parsed == 7 {
        return Ok(0);
    }
    Ok(parsed)
}

#[derive(Clone, Debug)]
pub struct CronExpr {
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
}

const MONTH_NAMES: &[(&str, i8)] = &[
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

const DOW_NAMES: &[(&str, i8)] = &[
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

impl CronExpr {
    pub fn parse(raw: &str) -> AppResult<Self> {
        let normalized = match raw.trim() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            other => other,
        };
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(AppError::refused(format!(
                "cron must have 5 fields (minute hour day month weekday): {raw}"
            )));
        }
        Ok(Self {
            minute: CronField::parse(parts[0], 0, 59, &[], false)?,
            hour: CronField::parse(parts[1], 0, 23, &[], false)?,
            dom: CronField::parse(parts[2], 1, 31, &[], false)?,
            month: CronField::parse(parts[3], 1, 12, MONTH_NAMES, false)?,
            dow: CronField::parse(parts[4], 0, 6, DOW_NAMES, true)?,
        })
    }

    pub fn next_after(&self, after_ms: i64, tz: &jiff::tz::TimeZone) -> Option<i64> {
        // Start on the next whole minute strictly after `after_ms`.
        let next_minute_ms = (after_ms.div_euclid(60_000) + 1) * 60_000;
        let start = Timestamp::from_millisecond(next_minute_ms).ok()?;
        let mut cur = start;
        // Search up to 4 years of wall-clock progression (~525k minutes; skip days/hours quickly).
        let max_ts = start
            .checked_add(SignedDuration::from_hours(4 * 366 * 24))
            .ok()?;
        while cur <= max_ts {
            let local = cur.to_zoned_datetime(tz.clone());
            let month = local.month();
            let day = local.day();
            let dow = local.weekday().to_sunday_zero_offset();
            let day_ok = if !self.dom.wildcard && !self.dow.wildcard {
                self.dom.matches(day) || self.dow.matches(dow)
            } else {
                self.dom.matches(day) && self.dow.matches(dow)
            };
            if !self.month.matches(month) || !day_ok {
                // Jump forward by 1 hour until date changes cleanly across DST.
                cur = cur.checked_add(SignedDuration::from_hours(1)).ok()?;
                let minute_ms = i64::from(local.minute()) * 60_000;
                cur = Timestamp::from_millisecond(cur.as_millisecond() - minute_ms).ok()?;
                continue;
            }
            if !self.hour.matches(local.hour()) {
                let remaining_mins = 60 - i64::from(local.minute());
                cur = cur
                    .checked_add(SignedDuration::from_mins(remaining_mins))
                    .ok()?;
                continue;
            }
            if self.minute.matches(local.minute()) {
                return Some(cur.as_millisecond());
            }
            cur = cur.checked_add(SignedDuration::from_mins(1)).ok()?;
        }
        None
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;

    #[test]
    fn interval_parsing_and_bounds() {
        assert_eq!(parse_interval_secs("10s").unwrap(), 10);
        assert_eq!(parse_interval_secs("5m").unwrap(), 300);
        assert_eq!(parse_interval_secs("1h30m").unwrap(), 5400);
        assert_eq!(parse_interval_secs("60").unwrap(), 60);
        assert!(parse_interval_secs("5s").is_err());
        assert!(parse_interval_secs("31d").is_err());
    }

    #[test]
    fn cron_and_at_and_expiry_next_runs() {
        let base: Timestamp = "2026-12-07T10:03:20.000Z".parse().unwrap();
        let after = base.as_millisecond();

        let cron = AutomationTrigger::Cron {
            cron: "*/15 10-11 * * mon-fri".to_owned(),
            tz: None,
        };
        assert_eq!(
            next_run_at(&cron, "UTC", None, after).unwrap().as_deref(),
            Some("2026-12-07T10:15:00.000Z")
        );

        let expired = next_run_at(&cron, "UTC", Some("2026-12-07T10:10:00.000Z"), after).unwrap();
        assert!(expired.is_none());

        let at = normalize_trigger(
            &AutomationTrigger::At {
                at: "+5m".to_owned(),
                tz: None,
            },
            "UTC",
            after,
        )
        .unwrap();
        let next = next_run_at(&at, "UTC", None, after).unwrap().unwrap();
        assert_eq!(next, "2026-12-07T10:08:20.000Z");
        // Once target time passes, At has no next run.
        let after_fire = next.parse::<Timestamp>().unwrap().as_millisecond();
        assert!(next_run_at(&at, "UTC", None, after_fire).unwrap().is_none());
    }
}
