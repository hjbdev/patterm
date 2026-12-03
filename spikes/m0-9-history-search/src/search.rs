use crate::storage::{self, MSG, exec, unzip};
use anyhow::Result;
use futures_util::TryStreamExt;
use regex::Regex;
use serde_json::Value;
use sqlx::{Connection, Row, SqliteConnection};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::LazyLock,
    time::Instant,
};

pub const FTS: &str = "conversation_history_fts";
pub const ARTIFACTS: &str = "history_artifacts";
pub const COLS: &str = "kind,owner_id,conversation_id,project_id,title,body";
pub const STANDARD: &str =
    "kind,owner_id,conversation_id UNINDEXED,project_id UNINDEXED,title,body";
pub const HIDDEN_ROOT: &str = "c.link_reason IS 'opencode backing transcript'
    OR (c.provider='claude' AND coalesce(c.title,'') LIKE '<conversation-checkpoint>%')
    OR (c.provider='codex' AND json_extract(c.metadata,'$.parentThreadId') IS NOT NULL
       AND coalesce(c.title,'') LIKE 'The following is the Codex agent history %')";
const SCOPE: &str = "(?1 IS NULL OR c.project_id=?1) AND (?2 IS NULL OR c.provider=?2)
    AND (NOT ?3 OR (NOT r.hidden_root AND EXISTS (SELECT 1 FROM conversation_messages m WHERE m.conversation_id=c.id)))
    AND (?4 IS NULL OR r.kind=?4) AND (?5 IS NULL OR r.owner_id=?5)";

pub type Hits = Vec<(String, String, i64)>;

pub fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.
}
pub fn pct(xs: &[f64]) -> (f64, f64) {
    let mut xs = xs.to_owned();
    xs.sort_by(f64::total_cmp);
    (
        xs[(xs.len().div_ceil(2)) - 1],
        xs[((xs.len() * 95).div_ceil(100)) - 1],
    )
}

fn flattened(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(values) => values.iter().for_each(|value| flattened(value, out)),
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            // Object.entries enumerates canonical JS array indices first.
            keys.sort_by_key(|key| {
                key.parse::<u32>()
                    .ok()
                    .filter(|n| *n < u32::MAX && n.to_string() == ***key)
                    .unwrap_or(u32::MAX)
            });
            for key in keys {
                out.push(key.clone());
                flattened(&object[key], out);
            }
        }
        Value::String(value) => out.push(value.clone()),
        Value::Null => {}
        value => out.push(value.to_string()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OutputPolicy {
    Full,
    Cap,
    NoRaw,
}

pub async fn view(db: &mut SqliteConnection, zipped: bool, policy: OutputPolicy) -> Result<()> {
    exec(
        db,
        "CREATE TABLE history_header_body(rowid INTEGER PRIMARY KEY,body TEXT NOT NULL)",
    )
    .await?;
    let rows = sqlx::query("SELECT rowid, provider,provider_conversation_id,cwd,provider_version,status,link_reason,metadata FROM conversations")
        .fetch_all(&mut *db).await?;
    let mut tx = db.begin().await?;
    for row in rows {
        let mut fields = (1..7)
            .filter_map(|index| row.get::<Option<String>, _>(index))
            .collect::<Vec<_>>();
        let metadata: String = row.get("metadata");
        match serde_json::from_str::<Value>(&metadata) {
            Ok(value) => flattened(&value, &mut fields),
            Err(_) => fields.push(metadata),
        }
        let body = fields
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        sqlx::query("INSERT INTO history_header_body VALUES(?,?)")
            .bind(row.get::<i64, _>(0))
            .bind(body)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let text = unzip("m.text", zipped);
    let input = unzip("m.tool_input_summary", zipped);
    let output = unzip("m.tool_output_summary", zipped);
    let text = if policy != OutputPolicy::Full {
        format!("CASE WHEN m.kind='tool_result' THEN NULL ELSE {text} END")
    } else {
        text
    };
    let output = match policy {
        OutputPolicy::Full => output,
        OutputPolicy::Cap => format!("substr({output},1,512)"),
        // All four current providers can put verbatim output in the summary field.
        // Keep actual short image notices, non-result summaries and all input summaries.
        OutputPolicy::NoRaw => format!(
            "CASE WHEN m.kind<>'tool_result' OR {output}='[Image]' OR {output} GLOB '[[]*[0-9] images]' THEN {output} END"
        ),
    };
    let body = [
        "m.role",
        "m.kind",
        &text,
        "m.tool_name",
        "m.tool_status",
        &input,
        &output,
    ]
    .map(|column| format!("nullif({column},'')"))
    .join(",");
    exec(db, &format!("CREATE VIEW {ARTIFACTS} AS
        SELECT -c.rowid AS rowid, 'conversation' AS kind, c.id AS owner_id, c.id AS conversation_id,
        c.project_id, coalesce(nullif(concat_ws(char(10),nullif(c.session_title,''),nullif(c.title,'')),''),c.provider||' conversation') AS title, h.body
        FROM conversations c JOIN history_header_body h ON h.rowid=c.rowid
        UNION ALL
        SELECT m.rowid, 'conversation_message', m.id, m.conversation_id, c.project_id,
        c.provider||' '||m.role||CASE WHEN coalesce(c.session_title,c.title,'')<>'' THEN ': '||coalesce(c.session_title,c.title) ELSE '' END,
        concat_ws(char(10),{body})
        FROM conversation_messages m JOIN conversations c ON c.id=m.conversation_id;")).await
}

pub async fn sized(db: &mut SqliteConnection, name: &str, path: &Path) -> Result<()> {
    let fts: Option<i64> = sqlx::query_scalar(
        "SELECT sum(pgsize) FROM dbstat WHERE name GLOB 'conversation_history_fts_*'",
    )
    .fetch_one(&mut *db)
    .await?;
    let content: Option<i64> = sqlx::query_scalar(
        "SELECT sum(pgsize) FROM dbstat WHERE name='conversation_history_fts_content'",
    )
    .fetch_one(&mut *db)
    .await?;
    let main = storage::bytes(path) as i64;
    let mapping: Option<i64> = sqlx::query_scalar(
        "SELECT sum(pgsize) FROM dbstat WHERE name LIKE 'conversation_history_rows%'",
    )
    .fetch_one(db)
    .await?;
    println!(
        "size {name} main_B {main} wal_B {} other_B {} fts_content_B {} fts_postings_B {} mapping_B {}",
        storage::wal(path),
        main - fts.unwrap_or(0) - mapping.unwrap_or(0),
        content.unwrap_or(0),
        fts.unwrap_or(0) - content.unwrap_or(0),
        mapping.unwrap_or(0)
    );
    Ok(())
}

pub async fn fts_build(
    db: &mut SqliteConnection,
    path: &Path,
    name: &str,
    zipped: bool,
    column: bool,
) -> Result<()> {
    let t = Instant::now();
    let content = if zipped {
        format!(",content='{ARTIFACTS}',content_rowid='rowid'")
    } else {
        String::new()
    };
    let detail = if column { "column" } else { "full" };
    exec(db, &format!("CREATE VIRTUAL TABLE {FTS} USING fts5({STANDARD}, tokenize='porter unicode61',detail={detail}{content});
        CREATE TABLE conversation_history_rows(fts_rowid INTEGER PRIMARY KEY,conversation_id TEXT NOT NULL,
            kind TEXT NOT NULL, owner_id TEXT NOT NULL, hidden_root INTEGER NOT NULL);
        CREATE INDEX conversation_history_rows_conversation ON conversation_history_rows(conversation_id);")).await?;
    let mut last = i64::MIN;
    let mut peak = 0;
    let mut docs = 0;
    loop {
        // Explicit windows in both UNION arms keep the view on primary-key range scans.
        let rowids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT rowid FROM {ARTIFACTS} WHERE rowid>? ORDER BY rowid LIMIT 500"
        )))
        .bind(last)
        .fetch_all(&mut *db)
        .await?;
        let Some(end) = rowids.last().copied() else {
            break;
        };
        let mut tx = db.begin().await?;
        docs += sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {FTS}(rowid,{COLS}) SELECT rowid,{COLS} FROM {ARTIFACTS}
            WHERE rowid>? AND rowid<=? AND (trim(title)<>'' OR trim(body)<>'') ORDER BY rowid"
        )))
        .bind(last)
        .bind(end)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        mapping(&mut tx, last, end).await?;
        tx.commit().await?;
        peak = peak.max(storage::wal(path));
        last = end;
    }
    let built = ms(t);
    let t = Instant::now();
    // Healthy index from a bounded merge, as opposed to a single enormous optimize transaction.
    for _ in 0..15 {
        let changes: i64 = sqlx::query_scalar("SELECT total_changes()")
            .fetch_one(&mut *db)
            .await?;
        exec(
            db,
            &format!("INSERT INTO {FTS}({FTS},rank) VALUES('merge',64)"),
        )
        .await?;
        peak = peak.max(storage::wal(path));
        let next: i64 = sqlx::query_scalar("SELECT total_changes()")
            .fetch_one(&mut *db)
            .await?;
        if next - changes < 2 {
            break;
        }
    }
    storage::checkpoint(db).await?;
    println!(
        "build {name} docs {docs} insert_ms {built:.3} bounded_merge_checkpoint_ms {:.3} peak_wal_B {peak}",
        ms(t)
    );
    sized(db, name, path).await?;
    if zipped {
        // rank=1 compares postings against the external view, including every token.
        exec(
            db,
            &format!("INSERT INTO {FTS}({FTS},rank) VALUES('integrity-check',1)"),
        )
        .await?;
    } else {
        exec(
            db,
            &format!("INSERT INTO {FTS}({FTS}) VALUES('integrity-check')"),
        )
        .await?;
    }
    Ok(())
}

pub async fn mapping(db: &mut SqliteConnection, last: i64, end: i64) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO conversation_history_rows SELECT a.rowid,a.conversation_id,a.kind,a.owner_id,{HIDDEN_ROOT}
        FROM {ARTIFACTS} a JOIN conversations c ON c.id=a.conversation_id WHERE a.rowid>? AND a.rowid<=?")))
        .bind(last).bind(end).execute(db).await?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Artifact,
    Conversation,
}

pub struct Case {
    pub label: String,
    pub query: &'static str,
    pub mode: Mode,
    pub project: Option<String>,
    pub provider: Option<String>,
    pub kind: Option<&'static str>,
    pub owner: Option<String>,
    pub phrase_probe: bool,
}

static TERMS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_./#@:\-]+").unwrap());

impl Case {
    pub fn atoms(&self) -> Vec<(&str, bool)> {
        if self.phrase_probe {
            return vec![(self.query, false)];
        }
        let mut words = TERMS
            .find_iter(self.query)
            .map(|m| (m.as_str(), false))
            .collect::<Vec<_>>();
        if self.mode == Mode::Conversation {
            if let Some((text, prefix)) = words.last_mut() {
                *prefix = text.encode_utf16().count() >= 3;
            }
        }
        words
    }
    fn matcher(&self) -> String {
        self.atoms()
            .iter()
            .map(|(text, prefix)| format!("\"{text}\"{}", if *prefix { "*" } else { "" }))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub async fn cases(db: &mut SqliteConnection) -> Result<Vec<Case>> {
    let projects: Vec<String> = sqlx::query_scalar("SELECT project_id FROM conversations WHERE project_id IS NOT NULL GROUP BY project_id ORDER BY count(*) DESC LIMIT 3").fetch_all(&mut *db).await?;
    let mut cases = Vec::new();
    let corpus = [
        "function",
        "file",
        "test",
        "error",
        "project",
        "user",
        "import",
        "server",
        "tool",
        "conversation",
        "tokio",
        "alacritty_terminal",
        "sqlite3",
        "node:sqlite",
        "zstd",
        "use_railway",
        "mbx",
        "patterm_mcp",
        "package.json",
        "src/main.rs",
        "Cargo.toml",
        "app/Services",
        "history.db",
        "PLAN.md",
        "AGENTS.md",
        "pnpm-lock.yaml",
        "permission denied",
        "No such file or directory",
        "failed to compile",
        "connection refused",
        "exit code",
        "syntax error",
        "undefined reference",
        "database is locked",
        "\"cargo check\"",
        "\"pull request\"",
        "\"read only\"",
        "\"working directory\"",
        "rust rewrite",
        "test failures",
        "github actions",
        "configur",
        "authen",
        "checkp",
        "migrat",
        "decomp",
        "websock",
        "fs",
        "npm",
        "SQLite WAL",
        "PostgreSQL",
        "Überprüfung",
        "sélection",
        "command not found",
    ];
    for (i, q) in corpus.into_iter().enumerate() {
        let mode = if (38..49).contains(&i) {
            Mode::Conversation
        } else {
            Mode::Artifact
        };
        let project = (i % 6 == 0 || mode == Mode::Conversation)
            .then(|| projects[i / 6 % projects.len()].clone());
        cases.push(Case {
            label: format!("Q{:02}", i + 1),
            query: q,
            mode,
            project,
            provider: (i % 11 == 0).then(|| "codex".to_owned()),
            kind: (i % 13 == 0 && mode == Mode::Artifact).then_some("conversation_message"),
            owner: None,
            phrase_probe: false,
        });
    }
    let owner = sqlx::query_scalar("SELECT id FROM conversation_messages WHERE text LIKE '%sqlite%' ORDER BY length(text) LIMIT 1").fetch_optional(&mut *db).await?;
    cases.push(Case {
        label: "OWNER".into(),
        query: "sqlite",
        mode: Mode::Artifact,
        project: None,
        provider: None,
        kind: Some("conversation_message"),
        owner,
        phrase_probe: false,
    });
    cases.push(Case {
        label: "KIND".into(),
        query: "conversation",
        mode: Mode::Artifact,
        project: None,
        provider: None,
        kind: Some("conversation"),
        owner: None,
        phrase_probe: false,
    });
    for (label, query) in [
        ("P1", "permission denied"),
        ("P2", "cargo check"),
        ("P3", "working directory"),
    ] {
        cases.push(Case {
            label: label.into(),
            query,
            mode: Mode::Artifact,
            project: None,
            provider: None,
            kind: None,
            owner: None,
            phrase_probe: true,
        });
    }
    Ok(cases)
}

pub async fn conversation_preview(
    db: &mut SqliteConnection,
    rowid: i64,
    zipped: bool,
    case: &Case,
) -> Result<String> {
    if rowid < 0 {
        return Ok(String::new());
    }
    let fields = ["text", "tool_input_summary", "tool_output_summary"]
        .map(|field| format!("nullif({},'')", unzip(field, zipped)))
        .join(",");
    let text: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT concat_ws(' ',{fields}) FROM {MSG} WHERE rowid=?"
    )))
    .bind(rowid)
    .fetch_one(db)
    .await?;
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut at = flat.len();
    let mut matches = Vec::new();
    for (term, prefix) in case.atoms() {
        let pattern = regex::RegexBuilder::new(&regex::escape(term))
            .case_insensitive(true)
            .build()?;
        for m in pattern.find_iter(&flat) {
            let beginning = flat[..m.start()]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
            let end = flat[m.end()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            if beginning && (prefix || end) {
                at = at.min(m.start());
                matches.push(m.range());
            }
        }
    }
    if at == flat.len() {
        at = 0;
    }
    let before = flat[..at].encode_utf16().count();
    let offsets = flat
        .char_indices()
        .scan(0, |utf16, (i, c)| {
            let offset = *utf16;
            *utf16 += c.len_utf16();
            Some((offset, i))
        })
        .collect::<Vec<_>>();
    let to_utf8 = |offset| {
        offsets
            .iter()
            .find(|(units, _)| *units >= offset)
            .map(|(_, i)| *i)
            .unwrap_or(flat.len())
    };
    let start = to_utf8(before.saturating_sub(40));
    let end = to_utf8(before + 120);
    let mut preview = String::new();
    if start > 0 {
        preview.push('…');
    }
    let mut cursor = start;
    matches.sort_by_key(|r| (r.start, r.end));
    for hit in matches {
        if hit.start < cursor || hit.end > end {
            continue;
        }
        preview.push_str(&flat[cursor..hit.start]);
        preview.push('\u{2}');
        preview.push_str(&flat[hit.clone()]);
        preview.push('\u{3}');
        cursor = hit.end;
    }
    preview.push_str(&flat[cursor..end]);
    if end < flat.len() {
        preview.push('…');
    }
    Ok(preview)
}

pub async fn fts_search(db: &mut SqliteConnection, case: &Case, zipped: bool) -> Result<Hits> {
    let conv = case.mode == Mode::Conversation;
    let bm = if conv {
        format!("bm25({FTS},0,0,0,0,4,1)")
    } else {
        format!("bm25({FTS})")
    };
    let query = case.matcher();
    let mut hits = Vec::new();
    // Stream from FTS, following the TS worker's narrow ranked cursor. Drop it
    // before querying snippets on the same connection.
    let mut winners = Vec::new();
    {
        let mut seen = HashSet::new();
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {FTS}.rowid,r.conversation_id,{bm} AS score
            FROM {FTS} CROSS JOIN conversation_history_rows r ON r.fts_rowid={FTS}.rowid
            CROSS JOIN conversations c ON c.id=r.conversation_id
            WHERE {FTS} MATCH ?6 AND {SCOPE} ORDER BY score,{FTS}.rowid"
        )))
        .bind(&case.project)
        .bind(&case.provider)
        .bind(conv)
        .bind(case.kind)
        .bind(&case.owner)
        .bind(&query)
        .fetch(&mut *db);
        while let Some(row) = rows.try_next().await? {
            let rowid: i64 = row.get(0);
            let cid: String = row.get(1);
            if conv && !seen.insert(cid.clone()) {
                continue;
            }
            winners.push((rowid, if conv { cid } else { rowid.to_string() }));
            if winners.len() == 20 {
                break;
            }
        }
    }
    for (rowid, key) in winners {
        let snippet = if conv {
            conversation_preview(db, rowid, zipped, case).await?
        } else {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT snippet({FTS},5,'[',']','...',24) FROM {FTS} WHERE {FTS} MATCH ? AND rowid=?")))
                .bind(&query).bind(rowid).fetch_one(&mut *db).await?
        };
        hits.push((key, snippet, rowid));
    }
    Ok(hits)
}

pub async fn matching_docs(db: &mut SqliteConnection, case: &Case) -> Result<HashSet<i64>> {
    let ids = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {FTS}.rowid
        FROM {FTS} CROSS JOIN conversation_history_rows r ON r.fts_rowid={FTS}.rowid
        CROSS JOIN conversations c ON c.id=r.conversation_id WHERE {FTS} MATCH ?6 AND {SCOPE}"
    )))
    .bind(&case.project)
    .bind(&case.provider)
    .bind(case.mode == Mode::Conversation)
    .bind(case.kind)
    .bind(&case.owner)
    .bind(case.matcher())
    .fetch_all(db)
    .await?;
    Ok(ids.into_iter().collect())
}

pub async fn doc_matches(db: &mut SqliteConnection, case: &Case, rowid: i64) -> Result<bool> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS(SELECT 1 FROM {FTS}
        WHERE {FTS} MATCH ? AND rowid=?)"
    )))
    .bind(case.matcher())
    .bind(rowid)
    .fetch_one(db)
    .await?)
}

pub fn parity(
    name: &str,
    case: &Case,
    base: &std::result::Result<Hits, String>,
    other: &std::result::Result<Hits, String>,
) {
    let flags = format!(
        "{}{}{}{}",
        if case.project.is_some() { "P" } else { "-" },
        if case.provider.is_some() { "V" } else { "-" },
        if case.kind.is_some() { "K" } else { "-" },
        if case.owner.is_some() { "O" } else { "-" }
    );
    let mode = if case.phrase_probe {
        "MATCH phrase"
    } else if case.mode == Mode::Conversation {
        "conversation"
    } else {
        "artifact"
    };
    match (base, other) {
        (Ok(base), Ok(other)) => {
            let counts = |k| {
                let b = base.iter().take(k).map(|h| &h.0).collect::<HashSet<_>>();
                let c = other.iter().take(k).map(|h| &h.0).collect::<HashSet<_>>();
                (b.intersection(&c).count(), b.len(), c.len())
            };
            let (o10, b10, c10) = counts(10);
            let (o20, b20, c20) = counts(20);
            let ranks: HashMap<_, _> = base
                .iter()
                .enumerate()
                .map(|(i, (id, s, row))| (id, (i, s, row)))
                .collect();
            let (mut displacement, mut moved, mut snippets, mut empty, mut changed_doc) =
                (0, 0, 0, 0, 0);
            for (i, (id, s, row)) in other.iter().enumerate() {
                if s.is_empty() {
                    empty += 1;
                }
                if let Some((j, original, old_row)) = ranks.get(id) {
                    displacement += i.abs_diff(*j);
                    moved += usize::from(i != *j);
                    snippets += usize::from(s == *original);
                    changed_doc += usize::from(row != *old_row);
                }
            }
            println!(
                "parity\t{name}\t{}\t{mode}\t{flags}\t{}\t{b10}\t{c10}\t{o10}\t{b20}\t{c20}\t{o20}\t{moved}\t{displacement}\t{snippets}\t{empty}\t{changed_doc}",
                case.label, case.query
            );
        }
        (Ok(base), Err(other)) => println!(
            "parity_error\t{name}\t{}\t{mode}\t{flags}\t{}\t{}\t{other}",
            case.label,
            case.query,
            base.len()
        ),
        (Err(base), _) => println!(
            "baseline_error\t{}\t{mode}\t{flags}\t{}\t{base}",
            case.label, case.query
        ),
    }
}
