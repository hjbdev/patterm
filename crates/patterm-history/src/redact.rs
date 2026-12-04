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

pub(crate) const REDACTED: &str = "[REDACTED]";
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

/// The byte range a pattern actually masks. Prefix-preserving patterns keep
/// group 1 and group 2 and replace the text between them; other patterns
/// replace their first capture, or the whole match when they have none.
fn secret_bounds(
    captures: &Captures<'_>,
    keeps: bool,
    whole_start: usize,
    whole_end: usize,
) -> (usize, usize) {
    if !keeps {
        return captures
            .get(1)
            .map_or((whole_start, whole_end), |m| (m.start(), m.end()));
    }
    let start = captures.get(1).map_or(whole_start, |m| m.end());
    let end = captures
        .get(2)
        .filter(|m| !m.as_str().is_empty())
        .map_or(whole_end, |m| m.start());
    (start, end)
}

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

    /// Whether any pattern matches without consulting known values. Used
    /// before known substitution, which can otherwise hide a credential.
    pub(crate) fn patterns_match(&self, text: &str) -> bool {
        PATTERNS
            .iter()
            .any(|(pattern, _)| pattern.is_match(text).unwrap_or(true))
    }

    /// Whether any match still carries a secret that is not already the fixed
    /// placeholder. A prefix-preserving pattern keeps its structural groups,
    /// so a masked match has the placeholder between them. A slice that is
    /// exactly `[REDACTED]` is an ordinary masked credential, not a residual.
    fn patterns_match_unmasked(&self, text: &str) -> bool {
        let Ok(spans) = pattern_spans(text) else {
            return true;
        };
        spans
            .into_iter()
            .any(|(start, end)| text[start..end].trim() != REDACTED)
    }

    fn known(&self) -> std::sync::RwLockReadGuard<'_, Vec<String>> {
        self.known
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a known value overlaps a pattern match in a way that would
    /// break the match or leave part of a credential behind once the value is
    /// replaced. A known value that is exactly the whole secret portion is
    /// safe: the normal mask still produces one placeholder in its place.
    /// This also covers prefix-preserving patterns, whose structural prefix a
    /// known value can disrupt.
    pub(crate) fn patterns_overlap_known(&self, text: &str) -> bool {
        let known = self.known();
        if known.is_empty() {
            return false;
        }
        let mut spans = Vec::new();
        for value in known.iter() {
            spans.extend(known_spans(text, value));
            if spans.len() > 4_096 {
                // Too much overlap to reason about cheaply: withhold.
                return true;
            }
        }
        if spans.is_empty() {
            return false;
        }
        let Ok(matches) = pattern_match_spans(text) else {
            return true;
        };
        for (whole_start, whole_end, secret_start, secret_end) in matches {
            for &(start, end) in &spans {
                if start >= whole_end || whole_start >= end {
                    continue;
                }
                if start == secret_start && end == secret_end {
                    continue;
                }
                return true;
            }
        }
        false
    }

    /// Whether every cleaned confidential capture maps back to one contiguous
    /// raw run and exactly matches a raw pattern secret there. A capture joined
    /// by removed ANSI/CONTROL bytes, or backed only by a same-valued match
    /// elsewhere, is not proven.
    fn clean_preserves_captures(&self, raw: &str, clean: &str) -> bool {
        let (mapped, runs) = crate::prose::clean_runs(raw);
        if mapped != clean {
            return false;
        }
        let Ok(raw_spans) = pattern_spans(raw) else {
            return false;
        };
        let Ok(clean_spans) = pattern_spans(clean) else {
            return false;
        };
        for (start, end) in clean_spans {
            let Some((raw_start, raw_end)) = map_clean_span(&runs, start, end) else {
                return false;
            };
            if !raw_spans.contains(&(raw_start, raw_end)) {
                return false;
            }
        }
        true
    }

    /// Native import redaction. Before known values can break a credential
    /// pattern, scan the untouched raw and control-cleaned text. Fields are
    /// withheld whole when a known value would break a pattern, when cleanup
    /// adds or lengthens a credential capture the raw text did not expose, or
    /// when any unmasked credential span remains after normal redaction.
    /// Ordinary pattern-only redaction, including preserved named/bearer
    /// prefixes, is unchanged.
    pub(crate) fn redact_native(&self, input: Option<&str>, cap: usize) -> Redacted {
        let Some(raw) = input else {
            return self.redact_and_cap(None, cap);
        };
        let withheld = || Redacted {
            text: REDACTED.to_owned(),
            count: 1,
        };
        let clean = crate::prose::clean(raw);
        if self.patterns_overlap_known(raw) || self.patterns_overlap_known(&clean) {
            return withheld();
        }
        if clean != raw && !self.clean_preserves_captures(raw, &clean) {
            return withheld();
        }
        let redacted = self.redact_and_cap(Some(raw), cap);
        let rendered_clean = crate::prose::clean(&redacted.text);
        if self.patterns_match_unmasked(&redacted.text)
            || self.patterns_match_unmasked(&rendered_clean)
        {
            return Redacted {
                text: REDACTED.to_owned(),
                count: redacted.count + 1,
            };
        }
        redacted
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

/// Every applicable pattern match with its full match and confidential
/// interior, so a known value that overlaps a preserved prefix is visible.
fn pattern_match_spans(input: &str) -> Result<Vec<(usize, usize, usize, usize)>, ()> {
    let mut spans = Vec::new();
    for (pattern, keeps) in PATTERNS.iter() {
        for captures in pattern.captures_iter(input) {
            let captures = captures.map_err(|_| ())?;
            let Some(whole) = captures.get(0) else {
                continue;
            };
            let (start, end) = secret_bounds(&captures, *keeps, whole.start(), whole.end());
            spans.push((whole.start(), whole.end(), start, end));
        }
    }
    Ok(spans)
}

/// One cleaned range's exact raw coordinates, or none when it crosses a run
/// boundary created by removed text.
fn map_clean_span(
    runs: &[(usize, usize, usize)],
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let index = runs.partition_point(|(clean_start, _, len)| clean_start + len <= start);
    let &(clean_start, raw_start, len) = runs.get(index)?;
    if end > clean_start + len {
        return None;
    }
    let offset = start - clean_start;
    Some((raw_start + offset, raw_start + offset + end - start))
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
    fn native_redaction_scans_before_known_substitution() {
        let prefix = format!("{}-", "sk");
        let known = Redactor::default();
        known.use_known_values(&["FixtureVaultSegment".into()]);
        let contiguous = format!("{prefix}FixtureVaultSegmentSyntheticRemainderXYZ");
        assert_eq!(
            known
                .redact_native(Some(&contiguous), MESSAGE_TEXT_CAP)
                .text,
            REDACTED
        );
        let split = format!("{prefix}\u{7}FixtureVaultSegmentSyntheticRemainderXYZ");
        assert_eq!(
            known.redact_native(Some(&split), MESSAGE_TEXT_CAP).text,
            REDACTED
        );

        let normal = format!("prefix {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 suffix");
        let normal = Redactor::default()
            .redact_native(Some(&normal), MESSAGE_TEXT_CAP)
            .text;
        assert!(normal.starts_with("prefix "), "{normal}");
        assert!(normal.ends_with(" suffix"), "{normal}");
        assert!(!normal.contains("ABCDEFGHI"), "{normal}");

        let clean_only = format!("{prefix}\u{7}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456");
        assert_eq!(
            Redactor::default()
                .redact_native(Some(&clean_only), MESSAGE_TEXT_CAP)
                .text,
            REDACTED
        );

        // A cached literal inside a prefix-preserving token can break the
        // structural prefix or leave the rest of the token behind.
        let bearer = "Authorization: Bearer QinFixtureVaultSegmentTail";
        assert_eq!(
            known.redact_native(Some(bearer), MESSAGE_TEXT_CAP).text,
            REDACTED
        );
        let named = "apiKey = \"QinFixtureVaultSegmentTail\"";
        assert_eq!(
            known.redact_native(Some(named), MESSAGE_TEXT_CAP).text,
            REDACTED
        );

        // When the cached literal is the whole secret, the ordinary mask keeps
        // the field and its structural prefix intact.
        let safe_named = "pass = \"FixtureVaultSegment\"";
        assert_eq!(
            known.redact_native(Some(safe_named), MESSAGE_TEXT_CAP).text,
            "pass = \"[REDACTED]\""
        );

        // A plain credential must not hide a second one joined only after
        // control removal.
        let mixed = format!(
            "plain {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 and {prefix}\u{7}FixtureVaultSegmentSyntheticRemainderXYZ"
        );
        assert_eq!(
            known.redact_native(Some(&mixed), MESSAGE_TEXT_CAP).text,
            REDACTED
        );

        let plain = "A plain goal with no credentials.";
        assert_eq!(
            known.redact_native(Some(plain), MESSAGE_TEXT_CAP).text,
            plain
        );

        // A colour delimiter inside a Bearer token lengthens the cleaned
        // capture past the raw one, so the field is withheld.
        let colour = "Authorization: Bearer QaR\u{1b}[31mSyntheticRemainderXYZ\u{1b}[0m";
        assert_eq!(
            Redactor::default()
                .redact_native(Some(colour), MESSAGE_TEXT_CAP)
                .text,
            REDACTED
        );
        // An escape outside the token leaves the captures equal and only the
        // token is masked.
        let adjacent = "\u{1b}[31m Authorization: Bearer QaRSuffix\u{1b}[0m";
        assert_eq!(
            Redactor::default()
                .redact_native(Some(adjacent), MESSAGE_TEXT_CAP)
                .text,
            "\u{1b}[31m Authorization: Bearer [REDACTED]\u{1b}[0m"
        );

        // An OSC title or hyperlink can carry the same whole token while the
        // visible text splits it; the removed occurrence must not stand in.
        let osc_title = "\u{1b}]0;Authorization: Bearer QaRSyntheticFixtureRemainder\u{7} Authorization: Bearer QaR\u{1b}[31mSyntheticFixtureRemainder\u{1b}[0m";
        assert_eq!(
            known.redact_native(Some(osc_title), MESSAGE_TEXT_CAP).text,
            REDACTED
        );
        let osc_link = "\u{1b}]8;;https://example.invalid/Authorization: Bearer QaRSyntheticFixtureRemainder\u{7} Authorization: Bearer QaR\u{1b}[31mSyntheticFixtureRemainder\u{1b}[0m";
        assert_eq!(
            known.redact_native(Some(osc_link), MESSAGE_TEXT_CAP).text,
            REDACTED
        );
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
