use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::SystemTime;

use regex::Regex;
use serde_json::{Map, Value};

use super::{regex, subagent_id_of};

const MAX_READ_BYTES: usize = 1024 * 1024;
const OVERSIZE_SCAN_CHUNK: usize = 64 * 1024;
const MAX_OVERSIZE_SCAN_BYTES: u64 = 64 * 1024 * 1024;

static OVERSIZE_FIELDS: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
        regex(r#"(?:^|[^\\])"step_index"\s*:\s*(\d+)"#),
        regex(r#"(?:^|[^\\])"type"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"source"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"status"\s*:\s*"([A-Z_]+)""#),
        regex(r#"(?:^|[^\\])"created_at"\s*:\s*"([^"]+)""#),
    ]
});

/// Reads a JSONL file as it grows, a bounded chunk at a time.
pub(super) struct Tail {
    path: Option<PathBuf>,
    offset: u64,
    identity: Option<(u64, u64)>,
    skip_partial: bool,
    pub(super) modified: Option<SystemTime>,
    pub(super) has_more: bool,
}

impl Tail {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            offset: 0,
            identity: None,
            skip_partial: false,
            modified: None,
            has_more: false,
        }
    }

    pub(super) fn rewind(&mut self) {
        self.offset = 0;
        self.skip_partial = false;
        self.has_more = false;
    }

    pub(super) fn read_new_lines(&mut self) -> Vec<String> {
        self.has_more = false;
        let Some(path) = &self.path else {
            return Vec::new();
        };
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let Ok(metadata) = file.metadata() else {
            return Vec::new();
        };
        if !metadata.is_file() {
            return Vec::new();
        }
        self.modified = metadata.modified().ok();
        let identity = file_identity(&metadata);
        let size = metadata.len();
        // A replaced or truncated file starts again.
        if self.identity.is_some_and(|known| known != identity) || size < self.offset {
            self.rewind();
        }
        self.identity = Some(identity);
        if size <= self.offset {
            return Vec::new();
        }
        let mut buffer = Vec::new();
        if file.seek(SeekFrom::Start(self.offset)).is_err()
            || (&mut file)
                .take(MAX_READ_BYTES as u64)
                .read_to_end(&mut buffer)
                .is_err()
            || buffer.is_empty()
        {
            return Vec::new();
        }
        let Some(last) = buffer.iter().rposition(|byte| *byte == b'\n') else {
            return if buffer.len() < MAX_READ_BYTES {
                Vec::new()
            } else {
                self.skip_oversized(&mut file, &buffer, size)
            };
        };
        self.offset += last as u64 + 1;
        self.has_more = self.offset < size;
        let text = String::from_utf8_lossy(&buffer[..last]);
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        if std::mem::take(&mut self.skip_partial) && !lines.is_empty() {
            lines.remove(0);
        }
        lines.retain(|line| !line.trim().is_empty());
        lines
    }

    // One record beyond a read, such as a huge tool output: scan to its end
    // so the cursor never stalls, and keep only the fields that matter.
    fn skip_oversized(&mut self, file: &mut File, head: &[u8], size: u64) -> Vec<String> {
        let mut position = self.offset + head.len() as u64;
        let limit = size.min(self.offset + MAX_OVERSIZE_SCAN_BYTES);
        let mut chunk = vec![0; OVERSIZE_SCAN_CHUNK];
        let mut tail_text = String::new();
        while position < limit {
            let wanted = usize::try_from((limit - position).min(OVERSIZE_SCAN_CHUNK as u64))
                .unwrap_or(OVERSIZE_SCAN_CHUNK);
            let read = match file.read(&mut chunk[..wanted]) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            if let Some(newline) = chunk[..read].iter().position(|byte| *byte == b'\n') {
                tail_text.push_str(&String::from_utf8_lossy(&chunk[..newline]));
                self.offset = position + newline as u64 + 1;
                self.has_more = self.offset < size;
                if std::mem::take(&mut self.skip_partial) {
                    return Vec::new();
                }
                let head = String::from_utf8_lossy(&head[..head.len().min(64 * 1024)]);
                return summarize_oversized(&head, keep_end(&tail_text))
                    .into_iter()
                    .collect();
            }
            tail_text.push_str(&String::from_utf8_lossy(&chunk[..read]));
            tail_text = keep_end(&tail_text).to_owned();
            position += read as u64;
        }
        // Past the scan cap: drop the rest of the record once its newline comes.
        if position >= self.offset + MAX_OVERSIZE_SCAN_BYTES && position < size {
            self.offset = position;
            self.skip_partial = true;
            self.has_more = true;
        }
        Vec::new()
    }
}

fn keep_end(text: &str) -> &str {
    let mut start = text.len().saturating_sub(16_384);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn summarize_oversized(head: &str, tail: &str) -> Option<String> {
    let find = |pattern: &Regex| {
        pattern
            .captures(head)
            .or_else(|| pattern.captures(tail))
            .map(|captures| captures[1].to_owned())
    };
    let [step, kind, source, status, created_at] = &*OVERSIZE_FIELDS;
    let kind = find(kind)?;
    let mut row = Map::new();
    if let Some(step) = find(step).and_then(|step| step.parse::<i64>().ok()) {
        row.insert("step_index".into(), step.into());
    }
    row.insert("type".into(), kind.into());
    for (key, pattern) in [
        ("source", source),
        ("status", status),
        ("created_at", created_at),
    ] {
        if let Some(value) = find(pattern) {
            row.insert(key.into(), value.into());
        }
    }
    let id = subagent_id_of(&Value::String(head.to_owned()))
        .or_else(|| subagent_id_of(&Value::String(tail.to_owned())));
    let content = match id {
        Some(id) => serde_json::json!({ "conversationId": id }).to_string(),
        None => "[Antigravity record output truncated in Patterm]".into(),
    };
    row.insert("content".into(), content.into());
    Some(Value::Object(row).to_string())
}

fn file_identity(metadata: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev(), metadata.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        (0, 0)
    }
}
