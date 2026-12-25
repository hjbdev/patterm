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

/// Shown under a video in the user's row, so the owner knows the agent got
/// the file's path rather than the video itself.
pub(super) const VIDEO_DETAIL: &str = "Video · sent to the agent as a file path";

/// What an agent reads about a video: where the original is, and that it
/// has to open the file with its own tools. `linked` when the file also
/// went as a link the harness may read itself.
pub(super) fn video_note(
    attachment: &patterm_protocol::harness_host::PromptAttachment,
    linked: bool,
) -> String {
    let size = if attachment.size < 1024 * 1024 {
        format!("{} KiB", attachment.size.div_ceil(1024))
    } else {
        format!("{:.1} MiB", attachment.size as f64 / (1024.0 * 1024.0))
    };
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

/// Rejects local host attachments and local host-path references on remote
/// Sprites sandbox sessions so host files and paths cannot leak to the agent.
pub(super) fn validate_remote_prompt(
    prompt: &patterm_protocol::harness_host::Prompt,
    remote_cwd: &str,
) -> Result<(), String> {
    if !prompt.attachments.is_empty() {
        return Err("Local host file attachments are not allowed in Sprites sandboxes".into());
    }
    for reference in &prompt.references {
        let rel = reference.relative_path.trim();
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains('\0')
            || std::path::Path::new(rel).components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(format!(
                "Disallowed file reference '{}' in Sprites sandbox",
                reference.relative_path
            ));
        }
        let path = reference.path.to_string_lossy();
        if !path.is_empty() && !path.starts_with(remote_cwd) {
            return Err(format!(
                "Local host file reference '{}' is not allowed in Sprites sandboxes",
                reference.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use patterm_protocol::harness_host::{Prompt, PromptAttachment, PromptReference};

    use super::validate_remote_prompt;

    #[test]
    fn remote_prompt_validation_blocks_host_attachments_and_paths() {
        let ok = Prompt {
            client_message_id: "1".into(),
            text: "inspect".into(),
            references: vec![PromptReference {
                path: PathBuf::from("/workspace/repo/src/lib.rs"),
                name: "lib.rs".into(),
                relative_path: "src/lib.rs".into(),
                directory: false,
            }],
            attachments: Vec::new(),
        };
        assert!(validate_remote_prompt(&ok, "/workspace/repo").is_ok());

        let with_attachment = Prompt {
            attachments: vec![PromptAttachment {
                path: PathBuf::from("/home/user/secret.png"),
                name: "secret.png".into(),
                mime: "image/png".into(),
                size: 10,
                data: None,
            }],
            ..ok.clone()
        };
        assert!(validate_remote_prompt(&with_attachment, "/workspace/repo").is_err());

        let with_host_ref = Prompt {
            references: vec![PromptReference {
                path: PathBuf::from("/home/user/project/src/lib.rs"),
                name: "lib.rs".into(),
                relative_path: "src/lib.rs".into(),
                directory: false,
            }],
            attachments: Vec::new(),
            ..ok.clone()
        };
        assert!(validate_remote_prompt(&with_host_ref, "/workspace/repo").is_err());

        let with_traversal = Prompt {
            references: vec![PromptReference {
                path: PathBuf::new(),
                name: "passwd".into(),
                relative_path: "../../etc/passwd".into(),
                directory: false,
            }],
            attachments: Vec::new(),
            ..ok
        };
        assert!(validate_remote_prompt(&with_traversal, "/workspace/repo").is_err());
    }
}
