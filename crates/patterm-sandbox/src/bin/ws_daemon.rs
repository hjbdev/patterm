//! Zero-dependency pure-Rust (`std` only) remote workspace daemon for Patterm
//! Sprites sandboxes.
//!
//! Built locally as `patterm-ws-daemon` (uploaded to the Sprite over Sprites 2
//! `/exec` stdin) and also directly compilable with `rustc --edition 2021 -O`
//! inside a Sprite if the host binary does not match the Sprite's architecture
//! or libc version.
//!
//! Speaks newline-delimited JSON-RPC 2.0 over stdin/stdout. File, list, search,
//! and git operations enforce strict canonical path confinement to `--root`.
//! `shell_exec` confines the starting working directory (`cwd`) to `--root`,
//! while the Sprites microVM itself is the isolation boundary for arbitrary
//! shell execution. On stdin EOF, all active child/background process groups
//! are terminated cleanly before exit.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::process::CommandExt as _;

const DAEMON_VERSION: &str = "patterm-ws-daemon 0.1.0";
const MAX_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const DEFAULT_READ_LIMIT: usize = 400;
const DEFAULT_LIST_LIMIT: usize = 500;
const DEFAULT_SEARCH_LIMIT: usize = 200;
const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
const SENSITIVE_ENV_KEYS: &[&str] = &[
    "SPRITES_TOKEN",
    "FLY_API_TOKEN",
    "PATTERM_SPRITES_TOKEN",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
];

// ---------------------------------------------------------------------------
// Minimal RFC 8259 JSON parser & serializer (std only)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Uint(n) => Some(*n),
            Self::Int(n) if *n >= 0 => Some(*n as u64),
            Self::Float(f) if *f >= 0.0 && f.fract() == 0.0 => Some(*f as u64),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&Json> {
        self.as_object()?.get(key)
    }

    fn encode(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(n) => out.push_str(&n.to_string()),
            Self::Uint(n) => out.push_str(&n.to_string()),
            Self::Float(f) => {
                if f.is_finite() {
                    out.push_str(&f.to_string());
                } else {
                    out.push_str("null");
                }
            }
            Self::Str(s) => write_escaped_str(s, out),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_escaped_str(k, out);
                    out.push(':');
                    v.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                out.push_str(&format!("\\u{code:04x}"));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a str) -> Result<Json, String> {
        let mut p = Self {
            bytes: input.as_bytes(),
            pos: 0,
        };
        let val = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err("trailing characters in JSON".to_owned());
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected end of JSON".to_owned());
        };
        match b {
            b'n' => self.expect_lit(b"null", Json::Null),
            b't' => self.expect_lit(b"true", Json::Bool(true)),
            b'f' => self.expect_lit(b"false", Json::Bool(false)),
            b'"' => self.parse_string().map(Json::Str),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected byte '{}' in JSON", b as char)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".to_owned());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return Err("unterminated escape".to_owned());
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((u32::from(code) - 0xD800) << 10)
                                            | (u32::from(low) - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
                                }
                            }
                        } else if let Some(ch) = char::from_u32(u32::from(code)) {
                            out.push(ch);
                        }
                    }
                    _ => return Err("invalid JSON escape sequence".to_owned()),
                }
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                let Some(ch) = rest.chars().next() else {
                    return Err("unterminated string".to_owned());
                };
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("short \\u escape".to_owned());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid \\u escape".to_owned())?;
        let val = u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\u".to_owned())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_owned())?;
        if is_float {
            let f: f64 = slice.parse().map_err(|_| "invalid float".to_owned())?;
            Ok(Json::Float(f))
        } else if slice.starts_with('-') {
            let n: i64 = slice.parse().map_err(|_| "invalid int".to_owned())?;
            Ok(Json::Int(n))
        } else {
            let n: u64 = slice.parse().map_err(|_| "invalid uint".to_owned())?;
            Ok(Json::Uint(n))
        }
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err("expected ',' or ']'".to_owned()),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':'".to_owned());
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err("expected ',' or '}'".to_owned()),
            }
        }
    }
}

fn obj(pairs: Vec<(&str, Json)>) -> Json {
    let mut map = BTreeMap::new();
    for (k, v) in pairs {
        map.insert(k.to_owned(), v);
    }
    Json::Object(map)
}

// ---------------------------------------------------------------------------
// Workspace daemon state & process management
// ---------------------------------------------------------------------------

struct ActiveFg {
    pid: u32,
    cancelled: Arc<AtomicBool>,
}

struct BgJob {
    command: String,
    cwd: String,
    pid: u32,
    child: Mutex<Child>,
    stdout: Arc<Mutex<Vec<u8>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    cancelled: AtomicBool,
    exit_code: Mutex<Option<i32>>,
}

struct Daemon {
    root: PathBuf,
    stdout_lock: Mutex<()>,
    jobs_lock: Mutex<()>,
    fg_procs: Mutex<HashMap<String, ActiveFg>>,
    bg_jobs: Mutex<HashMap<String, Arc<BgJob>>>,
    seq: AtomicU64,
}

#[derive(Debug)]
enum RpcError {
    Scope(String),
    MethodNotFound(String),
    Other(String),
}

impl Daemon {
    fn new(root: &Path) -> Result<Self, String> {
        let canonical = fs::canonicalize(root)
            .map_err(|e| format!("workspace root '{}' does not exist: {e}", root.display()))?;
        if !canonical.is_dir() {
            return Err(format!(
                "workspace root '{}' is not a directory",
                canonical.display()
            ));
        }
        Ok(Self {
            root: canonical,
            stdout_lock: Mutex::new(()),
            jobs_lock: Mutex::new(()),
            fg_procs: Mutex::new(HashMap::new()),
            bg_jobs: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(1),
        })
    }

    fn send_json(&self, val: &Json) {
        let mut line = val.encode();
        line.push('\n');
        let _guard = lock(&self.stdout_lock);
        let mut out = io::stdout().lock();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    }

    fn resolve_scoped(&self, raw: Option<&str>, allow_missing: bool) -> Result<PathBuf, RpcError> {
        let Some(input) = raw else {
            return Ok(self.root.clone());
        };
        if input.contains('\0') {
            return Err(RpcError::Scope("path contains NUL byte".to_owned()));
        }
        let trimmed = input.trim();
        if trimmed.is_empty() || trimmed == "." {
            return Ok(self.root.clone());
        }
        let joined = if Path::new(trimmed).is_absolute() {
            normalize_lexical(Path::new(trimmed))
        } else {
            normalize_lexical(&self.root.join(trimmed))
        };
        if joined != self.root && !joined.starts_with(&self.root) {
            return Err(RpcError::Scope(format!(
                "path escapes workspace root: {trimmed}"
            )));
        }

        let resolved = if fs::symlink_metadata(&joined).is_ok() {
            fs::canonicalize(&joined).map_err(|e| RpcError::Other(format!("{trimmed}: {e}")))?
        } else if allow_missing {
            let mut tail = Vec::new();
            let mut cur = joined.clone();
            while fs::symlink_metadata(&cur).is_err() {
                let Some(name) = cur.file_name() else {
                    break;
                };
                tail.push(name.to_os_string());
                let Some(parent) = cur.parent() else {
                    break;
                };
                cur = parent.to_path_buf();
            }
            let mut base = fs::canonicalize(&cur)
                .map_err(|e| RpcError::Other(format!("invalid ancestor for {trimmed}: {e}")))?;
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            normalize_lexical(&base)
        } else {
            return Err(RpcError::Other(format!("path does not exist: {trimmed}")));
        };

        if resolved != self.root && !resolved.starts_with(&self.root) {
            return Err(RpcError::Scope(format!(
                "path escapes workspace root: {trimmed}"
            )));
        }
        Ok(resolved)
    }

    fn rel_display(&self, abs: &Path) -> String {
        match abs.strip_prefix(&self.root) {
            Ok(rel) if rel.as_os_str().is_empty() => ".".to_owned(),
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => abs.to_string_lossy().into_owned(),
        }
    }

    fn handle_ping(&self) -> Result<Json, RpcError> {
        Ok(obj(vec![
            ("ok", Json::Bool(true)),
            ("root", Json::Str(self.root.to_string_lossy().into_owned())),
            ("pid", Json::Uint(u64::from(std::process::id()))),
            ("version", Json::Str(DAEMON_VERSION.to_owned())),
        ]))
    }

    fn handle_fs_read(&self, params: &Json) -> Result<Json, RpcError> {
        let raw_path = params
            .get("path")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Other("path is required".to_owned()))?;
        let target = self.resolve_scoped(Some(raw_path), false)?;
        let meta = fs::metadata(&target).map_err(|e| RpcError::Other(e.to_string()))?;
        if !meta.is_file() {
            return Err(RpcError::Other(format!("not a file: {raw_path}")));
        }
        if meta.len() as usize > MAX_READ_BYTES {
            return Err(RpcError::Other(format!(
                "file exceeds {MAX_READ_BYTES} byte read cap"
            )));
        }
        let raw = fs::read(&target).map_err(|e| RpcError::Other(e.to_string()))?;
        if raw.iter().take(8192).any(|&b| b == 0) {
            return Err(RpcError::Other(
                "refusing to read binary file as text".to_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&raw);
        let lines: Vec<&str> = text.lines().collect();
        let offset = params
            .get("offset")
            .and_then(Json::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = params
            .get("limit")
            .and_then(Json::as_u64)
            .unwrap_or(DEFAULT_READ_LIMIT as u64)
            .clamp(1, 2000) as usize;
        let start = offset.saturating_sub(1).min(lines.len());
        let end = (start + limit).min(lines.len());
        let mut numbered = String::new();
        for (idx, line) in lines[start..end].iter().enumerate() {
            if idx > 0 {
                numbered.push('\n');
            }
            let num = start + idx + 1;
            numbered.push_str(&format!("{num:>6}\t{line}"));
        }
        Ok(obj(vec![
            ("path", Json::Str(self.rel_display(&target))),
            ("total_lines", Json::Uint(lines.len() as u64)),
            ("offset", Json::Uint(offset as u64)),
            ("returned_lines", Json::Uint((end - start) as u64)),
            ("truncated", Json::Bool(end < lines.len())),
            ("content", Json::Str(numbered)),
        ]))
    }

    fn atomic_write(&self, target: &Path, content: &str) -> Result<(), RpcError> {
        let parent = target
            .parent()
            .ok_or_else(|| RpcError::Scope("target has no parent directory".to_owned()))?;
        fs::create_dir_all(parent).map_err(|e| RpcError::Other(e.to_string()))?;
        let real_parent = fs::canonicalize(parent).map_err(|e| RpcError::Other(e.to_string()))?;
        if real_parent != self.root && !real_parent.starts_with(&self.root) {
            return Err(RpcError::Scope(
                "parent directory escapes workspace root".to_owned(),
            ));
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let tmp = real_parent.join(format!(".patterm-ws-{}-{seq}.tmp", std::process::id()));
        let write_res = fs::write(&tmp, content.as_bytes());
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(RpcError::Other(err.to_string()));
        }
        if let Err(err) = fs::rename(&tmp, target) {
            let _ = fs::remove_file(&tmp);
            return Err(RpcError::Other(err.to_string()));
        }
        Ok(())
    }

    fn handle_fs_write(&self, params: &Json) -> Result<Json, RpcError> {
        let raw_path = params
            .get("path")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Other("path is required".to_owned()))?;
        let content = params
            .get("content")
            .and_then(Json::as_str)
            .ok_or_else(|| RpcError::Other("content must be a string".to_owned()))?;
        if content.len() > MAX_READ_BYTES {
            return Err(RpcError::Other("content exceeds size cap".to_owned()));
        }
        let target = self.resolve_scoped(Some(raw_path), true)?;
        self.atomic_write(&target, content)?;
        Ok(obj(vec![
            ("path", Json::Str(self.rel_display(&target))),
            ("bytes", Json::Uint(content.len() as u64)),
        ]))
    }

    fn handle_fs_edit(&self, params: &Json) -> Result<Json, RpcError> {
        let raw_path = params
            .get("path")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Other("path is required".to_owned()))?;
        let old_string = params
            .get("old_string")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::Other("old_string must be non-empty".to_owned()))?;
        let new_string = params
            .get("new_string")
            .and_then(Json::as_str)
            .ok_or_else(|| RpcError::Other("new_string must be a string".to_owned()))?;
        let replace_all = params
            .get("replace_all")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let target = self.resolve_scoped(Some(raw_path), false)?;
        let before = fs::read_to_string(&target).map_err(|e| RpcError::Other(e.to_string()))?;
        let count = before.matches(old_string).count();
        if count == 0 {
            return Err(RpcError::Other(
                "old_string was not found in file".to_owned(),
            ));
        }
        if count > 1 && !replace_all {
            return Err(RpcError::Other(format!(
                "old_string matched {count} times; provide more context or set replace_all=true"
            )));
        }
        let after = if replace_all {
            before.replace(old_string, new_string)
        } else {
            before.replacen(old_string, new_string, 1)
        };
        self.atomic_write(&target, &after)?;
        Ok(obj(vec![
            ("path", Json::Str(self.rel_display(&target))),
            (
                "replacements",
                Json::Uint(if replace_all { count as u64 } else { 1 }),
            ),
        ]))
    }

    fn handle_fs_list(&self, params: &Json) -> Result<Json, RpcError> {
        let base = self.resolve_scoped(params.get("path").and_then(Json::as_str), false)?;
        if !base.is_dir() {
            return Err(RpcError::Other("path is not a directory".to_owned()));
        }
        let glob_pat = params.get("glob").and_then(Json::as_str);
        let max_entries = params
            .get("max_entries")
            .and_then(Json::as_u64)
            .unwrap_or(DEFAULT_LIST_LIMIT as u64)
            .clamp(1, 2000) as usize;
        let mut entries = Vec::new();
        let mut truncated = false;
        self.walk_files(&base, glob_pat, max_entries, &mut entries, &mut truncated);
        Ok(obj(vec![
            ("root", Json::Str(self.rel_display(&base))),
            (
                "entries",
                Json::Array(entries.into_iter().map(Json::Str).collect()),
            ),
            ("truncated", Json::Bool(truncated)),
        ]))
    }

    fn walk_files(
        &self,
        dir: &Path,
        glob_pat: Option<&str>,
        max_entries: usize,
        out: &mut Vec<String>,
        truncated: &mut bool,
    ) {
        let Ok(read_dir) = fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<PathBuf> =
            read_dir.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if out.len() >= max_entries {
                *truncated = true;
                return;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if matches!(name, ".git" | "target" | "node_modules") {
                    continue;
                }
                self.walk_files(&path, glob_pat, max_entries, out, truncated);
                if *truncated {
                    return;
                }
            } else if meta.is_file() {
                let rel = self.rel_display(&path);
                let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if glob_pat.is_some_and(|pat| !glob_match(pat, &rel) && !glob_match(pat, fname)) {
                    continue;
                }
                out.push(rel);
            }
        }
    }

    fn handle_fs_search(&self, params: &Json) -> Result<Json, RpcError> {
        let pattern = params
            .get("pattern")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::Other("pattern is required".to_owned()))?;
        let base = self.resolve_scoped(params.get("path").and_then(Json::as_str), false)?;
        let glob_pat = params.get("glob").and_then(Json::as_str);
        let case_insensitive = params
            .get("case_insensitive")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let max_matches = params
            .get("max_matches")
            .and_then(Json::as_u64)
            .unwrap_or(DEFAULT_SEARCH_LIMIT as u64)
            .clamp(1, 1000) as usize;

        if let Some((matches, truncated)) =
            self.search_via_grep(pattern, &base, glob_pat, case_insensitive, max_matches)
        {
            return Ok(obj(vec![
                ("matches", Json::Array(matches)),
                ("truncated", Json::Bool(truncated)),
            ]));
        }

        let mut files = Vec::new();
        let mut dummy_trunc = false;
        if base.is_file() {
            files.push(self.rel_display(&base));
        } else {
            self.walk_files(&base, glob_pat, 5000, &mut files, &mut dummy_trunc);
        }
        let needle = if case_insensitive {
            pattern.to_lowercase()
        } else {
            pattern.to_owned()
        };
        let mut matches = Vec::new();
        let mut truncated = false;
        for rel in files {
            let full = self.root.join(&rel);
            let Ok(raw) = fs::read(&full) else {
                continue;
            };
            if raw.len() > MAX_READ_BYTES || raw.iter().take(4096).any(|&b| b == 0) {
                continue;
            }
            let text = String::from_utf8_lossy(&raw);
            for (idx, line) in text.lines().enumerate() {
                let hay = if case_insensitive {
                    line.to_lowercase()
                } else {
                    line.to_owned()
                };
                if hay.contains(&needle) {
                    let snippet: String = line.chars().take(400).collect();
                    matches.push(obj(vec![
                        ("path", Json::Str(rel.clone())),
                        ("line", Json::Uint((idx + 1) as u64)),
                        ("text", Json::Str(snippet)),
                    ]));
                    if matches.len() >= max_matches {
                        truncated = true;
                        break;
                    }
                }
            }
            if truncated {
                break;
            }
        }
        Ok(obj(vec![
            ("matches", Json::Array(matches)),
            ("truncated", Json::Bool(truncated)),
        ]))
    }

    fn search_via_grep(
        &self,
        pattern: &str,
        base: &Path,
        glob_pat: Option<&str>,
        case_insensitive: bool,
        max_matches: usize,
    ) -> Option<(Vec<Json>, bool)> {
        let mut cmd = Command::new("grep");
        cmd.current_dir(&self.root).args([
            "-rnEI",
            "--exclude-dir=.git",
            "--exclude-dir=target",
            "--exclude-dir=node_modules",
        ]);
        if case_insensitive {
            cmd.arg("-i");
        }
        if let Some(g) = glob_pat {
            cmd.arg(format!("--include={g}"));
        }
        let rel_target = self.rel_display(base);
        cmd.args(["-e", pattern, "--", &rel_target]);
        scrub_cmd_env(&mut cmd);
        let output = run_cmd_bounded(&mut cmd).ok()?;
        let code = output.exit_code;
        if code > 1 {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut matches = Vec::new();
        let mut truncated = output.stdout_truncated;
        for line in stdout.lines() {
            let mut parts = line.splitn(3, ':');
            let Some(file_part) = parts.next() else {
                continue;
            };
            let Some(line_part) = parts.next() else {
                continue;
            };
            let Some(text_part) = parts.next() else {
                continue;
            };
            let Ok(lineno) = line_part.parse::<u64>() else {
                continue;
            };
            let cleaned_path = file_part.strip_prefix("./").unwrap_or(file_part).to_owned();
            let snippet: String = text_part.chars().take(400).collect();
            matches.push(obj(vec![
                ("path", Json::Str(cleaned_path)),
                ("line", Json::Uint(lineno)),
                ("text", Json::Str(snippet)),
            ]));
            if matches.len() >= max_matches {
                truncated = true;
                break;
            }
        }
        Some((matches, truncated))
    }

    fn handle_shell_exec(&self, params: &Json) -> Result<Json, RpcError> {
        let command = params
            .get("command")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Other("command is required".to_owned()))?;
        let cwd = self.resolve_scoped(params.get("cwd").and_then(Json::as_str), false)?;
        if !cwd.is_dir() {
            return Err(RpcError::Other("cwd is not a directory".to_owned()));
        }
        let timeout_ms = params
            .get("timeout_ms")
            .and_then(Json::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(500, MAX_TIMEOUT_MS);
        let background = params
            .get("background")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let call_id = params
            .get("call_id")
            .and_then(Json::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("call-{seq}"));

        let mut cmd = Command::new("sh");
        cmd.args(["-c", command])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        scrub_cmd_env(&mut cmd);
        ensure_local_bin_on_path(&mut cmd);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .map_err(|e| RpcError::Other(format!("failed to spawn shell: {e}")))?;
        let pid = child.id();
        let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let out_thread = child
            .stdout
            .take()
            .map(|stream| spawn_pipe_drainer(stream, Arc::clone(&stdout_buf)));
        let err_thread = child
            .stderr
            .take()
            .map(|stream| spawn_pipe_drainer(stream, Arc::clone(&stderr_buf)));

        if background {
            let job_id = format!("job-{seq}");
            let job = Arc::new(BgJob {
                command: command.to_owned(),
                cwd: self.rel_display(&cwd),
                pid,
                child: Mutex::new(child),
                stdout: stdout_buf,
                stderr: stderr_buf,
                cancelled: AtomicBool::new(false),
                exit_code: Mutex::new(None),
            });
            {
                let _lock = lock(&self.jobs_lock);
                lock(&self.bg_jobs).insert(job_id.clone(), Arc::clone(&job));
            }
            return Ok(obj(vec![
                ("job_id", Json::Str(job_id)),
                ("pid", Json::Uint(u64::from(pid))),
                ("cwd", Json::Str(job.cwd.clone())),
                ("running", Json::Bool(true)),
            ]));
        }

        let cancelled_flag = Arc::new(AtomicBool::new(false));
        {
            let _lock = lock(&self.jobs_lock);
            lock(&self.fg_procs).insert(
                call_id.clone(),
                ActiveFg {
                    pid,
                    cancelled: Arc::clone(&cancelled_flag),
                },
            );
        }

        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        kill_process_group(pid);
                        let status = child.wait().ok();
                        break status.and_then(|s| s.code()).unwrap_or(-1);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break -1,
            }
        };

        {
            let _lock = lock(&self.jobs_lock);
            lock(&self.fg_procs).remove(&call_id);
        }
        if let Some(t) = out_thread {
            let _ = t.join();
        }
        if let Some(t) = err_thread {
            let _ = t.join();
        }

        let out_bytes = lock(&stdout_buf).clone();
        let err_bytes = lock(&stderr_buf).clone();
        let duration_ms = started.elapsed().as_millis() as u64;
        Ok(obj(vec![
            ("call_id", Json::Str(call_id)),
            ("cwd", Json::Str(self.rel_display(&cwd))),
            ("exit_code", Json::Int(i64::from(exit_code))),
            (
                "stdout",
                Json::Str(String::from_utf8_lossy(&out_bytes).into_owned()),
            ),
            (
                "stderr",
                Json::Str(String::from_utf8_lossy(&err_bytes).into_owned()),
            ),
            (
                "stdout_truncated",
                Json::Bool(out_bytes.len() >= MAX_OUTPUT_BYTES),
            ),
            (
                "stderr_truncated",
                Json::Bool(err_bytes.len() >= MAX_OUTPUT_BYTES),
            ),
            ("timed_out", Json::Bool(timed_out)),
            (
                "cancelled",
                Json::Bool(cancelled_flag.load(Ordering::SeqCst)),
            ),
            ("duration_ms", Json::Uint(duration_ms)),
        ]))
    }

    fn handle_shell_cancel(&self, params: &Json) -> Result<Json, RpcError> {
        let call_id = params.get("call_id").and_then(Json::as_str);
        let job_id = params.get("job_id").and_then(Json::as_str);

        if let Some(cid) = call_id {
            let pid = {
                let _lock = lock(&self.jobs_lock);
                let map = lock(&self.fg_procs);
                map.get(cid).map(|entry| {
                    entry.cancelled.store(true, Ordering::SeqCst);
                    entry.pid
                })
            };
            if let Some(pid) = pid {
                kill_process_group(pid);
                return Ok(obj(vec![
                    ("cancelled", Json::Bool(true)),
                    ("target", Json::Str(format!("call:{cid}"))),
                ]));
            }
        }

        if let Some(jid) = job_id {
            let job = {
                let _lock = lock(&self.jobs_lock);
                lock(&self.bg_jobs).get(jid).cloned()
            };
            if let Some(job) = job {
                job.cancelled.store(true, Ordering::SeqCst);
                kill_process_group(job.pid);
                let status = lock(&job.child).wait().ok();
                let code = status.and_then(|s| s.code()).unwrap_or(-1);
                *lock(&job.exit_code) = Some(code);
                return Ok(obj(vec![
                    ("cancelled", Json::Bool(true)),
                    ("target", Json::Str(format!("job:{jid}"))),
                    ("exit_code", Json::Int(i64::from(code))),
                ]));
            }
        }

        Ok(obj(vec![
            ("cancelled", Json::Bool(false)),
            (
                "reason",
                Json::Str("no matching active call_id or job_id".to_owned()),
            ),
        ]))
    }

    fn poll_bg_job(job: &BgJob) -> Option<i32> {
        if let Some(code) = *lock(&job.exit_code) {
            return Some(code);
        }
        let mut child = lock(&job.child);
        if let Ok(Some(status)) = child.try_wait() {
            let code = status.code().unwrap_or(-1);
            *lock(&job.exit_code) = Some(code);
            return Some(code);
        }
        None
    }

    fn handle_shell_output(&self, params: &Json) -> Result<Json, RpcError> {
        let job_id = params
            .get("job_id")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::Other("job_id is required".to_owned()))?;
        let job = {
            let _lock = lock(&self.jobs_lock);
            lock(&self.bg_jobs).get(job_id).cloned()
        }
        .ok_or_else(|| RpcError::Other(format!("unknown job_id: {job_id}")))?;

        let off_out = params
            .get("stdout_offset")
            .and_then(Json::as_u64)
            .unwrap_or(0) as usize;
        let off_err = params
            .get("stderr_offset")
            .and_then(Json::as_u64)
            .unwrap_or(0) as usize;
        let code = Self::poll_bg_job(&job);
        let (out_str, next_out) = {
            let buf = lock(&job.stdout);
            let start = off_out.min(buf.len());
            (
                String::from_utf8_lossy(&buf[start..]).into_owned(),
                buf.len(),
            )
        };
        let (err_str, next_err) = {
            let buf = lock(&job.stderr);
            let start = off_err.min(buf.len());
            (
                String::from_utf8_lossy(&buf[start..]).into_owned(),
                buf.len(),
            )
        };
        Ok(obj(vec![
            ("job_id", Json::Str(job_id.to_owned())),
            ("running", Json::Bool(code.is_none())),
            (
                "exit_code",
                code.map_or(Json::Null, |c| Json::Int(i64::from(c))),
            ),
            (
                "cancelled",
                Json::Bool(job.cancelled.load(Ordering::SeqCst)),
            ),
            ("stdout", Json::Str(out_str)),
            ("stderr", Json::Str(err_str)),
            ("next_stdout_offset", Json::Uint(next_out as u64)),
            ("next_stderr_offset", Json::Uint(next_err as u64)),
        ]))
    }

    fn handle_shell_list(&self) -> Result<Json, RpcError> {
        let jobs: Vec<(String, Arc<BgJob>)> = {
            let _lock = lock(&self.jobs_lock);
            lock(&self.bg_jobs)
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut items = Vec::with_capacity(jobs.len());
        for (job_id, job) in jobs {
            let code = Self::poll_bg_job(&job);
            let cmd_preview: String = job.command.chars().take(200).collect();
            items.push(obj(vec![
                ("job_id", Json::Str(job_id)),
                ("command", Json::Str(cmd_preview)),
                ("cwd", Json::Str(job.cwd.clone())),
                ("running", Json::Bool(code.is_none())),
                (
                    "exit_code",
                    code.map_or(Json::Null, |c| Json::Int(i64::from(c))),
                ),
                (
                    "cancelled",
                    Json::Bool(job.cancelled.load(Ordering::SeqCst)),
                ),
            ]));
        }
        Ok(obj(vec![("jobs", Json::Array(items))]))
    }

    fn handle_git_status(&self) -> Result<Json, RpcError> {
        let mut status_cmd = Command::new("git");
        status_cmd
            .current_dir(&self.root)
            .args(["status", "--porcelain=v1", "-b"]);
        scrub_cmd_env(&mut status_cmd);
        let status_out = run_cmd_bounded(&mut status_cmd)
            .map_err(|e| RpcError::Other(format!("git status failed: {e}")))?;
        if status_out.exit_code != 0 {
            return Err(RpcError::Other(
                String::from_utf8_lossy(&status_out.stderr)
                    .trim()
                    .to_owned(),
            ));
        }

        let mut head_cmd = Command::new("git");
        head_cmd.current_dir(&self.root).args(["rev-parse", "HEAD"]);
        scrub_cmd_env(&mut head_cmd);
        let head = run_cmd_bounded(&mut head_cmd)
            .ok()
            .filter(|o| o.exit_code == 0)
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();

        Ok(obj(vec![
            ("head", Json::Str(head)),
            (
                "status",
                Json::Str(String::from_utf8_lossy(&status_out.stdout).into_owned()),
            ),
            ("truncated", Json::Bool(status_out.stdout_truncated)),
        ]))
    }

    fn handle_git_diff(&self, params: &Json) -> Result<Json, RpcError> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root)
            .args(["diff", "--no-color", "--no-ext-diff"]);
        if params
            .get("staged")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            cmd.arg("--cached");
        }
        if let Some(git_ref) = params.get("ref").and_then(Json::as_str) {
            let trimmed = git_ref.trim();
            if !trimmed.is_empty() {
                if trimmed.starts_with('-') {
                    return Err(RpcError::Other(
                        "git ref must not start with '-'".to_owned(),
                    ));
                }
                cmd.arg(trimmed);
            }
        }
        if let Some(subpath) = params
            .get("path")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let resolved = self.resolve_scoped(Some(subpath), true)?;
            cmd.args(["--", &self.rel_display(&resolved)]);
        }
        scrub_cmd_env(&mut cmd);
        let output = run_cmd_bounded(&mut cmd)
            .map_err(|e| RpcError::Other(format!("git diff failed: {e}")))?;
        if output.exit_code != 0 {
            return Err(RpcError::Other(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Ok(obj(vec![
            (
                "diff",
                Json::Str(String::from_utf8_lossy(&output.stdout).into_owned()),
            ),
            ("truncated", Json::Bool(output.stdout_truncated)),
        ]))
    }

    fn dispatch(&self, req: &Json) {
        let req_id = req.get("id").cloned();
        let method = req.get("method").and_then(Json::as_str).unwrap_or("");
        let empty = Json::Object(BTreeMap::new());
        let params = req.get("params").unwrap_or(&empty);

        let result = match method {
            "ping" => self.handle_ping(),
            "fs_read" => self.handle_fs_read(params),
            "fs_write" => self.handle_fs_write(params),
            "fs_edit" => self.handle_fs_edit(params),
            "fs_list" => self.handle_fs_list(params),
            "fs_search" => self.handle_fs_search(params),
            "shell_exec" => self.handle_shell_exec(params),
            "shell_cancel" => self.handle_shell_cancel(params),
            "shell_output" => self.handle_shell_output(params),
            "shell_list" => self.handle_shell_list(),
            "git_status" => self.handle_git_status(),
            "git_diff" => self.handle_git_diff(params),
            other => Err(RpcError::MethodNotFound(format!("unknown method: {other}"))),
        };

        let Some(id) = req_id else {
            return;
        };
        let reply = match result {
            Ok(val) => obj(vec![
                ("jsonrpc", Json::Str("2.0".to_owned())),
                ("id", id),
                ("result", val),
            ]),
            Err(err) => {
                let (code, message) = match err {
                    RpcError::MethodNotFound(m) => (-32601, m),
                    RpcError::Scope(m) => (-32001, format!("scope violation: {m}")),
                    RpcError::Other(m) => (-32000, m),
                };
                obj(vec![
                    ("jsonrpc", Json::Str("2.0".to_owned())),
                    ("id", id),
                    (
                        "error",
                        obj(vec![
                            ("code", Json::Int(code)),
                            ("message", Json::Str(message)),
                        ]),
                    ),
                ])
            }
        };
        self.send_json(&reply);
    }

    fn shutdown_all_children(&self) {
        let mut pids = Vec::new();
        {
            let _lock = lock(&self.jobs_lock);
            for entry in lock(&self.fg_procs).values() {
                pids.push(entry.pid);
            }
            for job in lock(&self.bg_jobs).values() {
                pids.push(job.pid);
            }
        }
        for pid in pids {
            kill_process_group(pid);
        }
    }
}

struct BoundedCmdOutput {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
}

fn run_cmd_bounded(cmd: &mut Command) -> io::Result<BoundedCmdOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let out_trunc = Arc::new(AtomicBool::new(false));
    let err_trunc = Arc::new(AtomicBool::new(false));
    let out_t = child
        .stdout
        .take()
        .map(|s| spawn_pipe_drainer_flagged(s, Arc::clone(&stdout_buf), Arc::clone(&out_trunc)));
    let err_t = child
        .stderr
        .take()
        .map(|s| spawn_pipe_drainer_flagged(s, Arc::clone(&stderr_buf), Arc::clone(&err_trunc)));
    let status = child.wait()?;
    if let Some(t) = out_t {
        let _ = t.join();
    }
    if let Some(t) = err_t {
        let _ = t.join();
    }
    let stdout = lock(&stdout_buf).clone();
    let stderr = lock(&stderr_buf).clone();
    Ok(BoundedCmdOutput {
        exit_code: status.code().unwrap_or(-1),
        stdout,
        stderr,
        stdout_truncated: out_trunc.load(Ordering::SeqCst),
    })
}

fn spawn_pipe_drainer<R: Read + Send + 'static>(
    stream: R,
    buf: Arc<Mutex<Vec<u8>>>,
) -> thread::JoinHandle<()> {
    let ignored = Arc::new(AtomicBool::new(false));
    spawn_pipe_drainer_flagged(stream, buf, ignored)
}

fn spawn_pipe_drainer_flagged<R: Read + Send + 'static>(
    mut stream: R,
    buf: Arc<Mutex<Vec<u8>>>,
    truncated: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut guard = lock(&buf);
                    if guard.len() < MAX_OUTPUT_BYTES {
                        let space = MAX_OUTPUT_BYTES - guard.len();
                        let take = n.min(space);
                        guard.extend_from_slice(&chunk[..take]);
                        if take < n {
                            truncated.store(true, Ordering::SeqCst);
                        }
                    } else {
                        truncated.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
    })
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        let pg_arg = format!("-{pid}");
        let _ = Command::new("kill")
            .args(["-TERM", &pg_arg])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        thread::sleep(Duration::from_millis(120));
        let _ = Command::new("kill")
            .args(["-KILL", &pg_arg])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

fn scrub_cmd_env(cmd: &mut Command) {
    for key in SENSITIVE_ENV_KEYS {
        cmd.env_remove(key);
    }
}

fn ensure_local_bin_on_path(cmd: &mut Command) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return;
    }
    let local_bin = format!("{}/.local/bin", trimmed.trim_end_matches('/'));
    let current = std::env::var("PATH").unwrap_or_default();
    if current.split(':').any(|entry| entry == local_bin) {
        return;
    }
    let updated = if current.is_empty() {
        local_bin
    } else {
        format!("{local_bin}:{current}")
    };
    cmd.env("PATH", updated);
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{DAEMON_VERSION}");
        return;
    }
    let mut root: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            root = iter.next().map(PathBuf::from);
        } else if let Some(val) = arg.strip_prefix("--root=") {
            root = Some(PathBuf::from(val));
        }
    }
    let Some(root_dir) = root else {
        eprintln!("usage: patterm-ws-daemon --root <dir>");
        std::process::exit(2);
    };

    let daemon = match Daemon::new(&root_dir) {
        Ok(d) => Arc::new(d),
        Err(err) => {
            eprintln!("patterm-ws-daemon startup failed: {err}");
            std::process::exit(1);
        }
    };

    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = JsonParser::parse(trimmed) else {
            continue;
        };
        let d = Arc::clone(&daemon);
        thread::spawn(move || d.dispatch(&req));
    }

    daemon.shutdown_all_children();
}
