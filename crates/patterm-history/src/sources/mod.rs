//! Native transcripts: where each agent CLI keeps them, and parsers that
//! read them into conversations exactly as the TypeScript adapters did.

mod agy;
mod claude;
mod codex;
#[cfg(test)]
mod goldens;
mod opencode;

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::js;
use crate::read::Provider;

/// Files up to this size are hashed when fingerprinted.
const MAX_HASH_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedConversation {
    pub provider: Provider,
    pub provider_conversation_id: String,
    pub title: Option<String>,
    /// The cap the parser cut the title at, so an importer can guard a
    /// secret value the cut left partly exposed.
    #[serde(skip_serializing)]
    pub title_truncated: Option<usize>,
    pub cwd: Option<String>,
    pub provider_version: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub ended_at: Option<String>,
    pub status: &'static str,
    pub source_path: String,
    pub metadata: Value,
    pub messages: Vec<ParsedMessage>,
    pub usage: Vec<ParsedUsage>,
    pub rate_limits: Vec<RateLimit>,
    pub rate_limit_readings: Vec<RateLimitReading>,
    pub skills: Vec<SkillUse>,
    pub media: Vec<ParsedMedia>,
}

/// One message of a native transcript, as the history parsers read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMessage {
    pub provider_message_id: Option<String>,
    pub parent_provider_message_id: Option<String>,
    pub turn_id: Option<String>,
    pub seq: i64,
    pub role: &'static str,
    pub kind: &'static str,
    pub text: String,
    pub tool_name: Option<String>,
    pub tool_status: Option<String>,
    pub tool_input_summary: Option<String>,
    pub tool_output_summary: Option<String>,
    pub provider_created_at: Option<String>,
    pub token_count: Option<i64>,
    pub metadata: Value,
}

impl ParsedMessage {
    fn new(role: &'static str, kind: &'static str, text: String) -> Self {
        Self {
            provider_message_id: None,
            parent_provider_message_id: None,
            turn_id: None,
            seq: 0,
            role,
            kind,
            text,
            tool_name: None,
            tool_status: None,
            tool_input_summary: None,
            tool_output_summary: None,
            provider_created_at: None,
            token_count: None,
            metadata: json!({}),
        }
    }
}

/// One model response. Input excludes cached tokens; output includes
/// reasoning, which is also reported on its own.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedUsage {
    pub model: Option<String>,
    pub occurred_at: Option<String>,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    /// The part of the cache writes cached for an hour.
    pub cache_write_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub cost_usd: Option<f64>,
    pub subagent: bool,
    /// The Claude Code session that also recorded this response, when
    /// OpenCode's claude-agent ran it.
    pub claude_session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RateLimit {
    pub key: String,
    pub label: String,
    pub used_percent: f64,
    pub window_minutes: Option<f64>,
    pub resets_at: Option<String>,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RateLimitReading {
    pub label: String,
    pub used_percent: f64,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkillUse {
    pub name: String,
    pub invoked_by: &'static str,
    pub occurred_at: Option<String>,
    pub subagent: bool,
}

/// An image the user pasted or the agent viewed. It stays in the native
/// transcript; `locator` says where to read it back.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedMedia {
    pub message_seq: Option<i64>,
    pub kind: &'static str,
    pub mime: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub name: Option<String>,
    pub occurred_at: Option<String>,
    pub locator: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedFile {
    pub provider: Provider,
    pub source_path: String,
    pub source_kind: &'static str,
    pub parser_version: &'static str,
    pub warnings: Vec<String>,
    pub conversations: Vec<ParsedConversation>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParseOptions {
    /// Only these conversations, when the fingerprint says which changed.
    pub provider_conversation_ids: Option<Vec<String>>,
    /// Conversations already imported from the file, read again after a
    /// parser change even where the parser would now skip them.
    pub imported_provider_conversation_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fingerprint {
    pub size_bytes: Option<i64>,
    pub mtime_ms: Option<i64>,
    pub content_hash: Option<String>,
    pub metadata: Value,
    pub digest: String,
}

impl Fingerprint {
    pub fn missing(path: &str) -> Self {
        Self {
            size_bytes: None,
            mtime_ms: None,
            content_hash: None,
            digest: "missing".to_owned(),
            metadata: json!({ "files": [{ "path": path, "exists": false, "sizeBytes": null, "mtimeMs": null, "contentHash": null }] }),
        }
    }
}

/// How a history source was added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Default,
    ManualFile,
    ManualDirectory,
    OpencodeDb,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ManualFile => "manual_file",
            Self::ManualDirectory => "manual_directory",
            Self::OpencodeDb => "opencode_db",
        }
    }
}

/// A place a CLI keeps its transcripts. `id` is its row in app.db's
/// `conversation_import_sources`, when it has one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, Serialize)]
pub struct Source {
    pub id: Option<String>,
    pub provider: Provider,
    pub kind: SourceKind,
    pub path: String,
}

impl Source {
    /// A path given by hand, as `ProviderHistoryDiscoveryService.candidateForPath`.
    pub fn for_path(provider: Provider, path: &str, id: Option<String>) -> Self {
        let file = fs::metadata(path).ok().map(|m| m.is_file());
        let kind = match (provider, file) {
            (Provider::Opencode, Some(true)) => SourceKind::OpencodeDb,
            (_, Some(true)) => SourceKind::ManualFile,
            _ => SourceKind::ManualDirectory,
        };
        Self {
            id,
            provider,
            kind,
            path: path.to_owned(),
        }
    }

    pub fn exists(&self) -> bool {
        Path::new(&self.path).exists()
    }
}

/// Every CLI's default history location. `env` is the environment agents
/// launch with, since `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `XDG_DATA_HOME`
/// move it.
pub fn default_sources(home: &Path, env: &dyn Fn(&str) -> Option<String>) -> Vec<Source> {
    [
        Provider::Claude,
        Provider::Codex,
        Provider::Opencode,
        Provider::Agy,
    ]
    .into_iter()
    .flat_map(|provider| Adapter::new(provider, None).default_sources(home, env))
    .collect()
}

/// One CLI's parser and file discovery.
#[derive(Debug, Clone)]
pub(crate) struct Adapter {
    pub provider: Provider,
    /// Claude replies Patterm recorded as quiet.
    quiet_replies: Option<PathBuf>,
}

impl Adapter {
    pub fn new(provider: Provider, quiet_replies: Option<PathBuf>) -> Self {
        Self {
            provider,
            quiet_replies,
        }
    }

    pub fn parser_version(&self) -> &'static str {
        match self.provider {
            Provider::Claude => claude::PARSER_VERSION,
            Provider::Codex => codex::PARSER_VERSION,
            Provider::Opencode => opencode::PARSER_VERSION,
            Provider::Agy => agy::PARSER_VERSION,
        }
    }

    fn default_sources(&self, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> Vec<Source> {
        let (path, kind) = match self.provider {
            Provider::Claude => (claude::default_path(home, env), SourceKind::Default),
            Provider::Codex => (codex::default_path(home, env), SourceKind::Default),
            Provider::Opencode => (opencode::default_path(home), SourceKind::OpencodeDb),
            Provider::Agy => (agy::default_path(home), SourceKind::Default),
        };
        vec![Source {
            id: None,
            provider: self.provider,
            kind,
            path: path_string(&path),
        }]
    }

    pub fn discover_files(&self, source: &str) -> Vec<String> {
        match self.provider {
            Provider::Claude => claude::discover(source),
            Provider::Codex => codex::discover(source),
            Provider::Opencode => opencode::discover(source),
            Provider::Agy => agy::discover(source),
        }
    }

    /// Files changed since a watermark, for parsers that can tell without
    /// reading them.
    pub fn discover_files_since(
        &self,
        source: &str,
        since_ms: i64,
        force: &[String],
    ) -> Option<Vec<String>> {
        match self.provider {
            Provider::Claude => Some(claude::discover_since(source, since_ms, force)),
            Provider::Codex => Some(codex::discover_since(source, since_ms, force)),
            Provider::Agy | Provider::Opencode => None,
        }
    }

    pub async fn fingerprint(&self, path: &str) -> std::io::Result<Fingerprint> {
        let owned = path.to_owned();
        let blocking = |fingerprint: fn(&str) -> std::io::Result<Fingerprint>| async move {
            tokio::task::spawn_blocking(move || fingerprint(&owned))
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))?
        };
        match self.provider {
            Provider::Claude => blocking(claude::fingerprint).await,
            Provider::Opencode => Ok(opencode::fingerprint(path).await),
            Provider::Codex | Provider::Agy => blocking(file_fingerprint).await,
        }
    }

    /// A stat-only fingerprint, compared with a stored one to skip a file
    /// unread.
    pub fn quick_fingerprint(&self, path: &str) -> Fingerprint {
        match self.provider {
            Provider::Claude => stat_fingerprint(&claude::with_subagents(path)),
            Provider::Codex | Provider::Agy => stat_fingerprint(&[path.to_owned()]),
            Provider::Opencode => opencode::stat_fingerprint(path),
        }
    }

    pub fn changed_conversations(
        &self,
        previous: Option<&Value>,
        current: &Value,
    ) -> Option<Vec<String>> {
        match self.provider {
            Provider::Opencode => opencode::changed_sessions(previous, current),
            _ => None,
        }
    }

    pub async fn parse(&self, path: &str, options: &ParseOptions) -> crate::Result<ParsedStream> {
        let owned = path.to_owned();
        let quiet = self.quiet_replies.clone();
        let blocking = |parse: fn(&str, Option<&Path>) -> std::io::Result<ParsedFile>| async move {
            let file = tokio::task::spawn_blocking(move || parse(&owned, quiet.as_deref()))
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))??;
            Ok::<_, crate::Error>(ParsedStream {
                parser_version: file.parser_version,
                warnings: file.warnings,
                conversations: Conversations::Ready(file.conversations.into_iter()),
            })
        };
        match self.provider {
            Provider::Claude => blocking(claude::parse).await,
            Provider::Codex => blocking(|path, _| codex::parse(path)).await,
            Provider::Agy => blocking(|path, _| agy::parse(path)).await,
            Provider::Opencode => {
                let mut warnings = Vec::new();
                let sessions = opencode::parse(path, options, &mut warnings).await?;
                Ok(ParsedStream {
                    parser_version: opencode::PARSER_VERSION,
                    warnings,
                    conversations: Conversations::Sessions(sessions),
                })
            }
        }
    }
}

/// A parsed file's conversations, read as they are needed.
pub(crate) struct ParsedStream {
    pub parser_version: &'static str,
    /// Grows while an OpenCode database is read.
    pub warnings: Vec<String>,
    conversations: Conversations,
}

enum Conversations {
    Ready(std::vec::IntoIter<ParsedConversation>),
    Sessions(opencode::Sessions),
}

impl ParsedStream {
    pub async fn next(&mut self) -> crate::Result<Option<ParsedConversation>> {
        match &mut self.conversations {
            Conversations::Ready(conversations) => Ok(conversations.next()),
            Conversations::Sessions(sessions) => sessions.next(&mut self.warnings).await,
        }
    }
}

/// The messages of one native transcript file, read as the importer reads
/// it. A task drawer shows a subagent's own transcript through this, so its
/// rows match what history shows for the same file.
pub fn transcript_messages(provider: Provider, path: &str) -> std::io::Result<Vec<ParsedMessage>> {
    let file = match provider {
        Provider::Claude => claude::parse(path, None)?,
        Provider::Agy => agy::parse(path)?,
        Provider::Codex => codex::parse(path)?,
        Provider::Opencode => {
            return Err(std::io::Error::other(
                "OpenCode keeps its sessions in a database, not a transcript file",
            ));
        }
    };
    Ok(file
        .conversations
        .into_iter()
        .next()
        .map(|conversation| conversation.messages)
        .unwrap_or_default())
}

pub(crate) fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The byte range of a JSONL record, so an image in it can be read back
/// without rescanning the file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Position {
    pub offset: u64,
    pub length: u64,
}

/// A JSONL file read one record at a time, as `readJsonl`. Blank lines are
/// skipped and unparseable ones become warnings; an unparseable last line
/// without a newline is a write in progress.
pub(crate) struct Jsonl {
    reader: BufReader<fs::File>,
    line_number: usize,
    offset: u64,
    pub warnings: Vec<String>,
    pub partial_trailing_line: bool,
    pub position: Position,
}

impl Jsonl {
    pub fn open(path: &str) -> std::io::Result<Self> {
        Ok(Self {
            reader: BufReader::with_capacity(256 * 1024, fs::File::open(path)?),
            line_number: 0,
            offset: 0,
            warnings: Vec::new(),
            partial_trailing_line: false,
            position: Position::default(),
        })
    }

    /// The next record, or `None` at the end of the file.
    pub fn next_record(&mut self) -> std::io::Result<Option<Value>> {
        let mut raw = Vec::new();
        loop {
            raw.clear();
            let read = self.reader.read_until(b'\n', &mut raw)?;
            if read == 0 {
                return Ok(None);
            }
            let complete = raw.last() == Some(&b'\n');
            if complete {
                raw.pop();
            }
            let length = raw.len() as u64;
            let offset = self.offset;
            self.offset += length + u64::from(complete);
            let text = String::from_utf8_lossy(&raw);
            if !complete {
                if js::trim(&text).is_empty() {
                    return Ok(None);
                }
                return Ok(match js::parse_json(&text) {
                    Ok(record) => {
                        self.position = Position { offset, length };
                        Some(record)
                    }
                    Err(_) => {
                        self.partial_trailing_line = true;
                        None
                    }
                });
            }
            self.line_number += 1;
            let line = text.strip_suffix('\r').unwrap_or(&text);
            if js::trim(line).is_empty() {
                continue;
            }
            match js::parse_json(line) {
                Ok(record) => {
                    self.position = Position { offset, length };
                    return Ok(Some(record));
                }
                Err(error) => self
                    .warnings
                    .push(format!("line {}: {error}", self.line_number)),
            }
        }
    }
}

/// Every file under `root` the predicate accepts, sorted. Unreadable
/// entries are skipped; a file root is checked itself.
pub(crate) fn walk_files(root: &str, accept: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::from(root)];
    while let Some(current) = stack.pop() {
        let Ok(meta) = fs::metadata(&current) else {
            continue;
        };
        if meta.is_file() {
            let path = path_string(&current);
            if accept(&path) {
                out.push(path);
            }
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        stack.extend(
            entries
                .flatten()
                .map(|entry| current.join(entry.file_name())),
        );
    }
    out.sort();
    out
}

/// A file's mtime as Node's `Math.round(stat.mtimeMs)`.
pub(crate) fn mtime_ms(meta: &fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    js::round(meta.mtime() as f64 * 1000.0 + meta.mtime_nsec() as f64 / 1e6) as i64
}

pub(crate) fn file_mtime_ms(path: &str) -> i64 {
    fs::metadata(path).map_or(0, |meta| mtime_ms(&meta))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn file_hash(path: &str) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// `digestJson`: the sha256 of `JSON.stringify(value)`.
pub(crate) fn digest_json(value: &Value) -> String {
    sha256_hex(js::stringify(value).as_bytes())
}

/// `statEntry`: a file's path, size, mtime and, for small files, hash.
pub(crate) fn stat_entry(path: &str, hash: bool) -> std::io::Result<Value> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(
            json!({ "path": path, "exists": false, "sizeBytes": null, "mtimeMs": null, "contentHash": null }),
        );
    };
    let content_hash = if hash && meta.is_file() && meta.len() <= MAX_HASH_BYTES {
        Some(file_hash(path)?)
    } else {
        None
    };
    Ok(json!({
        "path": path,
        "exists": true,
        "sizeBytes": meta.is_file().then_some(meta.len()),
        "mtimeMs": mtime_ms(&meta),
        "contentHash": content_hash,
    }))
}

/// `defaultFileFingerprint`.
pub(crate) fn file_fingerprint(path: &str) -> std::io::Result<Fingerprint> {
    let entry = stat_entry(path, true)?;
    let fingerprint = Fingerprint {
        size_bytes: entry["sizeBytes"].as_i64(),
        mtime_ms: entry["mtimeMs"].as_i64(),
        content_hash: entry["contentHash"].as_str().map(str::to_owned),
        metadata: json!({ "files": [entry] }),
        digest: String::new(),
    };
    Ok(Fingerprint {
        digest: digest_json(&fingerprint.metadata),
        ..fingerprint
    })
}

/// `statOnlyFingerprint`: stats without reading. Its digest equals
/// [`stat_digest`] of a stored fingerprint for the same unchanged files, and
/// its mtime is the newest of them.
pub(crate) fn stat_fingerprint(paths: &[String]) -> Fingerprint {
    let files: Vec<Value> = paths
        .iter()
        .map(|path| stat_entry(path, false).unwrap_or_else(|_| json!({})))
        .collect();
    let mtime = files
        .iter()
        .filter_map(|file| file["mtimeMs"].as_i64())
        .max();
    let digest = stat_digest(&Value::Array(files.clone())).unwrap_or_default();
    Fingerprint {
        size_bytes: files.first().and_then(|file| file["sizeBytes"].as_i64()),
        mtime_ms: mtime,
        content_hash: None,
        metadata: json!({ "files": files }),
        digest,
    }
}

/// The digest of a fingerprint's files without their hashes.
pub(crate) fn stat_digest(files: &Value) -> Option<String> {
    let files = files.as_array()?;
    let stats: Vec<Value> = files
        .iter()
        .map(|file| {
            let field = |name: &str| file.get(name).cloned();
            let mut entry = Map::new();
            for name in ["path", "exists", "sizeBytes", "mtimeMs"] {
                if let Some(value) = field(name) {
                    entry.insert(name.to_owned(), value);
                }
            }
            Value::Object(entry)
        })
        .collect();
    Some(digest_json(&Value::Array(stats)))
}

/// `value.key`: a missing key, or any key of a non-object, reads as null.
pub(crate) fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    value.get(key).unwrap_or(&NULL)
}

/// `value && typeof value === 'object'`, which arrays pass too.
pub(crate) fn is_object(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// `a ?? b`.
pub(crate) fn or_else<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if a.is_null() { b } else { a }
}

/// JavaScript truthiness.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `path.basename`.
pub(crate) fn basename(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

/// `nonNegative`: token counts from transcripts; anything else is zero.
pub(crate) fn non_negative(value: &Value) -> i64 {
    value
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| js::round(n) as i64)
}

/// `stringValue`: a non-blank string.
pub(crate) fn string_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !js::trim(text).is_empty())
        .map(str::to_owned)
}

/// `textFromUnknown`.
pub(crate) fn text_from_unknown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(text_from_unknown)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(record) => {
            for key in ["text", "content"] {
                if let Some(Value::String(text)) = record.get(key) {
                    return text.clone();
                }
            }
            if let Some(content @ Value::Array(_)) = record.get("content") {
                return text_from_unknown(content);
            }
            for key in ["input", "output"] {
                if let Some(Value::String(text)) = record.get(key) {
                    return text.clone();
                }
            }
            js::stringify(value)
        }
        _ => String::new(),
    }
}

/// `textFromUnknown(value) || null`.
pub(crate) fn text_or_none(value: &Value) -> Option<String> {
    Some(text_from_unknown(value)).filter(|text| !text.is_empty())
}

/// `valueAt`: follows a locator's pointer into a parsed record.
pub(crate) fn value_at<'a>(value: &'a Value, pointer: &[Value]) -> Option<&'a Value> {
    pointer
        .iter()
        .try_fold(value, |current, key| match (current, key) {
            (Value::Object(object), Value::String(key)) => object.get(key),
            (Value::Object(object), Value::Number(n)) => object.get(&js::js_number(n.as_f64()?)),
            (Value::Array(items), Value::Number(n)) => {
                items.get(usize::try_from(n.as_u64()?).ok()?)
            }
            (Value::Array(items), Value::String(key)) => items.get(key.parse::<usize>().ok()?),
            _ => None,
        })
}

static IMAGE_DATA_URI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^data:(image/[\w.+-]+);base64,").expect("a valid pattern"));

/// Fields of a [`ParsedMedia`] other than what the image itself gives.
pub(crate) struct MediaFields {
    pub message_seq: Option<i64>,
    pub kind: &'static str,
    pub name: Option<String>,
    pub occurred_at: Option<String>,
    pub locator: Value,
}

/// `parsedImage`: indexes base64 data, or a data URI that names its type.
pub(crate) fn parsed_image(
    value: &Value,
    fallback_mime: &Value,
    fields: MediaFields,
) -> Option<ParsedMedia> {
    let value = value.as_str().filter(|v| !v.is_empty())?;
    let uri = IMAGE_DATA_URI.captures(value);
    let mime = match &uri {
        Some(captures) => captures.get(1).map_or("", |m| m.as_str()).to_owned(),
        None => fallback_mime.as_str().unwrap_or_default().to_owned(),
    };
    if !mime.starts_with("image/") || (uri.is_none() && value.starts_with("data:")) {
        return None;
    }
    let data = match &uri {
        Some(captures) => &value[captures.get(0).map_or(0, |m| m.end())..],
        None => value,
    };
    let bytes = node_base64(data);
    if bytes.is_empty() {
        return None;
    }
    Some(ParsedMedia {
        message_seq: fields.message_seq,
        kind: fields.kind,
        mime,
        sha256: sha256_hex(&bytes),
        size_bytes: bytes.len() as i64,
        name: fields.name,
        occurred_at: fields.occurred_at,
        locator: fields.locator,
    })
}

/// `Buffer.from(text, 'base64')`: skips characters outside the alphabet,
/// accepts the URL-safe one too, and stops at the first `=`.
pub(crate) fn node_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
}

/// JavaScript's `\s` as a class body.
const JS_SPACE: &str = r"\t\n\x0B\x0C\r\p{Zs}\x{2028}\x{2029}\x{FEFF}";

static USER_SKILL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?m)^<skill>[{JS_SPACE}]*<name>([^<]+)</name>")).expect("a valid pattern")
});
static READ_COMMAND: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(&format!(
        r"{B}(?:cat|sed|head|tail|nl|bat|less|more|awk|[Gg]et-[Cc]ontent|gc){B}",
        B = r"(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))"
    ))
    .expect("a valid pattern")
});
// Windows transcripts name the file with backslashes, doubled in the JSON arguments.
static SKILL_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\\/]skills[\\/]{1,2}([A-Za-z0-9][A-Za-z0-9_.:-]*)[\\/]{1,2}SKILL\.md")
        .expect("a valid pattern")
});
static REDIRECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r">>?[{JS_SPACE}]*[^{JS_SPACE}]+")).expect("a valid pattern")
});
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"'[^'\n]*'").expect("a valid pattern"));

const SHELL_TOOLS: &[&str] = &[
    "exec",
    "exec_command",
    "shell",
    "shell_command",
    "local_shell",
];

#[derive(Default)]
pub(crate) struct SkillOptions {
    pub subagent: bool,
    pub skill_file_reads: bool,
    pub finished_calls: bool,
}

/// `skillUsesFromMessages`: skill tool calls, user `<skill>` blocks and,
/// for Codex, shell reads of a SKILL.md, once per turn.
pub(crate) fn skill_uses(messages: &[ParsedMessage], options: &SkillOptions) -> Vec<SkillUse> {
    let mut uses = Vec::new();
    let mut read_in_turn = HashSet::new();
    let mut user_turn = 0;
    for message in messages {
        let occurred_at = message.provider_created_at.clone();
        let agent = |name: String| SkillUse {
            name,
            invoked_by: "agent",
            occurred_at: occurred_at.clone(),
            subagent: options.subagent,
        };
        if message.kind == "message" && message.role == "user" {
            user_turn += 1;
            for captures in USER_SKILL.captures_iter(&message.text) {
                uses.push(SkillUse {
                    name: js::trim(captures.get(1).map_or("", |m| m.as_str())).to_owned(),
                    invoked_by: "user",
                    occurred_at: occurred_at.clone(),
                    subagent: options.subagent,
                });
            }
            continue;
        }
        if !(message.kind == "tool_call"
            || (options.finished_calls && message.kind == "tool_result"))
        {
            continue;
        }
        if message
            .tool_name
            .as_deref()
            .is_some_and(|name| name.to_lowercase() == "skill")
        {
            if let Some(name) = skill_tool_name(message.tool_input_summary.as_deref()) {
                uses.push(agent(name));
            }
            continue;
        }
        let shell = SHELL_TOOLS.contains(&message.tool_name.as_deref().unwrap_or_default());
        if let (true, true, Some(input)) = (
            options.skill_file_reads,
            shell,
            message.tool_input_summary.as_deref(),
        ) {
            let mut names: Vec<String> = Vec::new();
            for name in skill_file_reads(input) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            for name in names {
                let turn = message
                    .turn_id
                    .clone()
                    .unwrap_or_else(|| format!("user:{user_turn}"));
                if read_in_turn.insert(format!("{turn}\u{0}{name}")) {
                    uses.push(agent(name));
                }
            }
        }
    }
    uses
}

/// Skill files a shell command reads. Escaped newlines split commands, and
/// separators inside single quotes stay in their command. A redirect target
/// is written, not read.
fn skill_file_reads(input: &str) -> Vec<String> {
    let mut decoded = String::with_capacity(input.len());
    let mut previous = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'n') && previous != Some('\\') {
            chars.next();
            decoded.push('\n');
            previous = Some('n');
            continue;
        }
        decoded.push(ch);
        previous = Some(ch);
    }
    let unquoted = QUOTED.replace_all(&decoded, |captures: &regex::Captures<'_>| {
        captures[0].replace([';', '&', '|'], " ")
    });
    unquoted
        .split([';', '&', '|', '\n'])
        .filter(|command| READ_COMMAND.is_match(command).unwrap_or(false))
        .flat_map(|command| {
            let command = REDIRECT.replace_all(command, "");
            SKILL_FILE
                .captures_iter(&command)
                .filter_map(|captures| captures.get(1).map(|m| m.as_str().to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn skill_tool_name(input: Option<&str>) -> Option<String> {
    let parsed = js::parse_json(input?).ok()?;
    string_value(&parsed["skill"]).or_else(|| string_value(&parsed["name"]))
}

/// The first line of trimmed text, cut to 120 UTF-16 units, with the cap when
/// it cut one.
pub(crate) fn first_line(value: &str) -> (String, Option<usize>) {
    const CAP: usize = 120;
    let text = js::trim(value);
    let line = text.split('\n').next().unwrap_or_default();
    let line = line.strip_suffix('\r').unwrap_or(line);
    let truncated = (js::len16(line) > CAP).then_some(CAP);
    (js::slice16(line, 0, CAP).into_owned(), truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_like_node() {
        assert_eq!(node_base64("aGk=garbage"), b"hi");
        assert_eq!(node_base64("a G\nk"), b"hi");
        assert_eq!(node_base64("_-8"), vec![0xff, 0xef]);
        assert_eq!(node_base64("aGk*aGk"), vec![104, 105, 26, 26]);
        assert_eq!(node_base64("abc"), vec![105, 183]);
    }

    #[test]
    fn finds_skill_reads() {
        assert_eq!(
            skill_file_reads("cat ~/.agents/skills/ship/SKILL.md"),
            ["ship"]
        );
        assert_eq!(
            skill_file_reads("echo x > ~/skills/ship/SKILL.md"),
            Vec::<String>::new()
        );
        assert_eq!(
            skill_file_reads("sed -n '1,2p;3q' /a/skills/x/SKILL.md"),
            ["x"]
        );
    }
}
