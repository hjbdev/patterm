//! OpenCode's SQLite store: `~/.local/share/opencode/opencode.db`, with the
//! legacy `session`/`message`/`part` tables and the v2 `session_v2`/
//! `session_message` tables. Sessions are read one at a time.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, Row, SqliteConnection};

use super::{
    Fingerprint, JS_SPACE, MediaFields, ParseOptions, ParsedConversation, ParsedMedia,
    ParsedMessage, ParsedUsage, SkillOptions, digest_json, field, is_object, non_negative, or_else,
    parsed_image, skill_uses, stat_entry, string_value, text_from_unknown, text_or_none,
};
use crate::js;
use crate::read::Provider;

pub(super) const PARSER_VERSION: &str = "opencode-sqlite-v10";

pub(super) fn default_path(home: &Path) -> PathBuf {
    home.join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db")
}

pub(super) fn discover(source: &str) -> Vec<String> {
    if std::fs::metadata(source).is_ok_and(|meta| meta.is_file()) {
        return vec![source.to_owned()];
    }
    let db = Path::new(source).join("opencode.db");
    if db.exists() {
        vec![super::path_string(&db)]
    } else {
        Vec::new()
    }
}

async fn open(path: &str) -> sqlx::Result<SqliteConnection> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .foreign_keys(false)
        .busy_timeout(Duration::from_millis(250));
    SqliteConnection::connect_with(&options).await
}

async fn tables(db: &mut SqliteConnection) -> sqlx::Result<(bool, bool)> {
    let names: HashSet<String> =
        sqlx::query_scalar("select name from sqlite_master where type = 'table'")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let has = |wanted: &[&str]| wanted.iter().all(|name| names.contains(*name));
    Ok((
        has(&["session", "message", "part"]),
        has(&["session_v2", "session_message"]),
    ))
}

/// `sqliteSidecarFingerprint`: the database and its WAL and shared-memory
/// files.
fn sidecar_fingerprint(path: &str, hash: bool) -> Fingerprint {
    let files: Vec<Value> = [path.to_owned(), format!("{path}-wal"), format!("{path}-shm")]
        .iter()
        .map(|file| stat_entry(file, hash).unwrap_or_else(|_| json!({ "path": file, "exists": false, "sizeBytes": null, "mtimeMs": null, "contentHash": null })))
        .collect();
    let metadata = json!({ "files": files });
    let digest = digest_json(&metadata);
    Fingerprint {
        size_bytes: files[0]["sizeBytes"].as_i64(),
        mtime_ms: files[0]["mtimeMs"].as_i64(),
        content_hash: Some(digest.clone()),
        metadata,
        digest,
    }
}

pub(super) fn stat_fingerprint(path: &str) -> Fingerprint {
    sidecar_fingerprint(path, false)
}

/// A digest of each session's last update instead of the files, which change
/// with every write. The legacy tables move a session's time_updated with its
/// children. The v2 ones don't, so each session's newest messages are checked
/// too: no index holds their time_updated, and reading every row takes seconds
/// on a busy disk.
pub(super) async fn fingerprint(path: &str) -> Fingerprint {
    match logical_fingerprint(path).await {
        Ok(fingerprint) => fingerprint,
        Err(_) => sidecar_fingerprint(path, true),
    }
}

/// A session's ID, last update, archive time and, from the v2 tables,
/// message count.
type SessionStamp = (String, Option<i64>, Option<i64>, Option<i64>);

async fn logical_fingerprint(path: &str) -> sqlx::Result<Fingerprint> {
    let before = stat_fingerprint(path);
    let mut db = open(path).await?;
    let (legacy, v2) = tables(&mut db).await?;
    if !legacy && !v2 {
        db.close().await?;
        return Ok(sidecar_fingerprint(path, true));
    }
    let mut sessions: Vec<SessionStamp> = Vec::new();
    if v2 {
        sessions.extend(
            sqlx::query_as(
                "select s.id,
                    max(s.time_updated, coalesce((select max(time_updated) from (
                        select time_updated from session_message where session_id = s.id order by seq desc limit 20
                    )), 0)) as time_updated,
                    s.time_archived,
                    (select count(*) from session_message where session_id = s.id) as message_count
                 from session_v2 s order by s.id",
            )
            .fetch_all(&mut db)
            .await?,
        );
    }
    if legacy {
        let rows: Vec<(String, Option<i64>, Option<i64>)> =
            sqlx::query_as("select id, time_updated, time_archived from session order by id")
                .fetch_all(&mut db)
                .await?;
        sessions.extend(
            rows.into_iter()
                .map(|(id, updated, archived)| (id, updated, archived, None)),
        );
    }
    db.close().await?;
    // A session in both tables keeps its v2 row.
    let mut unique: Vec<_> = Vec::new();
    let mut seen = HashSet::new();
    for session in sessions {
        if seen.insert(session.0.clone()) {
            unique.push(session);
        }
    }
    unique.sort_by(|a, b| locale_compare(&a.0, &b.0));
    let states: Vec<Value> = unique
        .iter()
        .map(|(id, updated, archived, count)| {
            let mut parts = vec![json!(id), json!(updated), json!(archived)];
            parts.extend(count.map(|count| json!(count)));
            json!({
                "id": id,
                "active": archived.is_none(),
                "maxUpdated": updated.unwrap_or(0),
                "digest": digest_json(&Value::Array(parts)),
            })
        })
        .collect();
    let max_updated = unique
        .iter()
        .filter_map(|session| session.1)
        .fold(0, i64::max);
    let mut logical = json!({ "schema": "opencode-logical-v4", "sessionStates": states, "historyMaxUpdated": max_updated });
    let after = stat_fingerprint(path);
    let digest = if before.digest == after.digest {
        digest_json(&logical)
    } else {
        let mut changed = logical.clone();
        changed["changedDuringFingerprint"] = json!([before.digest, after.digest]);
        digest_json(&changed)
    };
    logical["physicalDigest"] = json!(after.digest);
    Ok(Fingerprint {
        size_bytes: after.size_bytes,
        mtime_ms: after.mtime_ms,
        content_hash: Some(digest.clone()),
        metadata: logical,
        digest,
    })
}

/// `String.prototype.localeCompare` under ICU's root collation, for the
/// ASCII IDs OpenCode uses: punctuation, then digits, then letters ignoring
/// case, with lowercase first among otherwise equal strings.
fn locale_compare(a: &str, b: &str) -> Ordering {
    const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let primary = |ch: char| -> (u8, u32) {
        if let Some(at) = PUNCTUATION.find(ch) {
            (0, at as u32)
        } else if ch.is_ascii_digit() {
            (1, ch as u32)
        } else if ch.is_ascii_alphabetic() {
            (2, ch.to_ascii_lowercase() as u32)
        } else {
            (3, ch as u32)
        }
    };
    a.chars()
        .map(primary)
        .cmp(b.chars().map(primary))
        .then_with(|| {
            let tertiary = |ch: char| u8::from(ch.is_ascii_uppercase());
            a.chars().map(tertiary).cmp(b.chars().map(tertiary))
        })
        .then_with(|| a.cmp(b))
}

struct SessionState {
    id: String,
    active: bool,
    max_updated: f64,
    digest: String,
}

fn session_states(metadata: Option<&Value>) -> Option<Vec<SessionState>> {
    let metadata = metadata?;
    if field(metadata, "schema") != "opencode-logical-v4" {
        return None;
    }
    field(metadata, "sessionStates")
        .as_array()?
        .iter()
        .map(|state| {
            Some(SessionState {
                id: field(state, "id").as_str()?.to_owned(),
                active: field(state, "active").as_bool()?,
                max_updated: field(state, "maxUpdated").as_f64()?,
                digest: field(state, "digest").as_str()?.to_owned(),
            })
        })
        .collect()
}

/// Sessions whose fingerprint changed, newest first, or `None` when the
/// fingerprints cannot say.
pub(super) fn changed_sessions(previous: Option<&Value>, current: &Value) -> Option<Vec<String>> {
    let current = session_states(Some(current))?;
    let mut changed: Vec<&SessionState> = match session_states(previous) {
        Some(states) => {
            let digests: HashMap<&str, &str> = states
                .iter()
                .map(|state| (state.id.as_str(), state.digest.as_str()))
                .collect();
            current
                .iter()
                .filter(|state| {
                    state.active && digests.get(state.id.as_str()) != Some(&state.digest.as_str())
                })
                .collect()
        }
        None => {
            let watermark = previous
                .and_then(|metadata| field(metadata, "historyMaxUpdated").as_f64())
                .filter(|value| value.is_finite())?;
            current
                .iter()
                .filter(|state| state.active && state.max_updated >= watermark)
                .collect()
        }
    };
    changed.sort_by(|a, b| {
        b.max_updated
            .partial_cmp(&a.max_updated)
            .unwrap_or(Ordering::Equal)
    });
    Some(changed.into_iter().map(|state| state.id.clone()).collect())
}

struct SessionRow {
    id: String,
    directory: Option<String>,
    title: Option<String>,
    version: Option<String>,
    time_created: Value,
    time_updated: Value,
    parent_id: Option<String>,
    agent: Value,
    model: Value,
    metadata: Option<String>,
}

struct MessageRow {
    kind: Option<String>,
    id: String,
    time_created: Value,
    time_updated: Value,
    data: String,
}

struct PartRow {
    id: String,
    message_id: String,
    time_created: Value,
    time_updated: Value,
    data: String,
    parsed: Option<Value>,
}

/// A column as node:sqlite returns it.
fn cell(row: &sqlx::sqlite::SqliteRow, name: &str) -> Value {
    use sqlx::{TypeInfo, ValueRef};
    let Ok(raw) = row.try_get_raw(name) else {
        return Value::Null;
    };
    if raw.is_null() {
        return Value::Null;
    }
    match raw.type_info().name() {
        "INTEGER" => row.try_get::<i64, _>(name).map_or(Value::Null, Value::from),
        "REAL" => row
            .try_get::<f64, _>(name)
            .map_or(Value::Null, |n| json!(n)),
        _ => row
            .try_get::<String, _>(name)
            .map_or(Value::Null, Value::String),
    }
}

fn text_cell(row: &sqlx::sqlite::SqliteRow, name: &str) -> Option<String> {
    match cell(row, name) {
        Value::String(text) => Some(text),
        Value::Null => None,
        other => Some(js::stringify(&other)),
    }
}

/// Conversations read one session at a time.
pub(crate) struct Sessions {
    db: Option<SqliteConnection>,
    queue: VecDeque<(SessionRow, bool)>,
    source_path: String,
    yielded: usize,
}

pub(super) async fn parse(
    path: &str,
    options: &ParseOptions,
    warnings: &mut Vec<String>,
) -> crate::Result<Sessions> {
    let mut db = open(path).await?;
    let (legacy, v2) = tables(&mut db).await?;
    let mut sessions = Sessions {
        db: None,
        queue: VecDeque::new(),
        source_path: path.to_owned(),
        yielded: 0,
    };
    if !legacy && !v2 {
        warnings.push("unsupported OpenCode database schema".to_owned());
        db.close().await?;
        return Ok(sessions);
    }
    let selected: Option<Vec<&String>> = options
        .provider_conversation_ids
        .as_ref()
        .map(|ids| ids.iter().filter(|id| !id.is_empty()).collect());
    let imported = Value::from(
        options
            .imported_provider_conversation_ids
            .clone()
            .unwrap_or_default(),
    );
    let mut seen = HashSet::new();
    let columns = "id, directory, title, version, time_created, time_updated, parent_id, agent, model, metadata";
    for (table, is_v2) in [("session_v2", true), ("session", false)] {
        if (is_v2 && !v2) || (!is_v2 && !legacy) {
            continue;
        }
        let rows = match &selected {
            Some(ids) if ids.is_empty() => Vec::new(),
            Some(ids) => {
                let marks = (1..=ids.len())
                    .map(|n| format!("?{n}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "select {columns} from {table} where time_archived is null and id in ({marks}) order by time_updated desc"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
                for id in ids {
                    query = query.bind(*id);
                }
                query.fetch_all(&mut db).await?
            }
            // Archived sessions are not imported, but ones already imported
            // are read again when the parser changes, so their rows follow it.
            None => {
                let sql = format!(
                    "select {columns} from {table} where time_archived is null or id in (select value from json_each(?)) order by time_updated desc"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(js::stringify(&imported))
                    .fetch_all(&mut db)
                    .await?
            }
        };
        for row in rows {
            let session = SessionRow {
                id: text_cell(&row, "id").unwrap_or_default(),
                directory: text_cell(&row, "directory"),
                title: text_cell(&row, "title"),
                version: text_cell(&row, "version"),
                time_created: cell(&row, "time_created"),
                time_updated: cell(&row, "time_updated"),
                parent_id: text_cell(&row, "parent_id"),
                agent: cell(&row, "agent"),
                model: cell(&row, "model"),
                metadata: text_cell(&row, "metadata"),
            };
            if seen.insert(session.id.clone()) {
                sessions.queue.push_back((session, is_v2));
            }
        }
    }
    sessions.db = Some(db);
    Ok(sessions)
}

impl Sessions {
    /// The next session, skipping corrupt ones that parsed to nothing.
    pub(crate) async fn next(
        &mut self,
        warnings: &mut Vec<String>,
    ) -> crate::Result<Option<ParsedConversation>> {
        while let Some((session, v2)) = self.queue.pop_front() {
            let Some(db) = self.db.as_mut() else { break };
            let before = warnings.len();
            let parsed = parse_session(db, session, v2, &self.source_path, warnings).await?;
            // A valid empty session clears stale imported context; corrupt input must not.
            if !parsed.messages.is_empty() || warnings.len() == before {
                self.yielded += 1;
                return Ok(Some(parsed));
            }
        }
        if let Some(db) = self.db.take() {
            if self.yielded == 0 {
                warnings.push("no supported OpenCode conversations found".to_owned());
            }
            db.close().await?;
        }
        Ok(None)
    }
}

/// `Number(value)`, as `Math.max` coerces it.
fn number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::String(text) => js::trim(text).parse().unwrap_or(f64::NAN),
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

async fn parse_session(
    db: &mut SqliteConnection,
    session: SessionRow,
    v2: bool,
    source_path: &str,
    warnings: &mut Vec<String>,
) -> crate::Result<ParsedConversation> {
    let sql = if v2 {
        "select id, session_id, type, time_created, time_updated, data from session_message where session_id = ? order by seq asc"
    } else {
        "select id, session_id, null as type, time_created, time_updated, data from message where session_id = ? order by time_created asc"
    };
    let message_rows: Vec<MessageRow> = sqlx::query(sql)
        .bind(&session.id)
        .fetch_all(&mut *db)
        .await?
        .iter()
        .map(|row| MessageRow {
            kind: text_cell(row, "type"),
            id: text_cell(row, "id").unwrap_or_default(),
            time_created: cell(row, "time_created"),
            time_updated: cell(row, "time_updated"),
            data: text_cell(row, "data").unwrap_or_default(),
        })
        .collect();
    let mut message_data: HashMap<String, Value> = HashMap::new();
    let mut raw_data: HashMap<String, Value> = HashMap::new();
    for message in &message_rows {
        let Ok(data) = js::parse_json(&message.data) else {
            warnings.push(format!("message {}: invalid JSON data", message.id));
            continue;
        };
        raw_data.insert(message.id.clone(), data.clone());
        let data = if v2 {
            let mut object = spread(&data);
            let role = match message.kind.as_deref() {
                Some("compaction") => json!("system"),
                Some(kind) => json!(kind),
                None => field(&data, "type").clone(),
            };
            object.insert("role".to_owned(), role);
            Value::Object(object)
        } else {
            data
        };
        message_data.insert(message.id.clone(), data);
    }
    let parts: Vec<PartRow> = if v2 {
        v2_parts(&message_rows, &raw_data)
    } else {
        sqlx::query("select id, message_id, session_id, time_created, time_updated, data from part where session_id = ? order by time_created asc")
            .bind(&session.id)
            .fetch_all(&mut *db)
            .await?
            .iter()
            .map(|row| PartRow {
                id: text_cell(row, "id").unwrap_or_default(),
                message_id: text_cell(row, "message_id").unwrap_or_default(),
                time_created: cell(row, "time_created"),
                time_updated: cell(row, "time_updated"),
                data: text_cell(row, "data").unwrap_or_default(),
                parsed: None,
            })
            .collect()
    };

    let mut messages: Vec<ParsedMessage> = Vec::new();
    for part in &parts {
        let data = match &part.parsed {
            Some(parsed) => parsed.clone(),
            None => match js::parse_json(&part.data) {
                Ok(data) => data,
                Err(_) => {
                    warnings.push(format!("part {}: invalid JSON data", part.id));
                    continue;
                }
            },
        };
        let parent = message_data.get(&part.message_id).unwrap_or(&Value::Null);
        let kind = string_value(field(&data, "type")).unwrap_or_else(|| "message".to_owned());
        let role = map_role(string_value(field(parent, "role")).as_deref());
        let tool = tool_part(&data);
        let source = if tool.is_some() {
            String::new()
        } else {
            text_from_unknown(or_else(
                or_else(field(&data, "text"), field(&data, "content")),
                field(&data, "summary"),
            ))
        };
        let (text, mut references) = summarize_inline_files(&source);
        let finished = completed_prose(&data, parent);
        if text.is_empty()
            && tool.is_none()
            && kind != "step-finish"
            && !(role == "assistant" && kind == "text" && !finished)
        {
            continue;
        }
        let tool_metadata = tool
            .as_ref()
            .map_or_else(|| json!({}), |tool| tool.metadata.clone());
        if let Some(tool) = &tool {
            references.extend(tool.file_references.iter().cloned());
        }
        let message_kind = match &tool {
            Some(tool) if tool.output.is_some() => "tool_result",
            Some(_) => "tool_call",
            None if kind == "step-finish" => "summary",
            None => "message",
        };
        messages.push(ParsedMessage {
            provider_message_id: Some(part.id.clone()),
            parent_provider_message_id: string_value(field(parent, "parentID")),
            turn_id: Some(part.message_id.clone()),
            seq: messages.len() as i64,
            role: if tool.is_some() { "tool" } else { role },
            kind: message_kind,
            text,
            tool_name: tool.as_ref().and_then(|tool| tool.name.clone()),
            tool_status: tool.as_ref().and_then(|tool| tool.status.clone()),
            tool_input_summary: tool.as_ref().and_then(|tool| tool.input.clone()),
            tool_output_summary: tool.as_ref().and_then(|tool| tool.output.clone()),
            provider_created_at: js::iso_from_millis(&part.time_created),
            token_count: field(field(&data, "tokens"), "total")
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| n as i64),
            metadata: json!({
                "type": kind,
                "prose_finalized": role != "assistant" || finished,
                "messageId": part.message_id,
                "fileReferences": references,
                "toolMetadata": tool_metadata,
                "source": "opencode-sqlite",
            }),
        });
    }

    // v2 parts are cut from their message row, so its images are read from
    // the row; legacy parts are rows of their own.
    let mut first_seq: HashMap<&str, i64> = HashMap::new();
    for message in &messages {
        if let Some(turn) = message.turn_id.as_deref() {
            first_seq.entry(turn).or_insert(message.seq);
        }
    }
    let image_rows: Vec<(&'static str, &str, &str, &Value, &str)> = if v2 {
        message_rows
            .iter()
            .map(|row| {
                (
                    "session_message",
                    row.id.as_str(),
                    row.id.as_str(),
                    &row.time_created,
                    row.data.as_str(),
                )
            })
            .collect()
    } else {
        parts
            .iter()
            .map(|row| {
                (
                    "part",
                    row.id.as_str(),
                    row.message_id.as_str(),
                    &row.time_created,
                    row.data.as_str(),
                )
            })
            .collect()
    };
    let mut media = Vec::new();
    for (table, id, message_id, created, data) in image_rows {
        let user = message_data
            .get(message_id)
            .is_some_and(|data| field(data, "role") == "user");
        media.extend(images(
            table,
            id,
            created,
            data,
            if user { "pasted" } else { "viewed" },
            first_seq.get(message_id).copied(),
        ));
    }

    let mut updated = number(&session.time_updated);
    for time in message_rows
        .iter()
        .map(|row| &row.time_updated)
        .chain(parts.iter().map(|part| &part.time_updated))
    {
        updated = js_max(updated, number(time));
    }
    let subagent = session
        .parent_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    let usage = message_rows
        .iter()
        .filter_map(|row| usage(row, message_data.get(&row.id), subagent))
        .collect();
    let skills = skill_uses(
        &messages,
        &SkillOptions {
            subagent,
            finished_calls: true,
            ..SkillOptions::default()
        },
    );
    let non_empty = |value: Option<String>| value.filter(|text| !text.is_empty());
    Ok(ParsedConversation {
        provider: Provider::Opencode,
        title: non_empty(session.title),
        title_truncated: None,
        cwd: non_empty(session.directory),
        provider_version: non_empty(session.version),
        started_at: js::iso_from_millis(&session.time_created),
        updated_at: js::iso_from_millis(&json!(updated)),
        ended_at: None,
        status: "active",
        source_path: source_path.to_owned(),
        metadata: json!({
            "parentId": session.parent_id,
            "agent": session.agent,
            "model": session.model,
            "providerMetadata": safe_json(session.metadata.as_deref()),
        }),
        provider_conversation_id: session.id,
        messages,
        usage,
        rate_limits: Vec::new(),
        rate_limit_readings: Vec::new(),
        skills,
        media,
    })
}

/// `Math.max`, which is NaN when either is.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `{ ...value }`.
fn spread(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object.clone(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Value::String(text) => text
            .chars()
            .enumerate()
            .map(|(index, ch)| (index.to_string(), json!(ch.to_string())))
            .collect(),
        _ => Map::new(),
    }
}

fn safe_json(value: Option<&str>) -> Value {
    match value {
        None | Some("") => json!({}),
        Some(text) => js::parse_json(text).unwrap_or_else(|_| json!(js::stringify(&json!(text)))),
    }
}

/// V1 text parts use time.end; v2 content and its assistant envelope use
/// time.completed.
fn completed_prose(part: &Value, parent: &Value) -> bool {
    [
        field(field(part, "time"), "end"),
        field(field(part, "time"), "completed"),
        field(field(parent, "time"), "completed"),
    ]
    .iter()
    .any(|value| value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
}

/// The Claude Code session behind a claude-agent reply, which its content
/// parts name as native.sessionID.
fn claude_agent_session(data: &Value) -> Option<String> {
    let model = field(data, "model");
    if field(data, "role") != "assistant"
        || !is_object(model)
        || field(model, "providerID") != "claude-agent"
    {
        return None;
    }
    field(data, "content")
        .as_array()?
        .iter()
        .find_map(|part| string_value(field(field(part, "native"), "sessionID")))
}

/// Assistant messages carry their own tokens and cost. OpenCode reports
/// reasoning apart from output.
fn usage(row: &MessageRow, data: Option<&Value>, subagent: bool) -> Option<ParsedUsage> {
    let data = data?;
    let tokens = field(data, "tokens");
    if field(data, "role") != "assistant" || !is_object(tokens) {
        return None;
    }
    let cache = field(tokens, "cache");
    let model = if is_object(field(data, "model")) {
        string_value(field(field(data, "model"), "id"))
    } else {
        string_value(field(data, "modelID"))
    };
    let time = field(field(data, "time"), "created");
    let reasoning = non_negative(field(tokens, "reasoning"));
    let entry = ParsedUsage {
        model,
        occurred_at: js::iso_from_millis(if time.is_number() {
            time
        } else {
            &row.time_created
        }),
        input_tokens: non_negative(field(tokens, "input")),
        cache_read_tokens: non_negative(field(cache, "read")),
        cache_write_tokens: non_negative(field(cache, "write")),
        cache_write_1h_tokens: 0,
        output_tokens: non_negative(field(tokens, "output")) + reasoning,
        reasoning_tokens: reasoning,
        cost_usd: field(data, "cost").as_f64().filter(|n| n.is_finite()),
        subagent,
        claude_session_id: claude_agent_session(data),
    };
    (entry.input_tokens + entry.cache_read_tokens + entry.cache_write_tokens + entry.output_tokens
        > 0)
    .then_some(entry)
}

/// User files keep base64 in `data`; tool results and legacy file parts keep
/// a data URI in `uri` or `url`.
fn images(
    table: &'static str,
    id: &str,
    created: &Value,
    data: &str,
    kind: &'static str,
    message_seq: Option<i64>,
) -> Vec<ParsedMedia> {
    if !data.contains("image/") {
        return Vec::new();
    }
    let Ok(data) = js::parse_json(data) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let occurred_at = js::iso_from_millis(created);
    visit(&data, &mut Vec::new(), &mut |record, pointer| {
        let mime = field(record, "mime");
        if !mime.as_str().is_some_and(|mime| mime.starts_with("image/")) {
            return false;
        }
        let Some(key) = ["data", "uri", "url"]
            .into_iter()
            .find(|key| field(record, key).is_string())
        else {
            return false;
        };
        let mut full = pointer.to_vec();
        full.push(json!(key));
        let fields = MediaFields {
            message_seq,
            kind,
            name: string_value(field(record, "name"))
                .or_else(|| string_value(field(record, "filename"))),
            occurred_at: occurred_at.clone(),
            locator: json!({ "type": "sqlite", "table": table, "rowId": id, "pointer": full }),
        };
        if let Some(image) = parsed_image(field(record, key), mime, fields) {
            out.push(image);
        }
        true
    });
    out
}

/// Walks every object depth first; `found` returns true to stop descending.
fn visit(value: &Value, pointer: &mut Vec<Value>, found: &mut dyn FnMut(&Value, &[Value]) -> bool) {
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                pointer.push(json!(index));
                visit(item, pointer, found);
                pointer.pop();
            }
        }
        Value::Object(object) => {
            if found(value, pointer) {
                return;
            }
            for (key, child) in object {
                pointer.push(json!(key));
                visit(child, pointer, found);
                pointer.pop();
            }
        }
        _ => {}
    }
}

fn v2_parts(messages: &[MessageRow], parsed: &HashMap<String, Value>) -> Vec<PartRow> {
    let mut out = Vec::new();
    for message in messages {
        let Some(data) = parsed.get(&message.id).filter(|data| super::truthy(data)) else {
            continue;
        };
        let kind = message
            .kind
            .clone()
            .map_or_else(|| field(data, "type").clone(), Value::String);
        if ["synthetic", "system", "agent-switched", "model-switched"]
            .iter()
            .any(|skip| kind == *skip)
        {
            continue;
        }
        let content: Vec<Value> = if let Some(content) = field(data, "content").as_array() {
            content.clone()
        } else if kind == "user" {
            let mut lines = vec![text_from_unknown(field(data, "text"))];
            lines.extend(attachment_labels(field(data, "files")));
            let text: Vec<String> = lines.into_iter().filter(|line| !line.is_empty()).collect();
            vec![json!({ "type": "text", "text": text.join("\n") })]
        } else if kind == "compaction" {
            let mut part = json!({ "type": "step-finish" });
            if let Some(summary) = data.get("summary") {
                part["text"] = summary.clone();
            }
            vec![part]
        } else if kind == "shell" {
            let mut input = Map::new();
            if let Some(command) = data.get("command") {
                input.insert("command".to_owned(), command.clone());
            }
            vec![
                json!({ "type": "tool", "name": "shell", "state": { "status": field(data, "status"), "input": input, "output": text_from_unknown(field(data, "output")) } }),
            ]
        } else {
            Vec::new()
        };
        for (index, item) in content.iter().enumerate() {
            if !is_object(item) {
                continue;
            }
            let parsed = if field(item, "type") == "tool" {
                let mut state = match field(item, "state") {
                    Value::Object(state) => state.clone(),
                    _ => Map::new(),
                };
                let output = match state.get("content") {
                    Some(Value::Array(content)) => json!(
                        content
                            .iter()
                            .filter(|value| field(value, "type") == "text")
                            .map(|value| js_join_text(field(value, "text")))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                    _ => or_else(
                        state.get("output").unwrap_or(&Value::Null),
                        state.get("error").unwrap_or(&Value::Null),
                    )
                    .clone(),
                };
                state.insert("output".to_owned(), output);
                let mut part = spread(item);
                part.insert("tool".to_owned(), field(item, "name").clone());
                part.insert("state".to_owned(), Value::Object(state));
                Value::Object(part)
            } else {
                item.clone()
            };
            out.push(PartRow {
                id: format!("{}:{index}", message.id),
                message_id: message.id.clone(),
                time_created: message.time_created.clone(),
                time_updated: message.time_updated.clone(),
                data: String::new(),
                parsed: Some(parsed),
            });
        }
    }
    out
}

/// An element as `Array.prototype.join` writes it.
fn js_join_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(n) => js::js_number(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(items) => items.iter().map(js_join_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn attachment_labels(value: &Value) -> Vec<String> {
    let Some(files) = value.as_array() else {
        return Vec::new();
    };
    files
        .iter()
        .filter(|file| is_object(file))
        .map(|file| {
            let name = ["name", "filename", "mime"]
                .iter()
                .find_map(|key| string_value(field(file, key)))
                .unwrap_or_else(|| "file".to_owned());
            format!("Attachment: {name}")
        })
        .collect()
}

static INLINE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    let s = JS_SPACE;
    Regex::new(&format!(
        r"<path>([\s\S]*?)</path>[{s}]*<type>([\s\S]*?)</type>[{s}]*<content>([\s\S]*?)</content>"
    ))
    .expect("a valid pattern")
});

fn summarize_inline_files(text: &str) -> (String, Vec<String>) {
    let mut references = Vec::new();
    let replaced = INLINE_FILE.replace_all(text, |captures: &regex::Captures<'_>| {
        let path = js::trim(&captures[1]);
        if !path.is_empty() {
            references.push(path.to_owned());
        }
        let mut parts = vec![format!(
            "File: {}",
            if path.is_empty() { "unknown" } else { path }
        )];
        let kind = js::trim(&captures[2]);
        if !kind.is_empty() {
            parts.push(format!("Type: {kind}"));
        }
        parts.push(format!(
            "Preview:\n{}",
            cap_text(js::trim(&captures[3]), 2_000)
        ));
        parts.join("\n")
    });
    (replaced.into_owned(), references)
}

struct ToolPart {
    name: Option<String>,
    status: Option<String>,
    input: Option<String>,
    output: Option<String>,
    metadata: Value,
    file_references: Vec<String>,
}

fn tool_part(data: &Value) -> Option<ToolPart> {
    if data.get("tool").is_none() && data.get("callID").is_none() {
        return None;
    }
    let state = field(data, "state");
    let metadata = if is_object(field(state, "metadata")) {
        field(state, "metadata").clone()
    } else {
        json!({})
    };
    let input = field(state, "input");
    let name = string_value(field(data, "tool"));
    let path = ["filePath", "file_path", "path"]
        .iter()
        .find_map(|key| string_value(field(input, key)));
    let raw_output = text_or_none(or_else(field(state, "output"), field(state, "error")));
    Some(ToolPart {
        output: summarize_tool_output(name.as_deref(), path.as_deref(), raw_output, &metadata),
        status: string_value(field(state, "status")),
        input: text_or_none(input),
        metadata,
        file_references: path.into_iter().collect(),
        name,
    })
}

static TRUNCATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\n\((?:[sS][hH][oO][wW][iI][nN][gG] [lL][iI][nN][eE][sS] |[rR][eE][sS][uU][lL][tT][sS] [aA][rR][eE] [tT][rR][uU][nN][cC][aA][tT][eE][dD]|[oO][uU][tT][pP][uU][tT] [tT][rR][uU][nN][cC][aA][tT][eE][dD])")
        .expect("a valid pattern")
});
static TYPE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<type>([^<]+)</type>").expect("a valid pattern"));
static CONTENT_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<content>([\s\S]*?)</content>").expect("a valid pattern"));
static ENTRIES_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<entries>([\s\S]*?)</entries>").expect("a valid pattern"));

fn summarize_tool_output(
    tool: Option<&str>,
    path: Option<&str>,
    output: Option<String>,
    metadata: &Value,
) -> Option<String> {
    let output = output?;
    let file_read =
        ["read", "view", "open"].contains(&tool.unwrap_or_default().to_lowercase().as_str());
    let Some(path) = path.filter(|_| file_read) else {
        return Some(cap_text(&output, 8_000));
    };
    let preview = string_value(field(metadata, "preview"));
    let truncated =
        field(metadata, "truncated") == &Value::Bool(true) || TRUNCATED.is_match(&output);
    let mut parts = vec![format!("File: {path}")];
    if let Some(kind) = TYPE_TAG.captures(&output).and_then(|c| c.get(1)) {
        parts.push(format!("Type: {}", kind.as_str()));
    }
    if truncated {
        parts.push("OpenCode reported this output as truncated.".to_owned());
    }
    let tagged = CONTENT_TAG
        .captures(&output)
        .or_else(|| ENTRIES_TAG.captures(&output))
        .and_then(|c| c.get(1))
        .map(|m| js::trim(m.as_str()).to_owned())
        .filter(|text| !text.is_empty());
    let snippet = preview.or(tagged).unwrap_or_else(|| output.clone());
    parts.push(format!("Preview:\n{}", cap_text(&snippet, 2_000)));
    Some(parts.join("\n"))
}

fn cap_text(value: &str, limit: usize) -> String {
    let length = js::len16(value);
    if length <= limit {
        return value.to_owned();
    }
    format!(
        "{}\n\n[truncated {} chars]",
        js::slice16(value, 0, limit),
        length - limit
    )
}

fn map_role(value: Option<&str>) -> &'static str {
    match value {
        Some("user") => "user",
        Some("assistant") => "assistant",
        Some("system") => "system",
        Some("tool") => "tool",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn editing_a_sessions_newest_message_changes_its_fingerprint() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("opencode.db");
        let mut db = SqliteConnection::connect(&format!("sqlite:{}?mode=rwc", path.display()))
            .await
            .expect("opencode.db");
        sqlx::raw_sql(
            "create table session_v2 (id text primary key, time_updated integer, time_archived integer);
             create table session_message (id text primary key, session_id text, seq integer, time_updated integer);
             insert into session_v2 values ('a', 5, null), ('empty', 7, 8);
             insert into session_message values ('m1', 'a', 1, 4), ('m2', 'a', 2, 6);",
        )
        .execute(&mut db)
        .await
        .expect("sessions");
        let path = path.to_str().expect("path");
        // Unwrapped: `fingerprint` hides a failed query behind a hash of the whole file.
        let before = logical_fingerprint(path).await.expect("fingerprint");
        let states = &before.metadata["sessionStates"];
        assert_eq!(states[0]["maxUpdated"], 6);
        assert_eq!(states[1]["maxUpdated"], 7);

        sqlx::raw_sql("update session_message set time_updated = 9 where id = 'm2'")
            .execute(&mut db)
            .await
            .expect("edit");
        let after = logical_fingerprint(path).await.expect("fingerprint");
        assert_ne!(after.digest, before.digest);
        let after = &after.metadata["sessionStates"];
        assert_ne!(after[0]["digest"], states[0]["digest"]);
        assert_eq!(after[1]["digest"], states[1]["digest"]);
    }
}
