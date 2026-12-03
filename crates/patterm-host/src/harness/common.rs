//! What the harness adapters share.

use std::sync::{Arc, Mutex};

use super::sessions::lock;

/// A running driver, shared with the calls in flight. Stopping takes it;
/// the drivers stop their agent when the last reference drops.
pub(super) struct Held<D>(Mutex<Option<Arc<D>>>);

impl<D> Held<D> {
    pub fn new(driver: D) -> Self {
        Self(Mutex::new(Some(Arc::new(driver))))
    }

    pub fn get(&self) -> Result<Arc<D>, String> {
        lock(&self.0)
            .clone()
            .ok_or_else(|| "the session has stopped".to_owned())
    }

    pub fn take(&self) -> Option<Arc<D>> {
        lock(&self.0).take()
    }
}

/// Characters that end a sentence, so a path ending in one is quoted to
/// keep it, as `@"notes!"`.
const PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', ')'];

/// A file reference as Claude Code and agy read it: `@path`, quoted when
/// the path holds whitespace or ends in punctuation.
pub(super) fn reference_token(path: &str) -> String {
    let quoted = (path.chars().any(char::is_whitespace) || path.ends_with(PUNCTUATION))
        && !path.contains('"');
    if quoted {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// Whether `text` already names `path` as a whole token, quoted or not, so
/// `@src/a.ts` is not found inside `@src/a.ts.bak`.
pub(super) fn contains_reference_token(text: &str, path: &str) -> bool {
    let quoted = format!("@\"{path}\"");
    let plain = format!("@{path}");
    text.char_indices().any(|(start, _)| {
        let preceded = text[..start]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        preceded
            && [&quoted, &plain].into_iter().any(|token| {
                text[start..]
                    .strip_prefix(token.as_str())
                    .is_some_and(|rest| {
                        rest.trim_start_matches(PUNCTUATION)
                            .chars()
                            .next()
                            .is_none_or(char::is_whitespace)
                    })
            })
    })
}

/// The prompt text with every reference it doesn't already name appended
/// as a token, as today's Claude and agy services send it.
pub(super) fn text_with_references(
    text: &str,
    references: &[patterm_protocol::harness_host::PromptReference],
) -> String {
    std::iter::once(text.trim().to_owned())
        .chain(
            references
                .iter()
                .filter(|reference| !contains_reference_token(text, &reference.relative_path))
                .map(|reference| reference_token(&reference.relative_path)),
        )
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// An upload's bytes, base64: those the server validated, or the file.
pub(super) async fn attachment_data(
    attachment: &patterm_protocol::harness_host::PromptAttachment,
) -> Result<String, String> {
    use base64::Engine as _;
    if let Some(data) = &attachment.data {
        return Ok(data.clone());
    }
    let bytes = tokio::fs::read(&attachment.path)
        .await
        .map_err(|error| format!("could not read {}: {error}", attachment.name))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}
