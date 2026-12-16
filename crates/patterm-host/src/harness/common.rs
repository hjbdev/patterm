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

/// A path as the agents' TUIs write it: quoted when it holds whitespace
/// or ends in punctuation, unless it holds a quote itself.
pub(super) fn quoted_path(path: &str) -> String {
    let quoted = (path.chars().any(char::is_whitespace) || path.ends_with(PUNCTUATION))
        && !path.contains('"');
    if quoted {
        format!("\"{path}\"")
    } else {
        path.to_owned()
    }
}

/// A file reference as Claude Code and agy read it: `@path`.
pub(super) fn reference_token(path: &str) -> String {
    format!("@{}", quoted_path(path))
}

/// Where `text` holds one of `forms` as a whole token: at the start or
/// after whitespace, and followed by optional sentence punctuation and then
/// whitespace or the end. So `@src/a.ts` is not found in `@src/a.ts.bak`.
fn tokens(text: &str, forms: &[String]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some((start, _)) = text[from..]
        .char_indices()
        .next()
        .map(|(i, c)| (from + i, c))
    {
        let preceded = text[..start]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        let end = preceded
            .then(|| {
                forms.iter().find_map(|form| {
                    let rest = text[start..].strip_prefix(form.as_str())?;
                    rest.trim_start_matches(PUNCTUATION)
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace)
                        .then_some(start + form.len())
                })
            })
            .flatten();
        match end {
            Some(end) => {
                found.push((start, end));
                from = end;
            }
            None => from = start + text[start..].chars().next().map_or(1, char::len_utf8),
        }
        if from >= text.len() {
            break;
        }
    }
    found
}

fn reference_forms(path: &str) -> Vec<String> {
    vec![format!("@\"{path}\""), format!("@{path}")]
}

/// Whether `text` already names `path` as an `@` reference, quoted or not.
pub(super) fn contains_reference_token(text: &str, path: &str) -> bool {
    !tokens(text, &reference_forms(path)).is_empty()
}

/// Replaces every `@` reference to `path` with `replacement`.
pub(super) fn replace_reference_token(text: &str, path: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in tokens(text, &reference_forms(path)) {
        out.push_str(&text[last..start]);
        out.push_str(replacement);
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// Whether `text` holds `path` as a plain path, optionally quoted.
pub(super) fn contains_plain_path(text: &str, path: &str) -> bool {
    let forms = [
        format!("\"{path}\""),
        format!("\"{path}"),
        format!("{path}\""),
        path.to_owned(),
    ];
    !tokens(text, &forms).is_empty()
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
    if path_only(attachment) {
        return Err(format!(
            "{} is sent as a file path, not inline",
            attachment.name
        ));
    }
    if let Some(data) = &attachment.data {
        return Ok(data.clone());
    }
    let bytes = tokio::fs::read(&attachment.path)
        .await
        .map_err(|error| format!("could not read {}: {error}", attachment.name))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Whether an upload is a video, which no harness takes inline: it goes as
/// its path, with [`video_note`].
pub(super) fn is_video(attachment: &patterm_protocol::harness_host::PromptAttachment) -> bool {
    attachment.mime.starts_with("video/")
}

/// Whether an upload goes as its path: videos, large files and types no
/// harness takes inline.
pub(super) fn path_only(attachment: &patterm_protocol::harness_host::PromptAttachment) -> bool {
    attachment.path_only || is_video(attachment)
}

/// Shown under a video in the user's row, so the owner knows the agent got
/// the file's path rather than the video itself.
pub(super) const VIDEO_DETAIL: &str = "Video · sent to the agent as a file path";

/// Shown under a non-video file sent as its path.
pub(super) const FILE_DETAIL: &str = "File · sent to the agent as a file path";

fn attachment_size(size: u64) -> String {
    if size < 1024 * 1024 {
        format!("{} KiB", size.div_ceil(1024))
    } else {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    }
}

/// What an agent reads about a video: where the original is, and that it
/// has to open the file with its own tools. `linked` when the file also
/// went as a link the harness may read itself.
pub(super) fn video_note(
    attachment: &patterm_protocol::harness_host::PromptAttachment,
    linked: bool,
) -> String {
    let size = attachment_size(attachment.size);
    let how = if linked {
        "If you can't watch it directly, open that file with your own tools"
    } else {
        "Patterm can't pass video to you directly, so open that file with your own tools"
    };
    format!(
        "[Attached video \"{}\" ({}, {size}) is saved at {}. {how}, such as ffprobe for its details or ffmpeg to extract frames to look at.]",
        attachment.name,
        attachment.mime,
        attachment.path.display(),
    )
}

/// What an agent reads about a non-video file sent as its path. The exact
/// wording is the same in every harness so clients can recognise it.
pub(super) fn file_note(attachment: &patterm_protocol::harness_host::PromptAttachment) -> String {
    format!(
        "[Attached file \"{}\" ({}, {}) is saved at {}. Patterm can't pass this file to you directly, so open that file with your own tools.]",
        attachment.name,
        attachment.mime,
        attachment_size(attachment.size),
        attachment.path.display(),
    )
}
