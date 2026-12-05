//! Messages split into the passages that get vectors, as
//! `HistoryPassages.ts` splits them. Lengths count UTF-16 units; half of a
//! split surrogate pair becomes U+FFFD, as Node encodes it for hashing.

use sha2::{Digest, Sha256};

use crate::js;

/// Prose a person would remember. Tool calls and results stay keyword-only.
macro_rules! embedded_message_filter {
    () => {
        "kind in ('message', 'summary') and role in ('user', 'assistant', 'system')"
    };
}
pub(crate) use embedded_message_filter;

const TARGET_UNITS: usize = 1_000;
const MAX_UNITS: usize = 1_200;
/// Pasted logs run long; their opening identifies them.
const MAX_PASSAGES_PER_MESSAGE: usize = 2;
const MIN_UNITS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Passage {
    pub message_id: String,
    pub seq: i64,
    pub chunk: i64,
    pub text: String,
    pub content_hash: String,
}

pub(crate) fn message_passages(message_id: &str, seq: i64, text: &str) -> Vec<Passage> {
    let flat = flatten(text);
    let mut passages = Vec::new();
    if flat.len() < MIN_UNITS {
        return passages;
    }
    let mut start = 0;
    while start < flat.len() && passages.len() < MAX_PASSAGES_PER_MESSAGE {
        let end = passage_end(&flat, start);
        let text = String::from_utf16_lossy(&flat[start..end]);
        let text = js::trim(&text);
        if js::len16(text) >= MIN_UNITS {
            passages.push(Passage {
                message_id: message_id.to_owned(),
                seq,
                chunk: passages.len() as i64,
                text: text.to_owned(),
                content_hash: passage_hash(text),
            });
        }
        start = end;
    }
    passages
}

pub(crate) fn passage_hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// `text.replace(/\s+/g, ' ').trim()`.
pub(crate) fn flatten_text(text: &str) -> String {
    String::from_utf16_lossy(&flatten(text))
}

/// [`flatten_text`] in UTF-16 units.
fn flatten(text: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        if js::is_space(ch) {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(u16::from(b' '));
        }
        space = false;
        let mut units = [0; 2];
        out.extend_from_slice(ch.encode_utf16(&mut units));
    }
    out
}

/// Ends a passage at a sentence or word boundary between the target and the
/// maximum length.
fn passage_end(text: &[u16], start: usize) -> usize {
    if text.len() - start <= MAX_UNITS {
        return text.len();
    }
    let window = &text[start + TARGET_UNITS..start + MAX_UNITS];
    let is = |unit: u16, chars: &[u8]| chars.iter().any(|ch| u16::from(*ch) == unit);
    let sentence = window.windows(2).position(|pair| {
        is(pair[0], b".!?") && char::from_u32(u32::from(pair[1])).is_some_and(js::is_space)
    });
    if let Some(at) = sentence {
        return start + TARGET_UNITS + at + 1;
    }
    if let Some(at) = window.iter().rposition(|unit| *unit == u16::from(b' ')) {
        return start + TARGET_UNITS + at;
    }
    start + MAX_UNITS
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::Value;

    use super::message_passages;

    /// Passages and hashes as `HistoryPassages.ts` splits the same texts.
    #[test]
    fn splits_as_typescript_does() {
        let goldens: Value =
            serde_json::from_str(include_str!("../../tests/semantic/semantic.json")).unwrap();
        for case in goldens["passages"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let actual: Vec<Value> = message_passages("m", 0, text)
                .into_iter()
                .map(|passage| {
                    serde_json::json!({
                        "chunk": passage.chunk,
                        "text": passage.text,
                        "contentHash": passage.content_hash,
                    })
                })
                .collect();
            assert_eq!(&Value::Array(actual), &case["passages"], "{text:?}");
        }
    }
}
