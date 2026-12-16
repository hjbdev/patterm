//! The notes Patterm adds to a prompt for each path-only attachment (see
//! `patterm-host`'s `harness/common.rs`). They tell the agent where the file is. Some
//! harnesses echo them back as part of the user's text, so rows show an attachment instead.

use super::chat_row::VIDEO_DETAIL;
use super::types::{AttachmentKind, ChatAttachment};

const START: &str = "[Attached video \"";
const FILE_START: &str = "[Attached file \"";
const FILE_END: &str =
    ". Patterm can't pass this file to you directly, so open that file with your own tools.]";
const SAVED: &str = ") is saved at ";
/// Whether the file also went as a link changes the wording.
const ENDS: [&str; 2] = [
    ". Patterm can't pass video to you directly, so open that file with your own tools, such as ffprobe for its details or ffmpeg to extract frames to look at.]",
    ". If you can't watch it directly, open that file with your own tools, such as ffprobe for its details or ffmpeg to extract frames to look at.]",
];

struct Note<'a> {
    name: &'a str,
    size: &'a str,
    video: bool,
}

/// Takes the notes off the end of a prompt and shows each file once in `attachments`.
/// `None` when there are none. Text that only resembles a note stays as the user wrote it.
pub(super) fn take(text: &str, attachments: &mut Vec<ChatAttachment>) -> Option<String> {
    let mut rest = text.trim_end();
    let mut notes = Vec::new();
    // Codex adds the paths of other uploads among the notes. Those stay.
    let mut paths = Vec::new();
    loop {
        if let Some((head, note)) = split_note(rest) {
            notes.push(note);
            rest = head.trim_end();
        } else if let Some((head, path)) = split_upload(rest) {
            paths.push(path);
            rest = head.trim_end();
        } else {
            break;
        }
    }
    if notes.is_empty() {
        return None;
    }
    let mut described = vec![false; attachments.len()];
    for note in notes.iter().rev() {
        let kind = if note.video { "Video" } else { "File" };
        let detail = format!("{kind} · {}", note.size);
        let same = attachments
            .iter()
            .zip(&described)
            .position(|(a, done)| !done && a.video == note.video && a.name == note.name);
        if let Some(index) = same {
            described[index] = true;
            if attachments[index].detail.is_none()
                || attachments[index].detail.as_deref() == Some(VIDEO_DETAIL)
            {
                attachments[index].detail = Some(detail);
            }
        } else {
            described.push(true);
            attachments.push(ChatAttachment {
                name: note.name.to_owned(),
                detail: Some(detail),
                kind: AttachmentKind::File,
                video: note.video,
                ..ChatAttachment::default()
            });
        }
    }
    let mut kept = rest.to_owned();
    for path in paths.iter().rev() {
        if !kept.is_empty() {
            kept.push(' ');
        }
        kept.push_str(path);
    }
    Some(kept)
}

/// A title taken from a prompt with a note, which the server may have cut short: what the user
/// wrote before it, else the file's name.
pub(super) fn title(title: &str) -> Option<String> {
    let (typed, note) = [START, FILE_START]
        .into_iter()
        .filter_map(|prefix| title.split_once(prefix))
        .min_by_key(|(typed, _)| typed.len())?;
    let (name, facts) = note.split_once("\" (")?;
    if !facts.contains('/') {
        return None;
    }
    let typed = typed.trim();
    Some(if typed.is_empty() { name } else { typed }.to_owned())
}

/// The text before a note, and the note it ends with.
fn split_note(text: &str) -> Option<(&str, Note<'_>)> {
    let (body, prefix, video) = if let Some(body) = text.strip_suffix(FILE_END) {
        (body, FILE_START, false)
    } else {
        (
            ENDS.iter().find_map(|end| text.strip_suffix(end))?,
            START,
            true,
        )
    };
    let start = body.rfind(prefix)?;
    let (described, path) = body[start + prefix.len()..].rsplit_once(SAVED)?;
    let (name, facts) = described.rsplit_once("\" (")?;
    let (mime, size) = facts.split_once(", ")?;
    let (kind, subtype) = mime.split_once('/')?;
    if video != (kind == "video")
        || [kind, subtype].iter().any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-.+".contains(&b))
        })
    {
        return None;
    }
    let one_line = !name.is_empty() && !name.contains(['\n', '\r']);
    (one_line && is_size(size) && is_upload(path))
        .then_some((&text[..start], Note { name, size, video }))
}

/// The text before an upload's path, and the path it ends with, quoted if the prompt quoted it.
fn split_upload(text: &str) -> Option<(&str, &str)> {
    let start = match text.strip_suffix('"') {
        Some(body) => body.rfind('"')?,
        None => text.rfind(char::is_whitespace).map_or(0, |at| {
            at + text[at..].chars().next().map_or(0, char::len_utf8)
        }),
    };
    is_upload(text[start..].trim_matches('"')).then_some((&text[..start], &text[start..]))
}

/// `18 KiB` or `1.5 MiB`.
fn is_size(size: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match size.strip_suffix(" MiB") {
        Some(size) => size
            .split_once('.')
            .is_some_and(|(a, b)| digits(a) && digits(b)),
        None => size.strip_suffix(" KiB").is_some_and(digits),
    }
}

/// Where the server's `uploads.rs` saves a file: `…/uploads/<uuid>-<name>`.
fn is_upload(path: &str) -> bool {
    let mut parts = path.rsplit(['/', '\\']);
    let (file, folder) = (parts.next().unwrap_or(""), parts.next());
    let Some((id, name)) = file.split_at_checked(36) else {
        return false;
    };
    folder == Some("uploads")
        && parts.next().is_some()
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
        && name.strip_prefix('-').is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}
