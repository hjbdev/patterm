//! Confirms agy received a prompt, from its private session files.
//!
//! agy streams output without a live `user_message_chunk`, but records
//! explicit input before the model answers. Between turns it writes a row to
//! `logs/transcript_full.jsonl` at once (`transcript.jsonl` is the same but
//! cuts long prompts); during a turn (a steer) it files the input in the
//! session inbox, `messages/<uuid>.json`, within milliseconds and writes the
//! transcript row only after the current step, which can take minutes.
//! Neither is protocol, so an agy upgrade can break this; then the
//! prompt's delivery stays uncertain rather than wrongly confirmed.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::Value;

const MAX_READ_BYTES: u64 = 1024 * 1024;
pub(crate) const POLL: Duration = Duration::from_millis(250);

pub(crate) struct Receipt {
    session_id: String,
    text: String,
    image_types: Vec<String>,
    transcript: PathBuf,
    inbox: PathBuf,
    offset: u64,
    identity: Option<FileIdentity>,
    skip_partial: bool,
    seen: HashSet<String>,
    // agy stamps receipts to the second, and a newly created transcript can
    // hold replayed history, so byte offsets alone are not enough.
    sent_second: u64,
}

impl Receipt {
    /// Starts at the transcript's pre-dispatch end, so the same words sent
    /// again in a resumed conversation cannot match old history. None when
    /// nothing could confirm this prompt.
    pub fn new(
        brain: &Path,
        session_id: &str,
        text: &str,
        image_types: Vec<String>,
    ) -> Option<Self> {
        if (text.is_empty() && image_types.is_empty()) || !is_conversation_id(session_id) {
            return None;
        }
        let generated = brain.join(session_id).join(".system_generated");
        let transcript = generated.join("logs").join("transcript_full.jsonl");
        let (mut offset, mut identity, mut skip_partial) = (0, None, false);
        match File::open(&transcript) {
            Ok(mut file) => {
                let metadata = file.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                offset = metadata.len();
                identity = Some(FileIdentity::of(&metadata));
                if offset > 0 {
                    let mut last = [0u8];
                    file.seek(SeekFrom::Start(offset - 1)).ok()?;
                    file.read_exact(&mut last).ok()?;
                    skip_partial = last[0] != b'\n';
                }
            }
            // A new session has no transcript until its first input.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let inbox = generated.join("messages");
        let seen = names(&inbox);
        Some(Self {
            session_id: session_id.to_owned(),
            text: text.to_owned(),
            image_types,
            transcript,
            inbox,
            offset,
            identity,
            skip_partial,
            seen,
            sent_second: unix_millis(SystemTime::now()) / 1000 * 1000,
        })
    }

    /// None until the first current explicit user record appears; then
    /// whether it is this prompt. Background output never counts.
    pub fn poll(&mut self) -> Option<bool> {
        if let Some(verdict) = self.inbox_receipt() {
            return Some(verdict);
        }
        let mut file = match File::open(&self.transcript) {
            Ok(file) => file,
            Err(error)
                if self.identity.is_none() && error.kind() == std::io::ErrorKind::NotFound =>
            {
                return None;
            }
            Err(_) => return Some(false),
        };
        let metadata = file.metadata().ok()?;
        let identity = FileIdentity::of(&metadata);
        if !metadata.is_file()
            || metadata.len() < self.offset
            || self.identity.is_some_and(|known| known != identity)
        {
            return Some(false);
        }
        self.identity = Some(identity);
        if metadata.len() == self.offset {
            return None;
        }
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        (&mut file)
            .take(MAX_READ_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;
        let Some(last) = bytes.iter().rposition(|byte| *byte == b'\n') else {
            // One record larger than a read cannot be a prompt receipt.
            return (bytes.len() as u64 == MAX_READ_BYTES).then_some(false);
        };
        self.offset += last as u64 + 1;
        let text = String::from_utf8_lossy(&bytes[..last]);
        let mut lines = text.split('\n');
        if std::mem::take(&mut self.skip_partial) {
            lines.next();
        }
        for line in lines {
            let Ok(row) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if row.get("source").and_then(Value::as_str) != Some("USER_EXPLICIT")
                || row.get("type").and_then(Value::as_str) != Some("USER_INPUT")
            {
                continue;
            }
            match row
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(parse_timestamp)
            {
                Some(created) if created >= self.sent_second => {}
                _ => continue,
            }
            let content = row
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Some(
                wraps_request(content, &self.text)
                    && same_media(row.get("media"), &self.image_types),
            );
        }
        None
    }

    // The earliest new user record in the inbox is the receipt.
    fn inbox_receipt(&mut self) -> Option<bool> {
        let seen = &mut self.seen;
        let entries = std::fs::read_dir(&self.inbox).ok()?;
        let mut records = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if seen.contains(&name) || !name.ends_with(".json") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_READ_BYTES {
                seen.insert(name);
                continue;
            }
            // A record still being written is read again on the next poll.
            let Ok(record) = std::fs::read(entry.path())
                .map_err(drop)
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(drop))
            else {
                continue;
            };
            seen.insert(name);
            if record.get("sender").and_then(Value::as_str) != Some("user")
                || record.get("recipient").and_then(Value::as_str) != Some(&self.session_id)
            {
                continue;
            }
            let Some(at) = record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_timestamp)
            else {
                continue;
            };
            if at >= self.sent_second {
                records.push((
                    at,
                    record
                        .get("stepPayload")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                ));
            }
        }
        let (_, payload) = records.into_iter().min_by_key(|(at, _)| *at)?;
        Some(
            payload
                .as_deref()
                .and_then(inbox_input)
                .is_some_and(|(text, images)| {
                    text == self.text && same_images(&images, &self.image_types)
                }),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl FileIdentity {
    fn of(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            Self {}
        }
    }
}

fn names(directory: &Path) -> HashSet<String> {
    std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

// agy wraps explicit input as "<USER_REQUEST>\n{text}\n</USER_REQUEST>",
// sometimes with more after the closing tag on its own line.
fn wraps_request(content: &str, text: &str) -> bool {
    const START: &str = "<USER_REQUEST>\n";
    const END: &str = "\n</USER_REQUEST>";
    let Some(rest) = content
        .strip_prefix(START)
        .and_then(|rest| rest.strip_prefix(text))
    else {
        return false;
    };
    content.rfind(END) == Some(START.len() + text.len())
        && rest
            .strip_prefix(END)
            .is_some_and(|after| after.is_empty() || after.starts_with('\n'))
}

// Inline images land in the record's media list, one entry each, in order.
fn same_media(media: Option<&Value>, image_types: &[String]) -> bool {
    let entries = match media {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(entries)) => entries.as_slice(),
        Some(_) => return false,
    };
    entries
        .iter()
        .map(|entry| entry.get("mime_type").and_then(Value::as_str))
        .collect::<Option<Vec<_>>>()
        .is_some_and(|recorded| same_images(&recorded, image_types))
}

fn same_images(recorded: &[impl AsRef<str>], sent: &[String]) -> bool {
    recorded.len() == sent.len()
        && recorded.iter().zip(sent).all(|(recorded, sent)| {
            let recorded = recorded.as_ref();
            // agy may transcode an inline PNG to JPEG before recording it,
            // and sometimes keeps the PNG. No other conversion has been seen.
            recorded == sent || (sent == "image/png" && recorded == "image/jpeg")
        })
}

/// The text and image types of an inbox step: a protobuf whose field 1 is the
/// step type (14, user input), field 4 its source (3, explicit), and field 19
/// the user input. That holds the text as typed in field 2 and a field 9 for
/// each image, with its type in field 1.
pub(crate) fn inbox_input(payload: &str) -> Option<(String, Vec<String>)> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .ok()?;
    let step = proto_fields(&bytes)?;
    if first_int(&step, 1)? != 14 || first_int(&step, 4)? != 3 {
        return None;
    }
    let input = proto_fields(first_bytes(&step, 19)?)?;
    let text = first_bytes(&input, 2).unwrap_or_default();
    let mut images = Vec::new();
    for (number, value) in &input {
        if let (9, Field::Bytes(image)) = (number, value) {
            let image = proto_fields(image)?;
            images.push(String::from_utf8(first_bytes(&image, 1)?.to_vec()).ok()?);
        }
    }
    Some((String::from_utf8(text.to_vec()).ok()?, images))
}

enum Field<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

fn first_int(fields: &[(u64, Field<'_>)], number: u64) -> Option<u64> {
    fields
        .iter()
        .find(|(field, _)| *field == number)
        .and_then(|(_, value)| match value {
            Field::Int(value) => Some(*value),
            Field::Bytes(_) => None,
        })
}

fn first_bytes<'a>(fields: &[(u64, Field<'a>)], number: u64) -> Option<&'a [u8]> {
    fields
        .iter()
        .find(|(field, _)| *field == number)
        .and_then(|(_, value)| match value {
            Field::Bytes(bytes) => Some(*bytes),
            Field::Int(_) => None,
        })
}

// Varint and length-delimited fields; fixed-width ones are skipped.
fn proto_fields(bytes: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut fields = Vec::new();
    let mut index = 0;
    let varint = |index: &mut usize| -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..49).step_by(7) {
            let byte = *bytes.get(*index)?;
            *index += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    };
    while index < bytes.len() {
        let key = varint(&mut index)?;
        if key < 8 {
            return None;
        }
        let value = match key & 7 {
            0 => Field::Int(varint(&mut index)?),
            2 => {
                let length = usize::try_from(varint(&mut index)?).ok()?;
                let value = bytes.get(index..index.checked_add(length)?)?;
                index += length;
                Field::Bytes(value)
            }
            wire @ (1 | 5) => {
                index += if wire == 1 { 8 } else { 4 };
                if index > bytes.len() {
                    return None;
                }
                continue;
            }
            _ => return None,
        };
        fields.push((key >> 3, value));
    }
    Some(fields)
}

pub(crate) fn is_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |elapsed| {
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    })
}

/// Milliseconds since the epoch for the RFC 3339 times agy writes, such as
/// `2026-12-03T12:56:57Z` or `2026-12-03T12:56:56.921567422Z`.
pub(crate) fn parse_timestamp(text: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
    {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let mut rest = &text[19..];
    let mut millis = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let padded = format!("{:0<3}", &fraction[..digits.min(3)]);
        millis = padded.parse::<i64>().ok()?;
        rest = &fraction[digits..];
    }
    let offset_minutes = match rest {
        "Z" | "z" => 0,
        zone if zone.len() == 6
            && matches!(zone.as_bytes()[0], b'+' | b'-')
            && zone.as_bytes()[3] == b':' =>
        {
            let minutes = zone[1..3].parse::<i64>().ok()? * 60 + zone[4..6].parse::<i64>().ok()?;
            if zone.starts_with('-') {
                -minutes
            } else {
                minutes
            }
        }
        _ => return None,
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * m + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_minutes * 60;
    u64::try_from(seconds * 1000 + millis).ok()
}
