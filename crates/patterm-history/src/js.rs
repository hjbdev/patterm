//! JavaScript semantics the TypeScript importer stored its rows with. Stored
//! digests, metadata and capped text must come out byte for byte the same, or
//! every file and conversation is rewritten after cutover.

use std::borrow::Cow;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;

/// A parsed value as JavaScript holds it: objects list array-index keys
/// first, in numeric order, and `-0` reads back as `0`.
pub(crate) fn js_value(value: Value) -> Value {
    match value {
        Value::Number(n) if n.as_f64() == Some(0.0) && n.is_f64() => Value::from(0),
        Value::Array(items) => Value::Array(items.into_iter().map(js_value).collect()),
        Value::Object(object) => {
            let mut entries: Vec<_> = object.into_iter().collect();
            entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |n| (0, n)));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, js_value(value)))
                    .collect(),
            )
        }
        other => other,
    }
}

fn array_index(key: &str) -> Option<u32> {
    key.parse::<u32>()
        .ok()
        .filter(|n| *n != u32::MAX && n.to_string() == key)
}

/// `JSON.stringify`.
pub(crate) fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            out.push_str(&if number.is_finite() {
                js_number(number)
            } else {
                "null".to_owned()
            });
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(object) => {
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |n| (0, n)));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// JavaScript's `String(number)`.
pub(crate) fn js_number(number: f64) -> String {
    if number == 0.0 {
        return "0".to_owned();
    }
    if number.is_nan() {
        return "NaN".to_owned();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    }
    if (1e-6..1e21).contains(&number.abs()) {
        return number.to_string();
    }
    let exponential = format!("{number:e}");
    match exponential.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => exponential,
    }
}

/// `JSON.parse`, which accepts lone surrogate escapes that serde rejects.
/// SQLite stores a lone surrogate as U+FFFD, so that is what it becomes.
pub(crate) fn parse_json(text: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(js_value(value)),
        Err(error) if text.contains("\\u") => {
            let fixed = replace_lone_surrogates(text);
            if fixed == text {
                return Err(error);
            }
            serde_json::from_str::<Value>(&fixed)
                .map(js_value)
                .map_err(|_| error)
        }
        Err(error) => Err(error),
    }
}

fn replace_lone_surrogates(text: &str) -> String {
    let bytes = text.as_bytes();
    let escape_at = |at: usize| -> Option<u16> {
        let hex = text.get(at + 2..at + 6)?;
        (bytes.get(at) == Some(&b'\\') && bytes.get(at + 1) == Some(&b'u'))
            .then(|| u16::from_str_radix(hex, 16).ok())
            .flatten()
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if bytes[at] == b'\\' {
            if let Some(unit) = escape_at(at) {
                let high = (0xd800..0xdc00).contains(&unit);
                let low = (0xdc00..0xe000).contains(&unit);
                let paired =
                    high && escape_at(at + 6).is_some_and(|next| (0xdc00..0xe000).contains(&next));
                if paired {
                    out.push_str(&text[at..at + 12]);
                    at += 12;
                } else {
                    out.push_str(if high || low {
                        "\\ufffd"
                    } else {
                        &text[at..at + 6]
                    });
                    at += 6;
                }
                continue;
            }
            if let Some(next) = text.get(at..at + 2) {
                out.push_str(next);
                at += 2;
                continue;
            }
        }
        let ch = text[at..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        at += ch.len_utf8();
    }
    out
}

/// Whitespace as `String.prototype.trim` sees it.
pub(crate) fn is_space(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(crate) fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

/// `text.length`.
pub(crate) fn len16(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `text.slice(start, end)` in UTF-16 units. Half of a split surrogate pair
/// becomes U+FFFD, as SQLite stores it.
pub(crate) fn slice16(text: &str, start: usize, end: usize) -> Cow<'_, str> {
    if end <= start {
        return Cow::Borrowed("");
    }
    let mut unit = 0;
    let mut from = None;
    let mut to = text.len();
    let mut lead = false;
    let mut tail = false;
    for (at, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if from.is_none() {
            if unit >= start {
                from = Some(at);
            } else if unit + width > start {
                lead = true;
                from = Some(at + ch.len_utf8());
            }
        }
        if unit + width > end {
            to = at;
            tail = unit < end;
            break;
        }
        unit += width;
    }
    let Some(from) = from else {
        return Cow::Borrowed("");
    };
    let from = from.min(to);
    if !lead && !tail {
        return Cow::Borrowed(&text[from..to]);
    }
    let mut out = String::new();
    if lead {
        out.push('\u{fffd}');
    }
    out.push_str(&text[from..to]);
    if tail {
        out.push('\u{fffd}');
    }
    Cow::Owned(out)
}

/// `Math.round`.
pub(crate) fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `new Date(ms).toISOString()`, or `None` for an invalid date.
pub(crate) fn iso(ms: f64) -> Option<String> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let ms = ms.trunc() as i64;
    let date = Utc.timestamp_millis_opt(ms).single()?;
    let year = date.format("%Y").to_string();
    let rest = date.format("-%m-%dT%H:%M:%S%.3fZ");
    Some(match year.parse::<i32>() {
        Ok(y) if (0..=9999).contains(&y) => format!("{y:04}{rest}"),
        Ok(y) if y < 0 => format!("-{:06}{rest}", -y),
        Ok(y) => format!("+{y:06}{rest}"),
        Err(_) => return None,
    })
}

pub(crate) fn now_iso() -> String {
    iso(Utc::now().timestamp_millis() as f64).unwrap_or_default()
}

pub(crate) fn now_ms() -> f64 {
    Utc::now().timestamp_millis() as f64
}

/// `Date.parse` for the forms transcripts and the database use: ISO 8601
/// with or without a time, offset or fraction. Other forms read as invalid.
pub(crate) fn parse_date(text: &str) -> Option<f64> {
    let text = trim(text);
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(truncated_ms(date.with_timezone(&Utc)));
    }
    if let Ok(date) = DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M%:z") {
        return Some(truncated_ms(date.with_timezone(&Utc)));
    }
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(truncated_ms(date.and_hms_opt(0, 0, 0)?.and_utc()));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            return Local
                .from_local_datetime(&date)
                .earliest()
                .map(|local| truncated_ms(local.with_timezone(&Utc)));
        }
    }
    None
}

fn truncated_ms(date: DateTime<Utc>) -> f64 {
    date.timestamp_millis() as f64
}

/// `isoFromString`: a parseable non-blank string as ISO 8601.
pub(crate) fn iso_from_string(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    if trim(text).is_empty() {
        return None;
    }
    iso(parse_date(text)?)
}

/// `isoFromMillis`: seconds or milliseconds since the epoch.
pub(crate) fn iso_from_millis(value: &Value) -> Option<String> {
    let number = value.as_f64()?;
    if !number.is_finite() {
        return None;
    }
    iso(if number > 10_000_000_000.0 {
        number
    } else {
        number * 1000.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_like_javascript() {
        assert_eq!(slice16("héllo", 1, 3), "él");
        assert_eq!(slice16("a😀b", 0, 2), "a\u{fffd}");
        assert_eq!(slice16("a😀b", 2, 4), "\u{fffd}b");
        assert_eq!(len16("a😀b"), 4);
    }

    #[test]
    fn stringifies_like_javascript() {
        let value =
            parse_json(r#"{"b":1.0,"2":-0.0,"a":[1e21,"\u0001\ud800"]}"#).expect("valid JSON");
        assert_eq!(stringify(&value), r#"{"2":0,"b":1,"a":[1e+21,"\u0001�"]}"#);
    }

    #[test]
    fn formats_dates_like_javascript() {
        assert_eq!(
            iso_from_string(&Value::from("2026-01-02T03:04:05.123456+01:00")).as_deref(),
            Some("2026-01-02T02:04:05.123Z")
        );
        assert_eq!(
            iso_from_millis(&Value::from(1.5e9)).as_deref(),
            Some("2017-07-14T02:40:00.000Z")
        );
    }
}
