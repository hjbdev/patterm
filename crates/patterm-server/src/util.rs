//! Shared lightweight helpers across the server.

/// Trims leading and trailing whitespace and line terminators matching
/// ECMA-262 `String.prototype.trim` (excludes U+0085, includes U+FEFF).
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
