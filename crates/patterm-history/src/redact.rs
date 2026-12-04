//! Masks secrets in imported text exactly as the TypeScript `SecretRedactor`
//! did, so text it stored compares equal on the next import.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use fancy_regex::{Captures, Regex, RegexBuilder};
use serde_json::Value;

use crate::js;

pub(crate) const TOOL_INPUT_CAP: usize = 8_192;
pub(crate) const TOOL_OUTPUT_CAP: usize = 16_384;
pub(crate) const MESSAGE_TEXT_CAP: usize = 128_000;

const REDACTED: &str = "[REDACTED]";
/// JavaScript's `\s`, which differs from Unicode White_Space at U+0085 and
/// U+FEFF.
const SPACE: &str =
    r"\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// JavaScript's `\b`, which only knows ASCII word characters.
const B: &str = r"(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))";

/// A word matched case-insensitively the way JavaScript's `i` flag does
/// without `u`: ASCII letters only.
fn ascii_ci(word: &str) -> String {
    word.chars()
        .map(|ch| {
            if ch.is_ascii_alphabetic() {
                format!("[{}{}]", ch.to_ascii_lowercase(), ch.to_ascii_uppercase())
            } else {
                ch.to_string()
            }
        })
        .collect()
}

/// The patterns and whether a match keeps its prefix and suffix groups.
static PATTERNS: LazyLock<Vec<(Regex, bool)>> = LazyLock::new(|| {
    let s = SPACE;
    let names = [
        "api[_-]?key",
        "token",
        "secret",
        "password",
        "credential",
        "auth",
    ]
    .map(|name| match name.split_once("[_-]?") {
        Some((a, b)) => format!("{}[_-]?{}", ascii_ci(a), ascii_ci(b)),
        None => ascii_ci(name),
    })
    .join("|");
    let (authorization, bearer) = (ascii_ci("authorization"), ascii_ci("bearer"));
    [
        (r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----".to_owned(), false),
        (format!("{B}(sk-[A-Za-z0-9_-]{{20,}}){B}"), false),
        (format!("{B}(xox[baprs]-[A-Za-z0-9-]{{20,}}){B}"), false),
        (format!("{B}(gh[pousr]_[A-Za-z0-9_]{{20,}}){B}"), false),
        (format!("{B}(glpat-[A-Za-z0-9_-]{{20,}}){B}"), false),
        (
            format!(
                r#"(?<![A-Za-z0-9_-])(?=["']?[A-Za-z0-9_-]*(?:{names}))(["']?[A-Za-z0-9_-]+["']?[{s}]*[:=][{s}]*["']?)[^'"{s},}}]{{8,}}(["']?)"#
            ),
            true,
        ),
        (
            format!(r"{B}({authorization}[{s}]*[:=][{s}]*{bearer}[{s}]+)[A-Za-z0-9._~+/-]+=*"),
            true,
        ),
    ]
    .into_iter()
    // No backtracking limit, as in JavaScript: these patterns backtrack in
    // linear time, and the default limit fails on multi-megabyte tool output.
    .filter_map(|(pattern, keeps)| match RegexBuilder::new(&pattern).backtrack_limit(usize::MAX).build() {
        Ok(regex) => Some((regex, keeps)),
        Err(error) => {
            tracing::error!(%error, "a secret pattern did not compile");
            None
        }
    })
    .collect()
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Redacted {
    pub text: String,
    pub count: i64,
}

/// Stored agent secrets, masked before the patterns run. The revision moves
/// whenever they change, which invalidates comparisons made with old ones.
#[derive(Debug, Default)]
pub struct Redactor {
    known: std::sync::RwLock<Vec<String>>,
    revision: AtomicU64,
}

impl Redactor {
    /// Replaces the stored secret values, longest first.
    pub fn use_known_values(&self, values: &[String]) {
        let mut next: Vec<String> = values.iter().filter(|v| !v.is_empty()).cloned().collect();
        next.sort_by_key(|value| std::cmp::Reverse(js::len16(value)));
        let mut known = self
            .known
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *known != next {
            *known = next;
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn known(&self) -> std::sync::RwLockReadGuard<'_, Vec<String>> {
        self.known
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn redact(&self, input: Option<&str>) -> Redacted {
        let mut text = input.unwrap_or_default().to_owned();
        let mut count = 0;
        for value in self.known().iter() {
            if !text.contains(value.as_str()) {
                continue;
            }
            count += text.matches(value.as_str()).count() as i64;
            text = text.replace(value.as_str(), REDACTED);
        }
        match apply_patterns(text, count) {
            Ok((text, count)) => Redacted { text, count },
            Err(count) => Redacted {
                text: REDACTED.to_owned(),
                count,
            },
        }
    }

    /// Text cut to `cap` UTF-16 units after redaction.
    pub(crate) fn redact_and_cap(&self, input: Option<&str>, cap: usize) -> Redacted {
        let redacted = self.redact(input);
        if js::len16(&redacted.text) <= cap {
            return redacted;
        }
        Redacted {
            text: format!("{}\n[truncated]", js::slice16(&redacted.text, 0, cap)),
            count: redacted.count,
        }
    }

    /// A stored native title. An exact parser cap is trusted for suffixes of
    /// any length; an unproven native title gets ordinary masking only.
    pub(crate) fn stored_native_title(
        &self,
        provider: &str,
        input: Option<&str>,
    ) -> Option<String> {
        match input {
            Some("") => Some(String::new()),
            Some(text) => {
                let cap = crate::titles::title_cap(provider).filter(|cap| js::len16(text) == *cap);
                self.stored_title(Some(text), cap, if cap.is_some() { 1 } else { 0 })
            }
            None => None,
        }
    }

    /// A stored learned title. Exact 500-unit provenance admits a one-unit
    /// suffix; shorter learned titles use the documented heuristic floor;
    /// longer titles get ordinary masking only.
    pub(crate) fn stored_learned_title(&self, input: Option<&str>) -> Option<String> {
        let input = input?;
        if input.is_empty() {
            return Some(String::new());
        }
        if js::len16(input) > crate::titles::LEARNED_TITLE_CAP {
            return self.stored_title(Some(input), None, 0);
        }
        let cap = crate::titles::learned_title_cap(Some(input));
        let min_suffix = if cap.is_some() {
            1
        } else {
            crate::titles::LEARNED_TITLE_PREFIX_MIN
        };
        self.stored_title(Some(input), cap, min_suffix)
    }

    /// One masking pass for a stored title before the cap. Raw known-value
    /// spans (self-overlaps included), eligible clipped suffix spans and the
    /// confidential interiors of applicable patterns are unioned before any
    /// text changes. Exact-cap callers may supply a shorter suffix floor;
    /// shorter learned titles use the documented heuristic floor.
    pub(crate) fn stored_title(
        &self,
        input: Option<&str>,
        cap: Option<usize>,
        min_suffix: usize,
    ) -> Option<String> {
        let input = input?;
        if input.is_empty() {
            return Some(String::new());
        }
        let pattern_spans = match pattern_spans(input) {
            Ok(spans) => spans,
            Err(()) => return Some(REDACTED.to_owned()),
        };
        // Do not hold the known-values read guard while the planner runs.
        let merged = {
            let known = self.known();
            let mut spans = pattern_spans;
            for value in known.iter() {
                spans.extend(known_spans(input, value));
            }
            if min_suffix > 0
                && let Some(suffix) = terminal_prefix(input, &known, min_suffix)
            {
                spans.push(suffix);
            }
            spans.sort_unstable();
            let mut merged: Vec<(usize, usize)> = Vec::new();
            for (start, end) in spans {
                if let Some(last) = merged.last_mut()
                    && start < last.1
                {
                    last.1 = last.1.max(end);
                } else {
                    merged.push((start, end));
                }
            }
            merged
        };
        let mut text = String::new();
        let mut cursor = 0;
        for (start, end) in merged {
            text.push_str(&input[cursor..start]);
            text.push_str(REDACTED);
            cursor = end;
        }
        text.push_str(&input[cursor..]);
        // Known values are already in the union. Run the shared pattern pass
        // once on the rendered union so a token newly bounded by a mask is
        // caught, then cap the scanned result.
        let text = match apply_patterns(text, 0) {
            Ok((text, _)) => text,
            Err(_) => return Some(REDACTED.to_owned()),
        };
        Some(match cap {
            Some(cap) => js::slice16(&text, 0, cap).into_owned(),
            None => text,
        })
    }

    /// Stored secret values anywhere in structured data. Patterns are left
    /// to the text fields.
    pub(crate) fn mask_known(&self, value: &Value) -> Value {
        let known = self.known();
        if known.is_empty() {
            return value.clone();
        }
        mask(value, &known)
    }
}

/// The existing pattern pass, shared by ordinary redaction and stored-title
/// rendering. It preserves capture prefixes and suffixes, and withholds the
/// whole field on a pattern error.
fn apply_patterns(mut text: String, mut count: i64) -> Result<(String, i64), i64> {
    for (pattern, keeps) in PATTERNS.iter() {
        let mut matched = 0;
        let replaced = pattern.try_replacen(&text, 0, |captures: &Captures<'_>| {
            matched += 1;
            if !keeps {
                return REDACTED.to_owned();
            }
            let group = |n| captures.get(n).map_or("", |m| m.as_str());
            format!("{}{REDACTED}{}", group(1), group(2))
        });
        let Ok(replaced) = replaced else {
            tracing::warn!("a secret pattern failed; redacting the whole field");
            return Err(count + 1);
        };
        if matched > 0 {
            count += matched;
            text = replaced.into_owned();
        }
    }
    Ok((text, count))
}

/// The confidential interior of every applicable pattern on the raw title.
/// Capture groups 1 and 2 are the preserved prefix and suffix. A pattern
/// error withholds the whole field, as the ordinary redactor does.
fn pattern_spans(input: &str) -> Result<Vec<(usize, usize)>, ()> {
    let mut spans = Vec::new();
    for (pattern, keeps) in PATTERNS.iter() {
        for captures in pattern.captures_iter(input) {
            let captures = captures.map_err(|_| ())?;
            let Some(whole) = captures.get(0) else {
                continue;
            };
            let (start, end) = if *keeps {
                (
                    captures.get(1).map_or(whole.start(), |group| group.end()),
                    captures.get(2).map_or(whole.end(), |group| group.start()),
                )
            } else {
                (whole.start(), whole.end())
            };
            if start < end {
                spans.push((start, end));
            }
        }
    }
    Ok(spans)
}

/// The longest eligible terminal proper prefix of a known value, as raw byte
/// offsets into `input`.
fn terminal_prefix(input: &str, known: &[String], minimum: usize) -> Option<(usize, usize)> {
    let length = js::len16(input);
    let mut longest = 0;
    for value in known {
        let max = length.min(js::len16(value).saturating_sub(1));
        if max < minimum {
            continue;
        }
        for suffix in (minimum..=max).rev() {
            if input.ends_with(js::slice16(value, 0, suffix).as_ref()) {
                longest = longest.max(suffix);
                break;
            }
        }
    }
    if longest == 0 {
        return None;
    }
    let suffix = js::slice16(input, length - longest, length);
    Some((input.len() - suffix.len(), input.len()))
}

/// Every occurrence of `value`, including self-overlapping ones.
fn known_spans(input: &str, value: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = 0;
    while at <= input.len() {
        let Some(found) = input[at..].find(value) else {
            break;
        };
        let start = at + found;
        spans.push((start, start + value.len()));
        let Some(character) = input[start..].chars().next() else {
            break;
        };
        at = start + character.len_utf8();
    }
    spans
}

fn mask(value: &Value, known: &[String]) -> Value {
    match value {
        Value::String(text) => Value::String(known.iter().fold(text.clone(), |text, value| {
            text.replace(value.as_str(), REDACTED)
        })),
        Value::Array(items) => Value::Array(items.iter().map(|item| mask(item, known)).collect()),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, item)| (key.clone(), mask(item, known)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        assert_eq!(PATTERNS.len(), 7);
    }

    #[test]
    fn redacts_like_typescript() {
        let redactor = Redactor::default();
        let cases = [
            (
                "key sk-abcdefghijklmnopqrstuvwxyz ok",
                "key [REDACTED] ok",
                1,
            ),
            ("API_KEY=supersecretvalue,", "API_KEY=[REDACTED],", 1),
            (
                r#""auth_token": "abcdefgh12345""#,
                r#""auth_token": "[REDACTED]""#,
                1,
            ),
            (
                "Authorization: Bearer abc.def==",
                "Authorization: Bearer [REDACTED]",
                1,
            ),
            ("monkey=12345678", "monkey=12345678", 0),
            ("éAPI_KEY=supersecretvalue", "éAPI_KEY=[REDACTED]", 1),
            (
                "xsk-abcdefghijklmnopqrstuvwxyz",
                "xsk-abcdefghijklmnopqrstuvwxyz",
                0,
            ),
            (
                "é_sk-abcdefghijklmnopqrstuvwxyzé",
                "é_sk-abcdefghijklmnopqrstuvwxyzé",
                0,
            ),
            (
                "password\u{a0}=\u{feff}hunter2345 tokenized=abcdefghij AUTH=12345678\u{85}x",
                "password\u{a0}=\u{feff}[REDACTED] tokenized=[REDACTED] AUTH=[REDACTED]",
                3,
            ),
        ];
        for (input, text, count) in cases {
            let got = redactor.redact(Some(input));
            assert_eq!((got.text.as_str(), got.count), (text, count), "{input}");
        }
    }

    #[test]
    fn masks_known_values_first() {
        let redactor = Redactor::default();
        redactor.use_known_values(&["hunter2".to_owned(), String::new()]);
        assert_eq!(redactor.revision(), 1);
        let got = redactor.redact_and_cap(Some("a hunter2 b hunter2"), 12);
        assert_eq!(got.text, "a [REDACTED]\n[truncated]");
        assert_eq!(got.count, 2);
    }
}
