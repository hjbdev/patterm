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
                // Text that cannot be scanned is withheld whole.
                tracing::warn!("a secret pattern failed; redacting the whole field");
                return Redacted {
                    text: REDACTED.to_owned(),
                    count: count + 1,
                };
            };
            if matched > 0 {
                count += matched;
                text = replaced.into_owned();
            }
        }
        Redacted { text, count }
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

    /// A title with every stored value and pattern redacted. A title the
    /// parser cut short can end with the start of a stored value, so its
    /// remaining suffix is hidden rather than exposed.
    pub(crate) fn title(&self, input: Option<&str>, truncated_at: Option<usize>) -> Option<String> {
        let input = input?;
        let mut text = if truncated_at.is_some() {
            self.redact_title_spans(input, 1)
        } else {
            self.redact(Some(input)).text
        };
        if let Some(cap) = truncated_at {
            text = js::slice16(&text, 0, cap).into_owned();
        }
        Some(text)
    }

    /// Masks complete known values and a terminal proper prefix of a known
    /// value in one pass over the original title. Combining the spans keeps a
    /// complete value from being split when its end is a prefix of another
    /// value; the remainder is then pattern-redacted.
    fn redact_title_spans(&self, input: &str, min_prefix: usize) -> String {
        let length = js::len16(input);
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for value in self.known().iter() {
            for (start, matched) in input.match_indices(value.as_str()) {
                spans.push((start, start + matched.len()));
            }
            let max = length.min(js::len16(value).saturating_sub(1));
            if max < min_prefix {
                continue;
            }
            for suffix in (min_prefix..=max).rev() {
                let prefix = js::slice16(value, 0, suffix);
                if input.ends_with(prefix.as_ref()) {
                    spans.push((input.len() - prefix.len(), input.len()));
                    break;
                }
            }
        }
        if spans.is_empty() {
            return self.redact(Some(input)).text;
        }
        spans.sort_unstable_by_key(|span| span.0);
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in spans {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        let mut text = input.to_owned();
        for (start, end) in merged.into_iter().rev() {
            text.replace_range(start..end, REDACTED);
        }
        self.redact(Some(&text)).text
    }

    /// A legacy learned title has no clipping provenance: TypeScript may have
    /// clipped 500 units and then stripped a spinner and whitespace. Mask a
    /// terminal proper prefix of a known value when it is long enough to be
    /// significant. The match runs on the raw title, before ordinary
    /// substitutions, so a full pattern cannot hide the clipped suffix.
    pub(crate) fn legacy_learned_title(&self, input: Option<&str>) -> Option<String> {
        let input = input?;
        let length = js::len16(input);
        if let Some(cap) = crate::titles::learned_title_cap(Some(input)) {
            return self.title(Some(input), Some(cap));
        }
        // Longer titles cannot be TypeScript's clipped last_title. Leave them
        // to ordinary full-value and pattern masking only.
        if length > crate::titles::LEARNED_TITLE_CAP {
            return Some(self.redact(Some(input)).text);
        }
        Some(self.redact_title_spans(input, crate::titles::LEARNED_TITLE_PREFIX_MIN))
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
