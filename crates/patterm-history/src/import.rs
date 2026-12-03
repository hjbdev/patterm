//! Imports a TypeScript-era `history.db` into a fresh database in the
//! compressed layout (PLAN M8 step 4).
//!
//! The source is opened read-only and read in short statements. The target
//! is written in bounded transactions, its WAL checkpointed whenever it
//! grows, and free disk checked after every commit. Every message is read
//! back through `history_text` and compared with its source bytes. A failed
//! import deletes the target, so staging restarts from nothing.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::{Connection, Row, Sqlite, SqliteConnection, TypeInfo, ValueRef};

use crate::codec::{RAW_BELOW, train};
use crate::write::{NewConversation, NewMessage, write_conversation, write_message};
use crate::{Error, HEADER_DOCS, History, Options, Result};

/// Rows and payload bytes per target transaction.
const BATCH_ROWS: usize = 512;
const BATCH_BYTES: usize = 8 << 20;
/// Rows per source read.
const PAGE: i64 = 256;
/// The WAL is checkpointed once it passes this, and must never reach twice it.
const WAL_CHECKPOINT: u64 = 64 << 20;
/// Index documents per transaction.
const FTS_WINDOW: i64 = 500;
/// Dictionary training: evenly spaced windows of consecutive messages, each
/// sample cut to a size zstd trains on quickly.
const TRAINING_WINDOWS: i64 = 600;
const TRAINING_WINDOW_ROWS: i64 = 30;
const TRAINING_SAMPLE_BYTES: usize = 64 << 10;

/// Which source conversations to import.
#[derive(Debug, Clone, Copy)]
pub enum Selection {
    All,
    /// One of 20 stable hash buckets of conversation IDs, the sampling M0.5
    /// and M0.9 used. Tables not tied to a conversation are copied whole.
    Bucket(u64),
}

impl Selection {
    fn includes(self, conversation_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Bucket(bucket) => {
                let hash = conversation_id
                    .bytes()
                    .fold(0x305b_c384_2223_25a1_u64, |hash, byte| {
                        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
                    });
                hash % 20 == bucket
            }
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct ImportReport {
    /// Rows written per table, each checked against the target's count, and
    /// with [`Selection::All`] against the source's too.
    pub rows: BTreeMap<&'static str, u64>,
    /// Batches the source still marked running, carried as interrupted.
    pub interrupted_batches: u64,
    pub dictionary_bytes: usize,
    /// Message payloads before and after compression.
    pub payload_bytes: u64,
    pub stored_payload_bytes: u64,
    pub train_seconds: f64,
    pub copy_seconds: f64,
    pub index_seconds: f64,
    pub verify_seconds: f64,
    pub longest_source_read_ms: f64,
    pub peak_wal_bytes: u64,
    pub database_bytes: u64,
}

/// Imports `source` into a new database at `target`, which must not exist.
/// `min_free_bytes` is the disk reserve the import never eats into.
pub async fn import(
    source: &Path,
    target: &Path,
    selection: Selection,
    min_free_bytes: u64,
) -> Result<ImportReport> {
    if target.exists() {
        return Err(Error::Verification(format!(
            "{} already exists",
            target.display()
        )));
    }
    let outcome = run(source, target, selection, min_free_bytes).await;
    if outcome.is_err() {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(sidecar(target, suffix));
        }
    }
    outcome
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

async fn run(
    source: &Path,
    target: &Path,
    selection: Selection,
    min_free_bytes: u64,
) -> Result<ImportReport> {
    let mut source = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await?;
    let history = History::open(
        target,
        Options {
            readers: 1,
            ..Options::default()
        },
    )
    .await?;
    let mut report = ImportReport {
        rows: CARRIED.iter().map(|table| (*table, 0)).collect(),
        ..Default::default()
    };
    let started = Instant::now();
    if let Some(dictionary) = train_on(&mut source, &mut report).await? {
        report.dictionary_bytes = dictionary.len();
        history.writer.install_dictionary(&dictionary).await?;
    }
    report.train_seconds = started.elapsed().as_secs_f64();

    let mut import = Import {
        source: &mut source,
        target: history.writer.pool.acquire().await?,
        history: &history,
        path: target,
        selection,
        min_free_bytes,
        report,
        pending: Pending::default(),
    };

    let started = Instant::now();
    import.copy().await?;
    import.report.copy_seconds = started.elapsed().as_secs_f64();

    let started = Instant::now();
    import.build_index().await?;
    import.report.index_seconds = started.elapsed().as_secs_f64();

    let started = Instant::now();
    import.verify().await?;
    import.report.verify_seconds = started.elapsed().as_secs_f64();

    let mut report = import.report;
    drop(import.target);
    history.close().await;
    report.database_bytes = std::fs::metadata(target)
        .map(|meta| meta.len())
        .unwrap_or(0);
    Ok(report)
}

/// Messages written in the open transaction, checked once it commits.
#[derive(Default)]
struct Pending {
    messages: Vec<(String, NewMessage)>,
    rows: usize,
    bytes: usize,
}

struct Import<'a> {
    source: &'a mut SqliteConnection,
    target: PoolConnection<Sqlite>,
    history: &'a History,
    path: &'a Path,
    selection: Selection,
    min_free_bytes: u64,
    report: ImportReport,
    pending: Pending,
}

/// A source value with its storage class, so it is written back unchanged.
enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

fn cells(row: &SqliteRow) -> Result<Vec<Cell>> {
    (0..row.len())
        .map(|index| {
            let raw = row.try_get_raw(index)?;
            if raw.is_null() {
                return Ok(Cell::Null);
            }
            let class = raw.type_info().name().to_owned();
            Ok(match class.as_str() {
                "INTEGER" => Cell::Integer(row.try_get(index)?),
                "REAL" => Cell::Real(row.try_get(index)?),
                "TEXT" => Cell::Text(row.try_get(index)?),
                _ => Cell::Blob(row.try_get(index)?),
            })
        })
        .collect()
}

impl Import<'_> {
    async fn read(&mut self, sql: &str, binds: &[&str]) -> Result<Vec<SqliteRow>> {
        read(self.source, &mut self.report, sql, binds).await
    }

    async fn begin(&mut self) -> Result<()> {
        sqlx::raw_sql("begin immediate")
            .execute(&mut *self.target)
            .await?;
        Ok(())
    }

    /// Commits when the open transaction is big enough, and verifies it.
    async fn maybe_commit(&mut self) -> Result<()> {
        if self.pending.rows >= BATCH_ROWS || self.pending.bytes >= BATCH_BYTES {
            self.commit().await?;
            self.begin().await?;
        }
        Ok(())
    }

    async fn commit(&mut self) -> Result<()> {
        sqlx::raw_sql("commit").execute(&mut *self.target).await?;
        self.check_messages().await?;
        self.pending = Pending::default();
        self.bound_wal().await
    }

    async fn bound_wal(&mut self) -> Result<()> {
        let wal = std::fs::metadata(sidecar(self.path, "-wal"))
            .map(|meta| meta.len())
            .unwrap_or(0);
        self.report.peak_wal_bytes = self.report.peak_wal_bytes.max(wal);
        if wal >= 2 * WAL_CHECKPOINT {
            return Err(Error::Verification(format!("the WAL reached {wal} bytes")));
        }
        if wal >= WAL_CHECKPOINT {
            sqlx::raw_sql("pragma wal_checkpoint(truncate)")
                .execute(&mut *self.target)
                .await?;
        }
        let free = free_bytes(self.path)?;
        if free < self.min_free_bytes {
            return Err(Error::Verification(format!(
                "only {free} bytes of disk left"
            )));
        }
        Ok(())
    }

    /// Reads the committed messages back through `history_text`.
    async fn check_messages(&mut self) -> Result<()> {
        for (_, message) in &self.pending.messages {
            let stored: (String, Option<String>, Option<String>, String) = sqlx::query_as(
                "select history_text(text, dict_id), history_text(tool_input_summary, dict_id),
                  history_text(tool_output_summary, dict_id), history_text(metadata, dict_id)
                from conversation_messages where id = ?",
            )
            .bind(&message.id)
            .fetch_one(&mut *self.target)
            .await?;
            if stored
                != (
                    message.text.clone(),
                    message.tool_input_summary.clone(),
                    message.tool_output_summary.clone(),
                    message.metadata.clone(),
                )
            {
                return Err(Error::Verification(format!(
                    "message {} did not read back unchanged",
                    message.id
                )));
            }
        }
        Ok(())
    }

    fn count(&mut self, table: &'static str, rows: usize) {
        *self.report.rows.entry(table).or_default() += rows as u64;
        self.pending.rows += rows;
    }

    async fn copy(&mut self) -> Result<()> {
        self.begin().await?;
        for table in [
            "conversation_import_batches",
            "conversation_import_files",
            "conversation_import_watermarks",
            "conversation_deletions",
            "provider_rate_limits",
            "provider_rate_limit_readings",
        ] {
            self.copy_table(table).await?;
        }
        // The TypeScript server is quit before the import, so a batch still
        // marked running was cut short.
        self.report.interrupted_batches = sqlx::query(
            "update conversation_import_batches set status = 'interrupted' where status = 'running'",
        )
        .execute(&mut *self.target)
        .await?
        .rows_affected();
        let mut vectors = HashSet::new();
        let mut after = i64::MIN;
        loop {
            let rows = self
                .read(&format!("select rowid, * from conversations where rowid > {after} order by rowid limit {PAGE}"), &[])
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.try_get(0)?;
            for row in rows {
                let id: String = row.try_get("id")?;
                if self.selection.includes(&id) {
                    self.copy_conversation(&row, &mut vectors).await?;
                }
            }
        }
        // Message inserts queued every conversation for embedding; the
        // source's queue is the one to keep.
        sqlx::query("delete from history_embedding_queue")
            .execute(&mut *self.target)
            .await?;
        let selection = self.selection;
        let queue = self
            .read("select * from history_embedding_queue order by rowid", &[])
            .await?;
        let queue: Vec<_> = queue
            .into_iter()
            .filter(|row| {
                row.try_get::<String, _>("conversation_id")
                    .is_ok_and(|id| selection.includes(&id))
            })
            .collect();
        self.insert_rows("history_embedding_queue", &queue).await?;
        match self.selection {
            Selection::All => self.copy_vectors().await?,
            Selection::Bucket(_) => {
                for (model_key, content_hash) in vectors {
                    let rows = self
                        .read(
                            "select * from history_embedding_vectors where model_key = ? and content_hash = ?",
                            &[&model_key, &content_hash],
                        )
                        .await?;
                    self.insert_rows("history_embedding_vectors", &rows).await?;
                    self.maybe_commit().await?;
                }
            }
        }
        self.commit().await
    }

    async fn copy_table(&mut self, table: &'static str) -> Result<()> {
        let mut after = i64::MIN;
        loop {
            let rows = self
                .read(&format!("select rowid, * from {table} where rowid > {after} order by rowid limit {PAGE}"), &[])
                .await?;
            let Some(last) = rows.last() else {
                return Ok(());
            };
            after = last.try_get(0)?;
            self.insert_rows(table, &rows).await?;
            self.maybe_commit().await?;
        }
    }

    async fn copy_vectors(&mut self) -> Result<()> {
        let mut after = (String::new(), String::new());
        loop {
            let rows = self
                .read(
                    &format!(
                        "select * from history_embedding_vectors where (model_key, content_hash) > (?, ?)
                        order by model_key, content_hash limit {PAGE}"
                    ),
                    &[&after.0, &after.1],
                )
                .await?;
            let Some(last) = rows.last() else {
                return Ok(());
            };
            after = (last.try_get("model_key")?, last.try_get("content_hash")?);
            self.insert_rows("history_embedding_vectors", &rows).await?;
            self.maybe_commit().await?;
        }
    }

    /// Writes rows into the same-named target table, column for column. A
    /// leading `rowid` column is ignored: rowid tables here have their own key.
    async fn insert_rows(&mut self, table: &'static str, rows: &[SqliteRow]) -> Result<()> {
        let Some(first) = rows.first() else {
            return Ok(());
        };
        let columns: Vec<&str> = first
            .columns()
            .iter()
            .map(sqlx::Column::name)
            .filter(|c| *c != "rowid")
            .collect();
        let skip = first.len() - columns.len();
        let sql = format!(
            "insert into {table} ({}) values ({})",
            columns.join(", "),
            vec!["?"; columns.len()].join(", ")
        );
        for row in rows {
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.clone()));
            for cell in cells(row)?.into_iter().skip(skip) {
                self.pending.bytes += match &cell {
                    Cell::Text(text) => text.len(),
                    Cell::Blob(blob) => blob.len(),
                    _ => 8,
                };
                query = match cell {
                    Cell::Null => query.bind(None::<i64>),
                    Cell::Integer(value) => query.bind(value),
                    Cell::Real(value) => query.bind(value),
                    Cell::Text(value) => query.bind(value),
                    Cell::Blob(value) => query.bind(value),
                };
            }
            query.execute(&mut *self.target).await?;
        }
        self.count(table, rows.len());
        Ok(())
    }

    async fn copy_conversation(
        &mut self,
        row: &SqliteRow,
        vectors: &mut HashSet<(String, String)>,
    ) -> Result<()> {
        let id: String = row.try_get("id")?;
        let conversation = NewConversation {
            id: id.clone(),
            provider: row.try_get("provider")?,
            provider_conversation_id: row.try_get("provider_conversation_id")?,
            project_id: row.try_get("project_id")?,
            session_id: row.try_get("session_id")?,
            process_id: row.try_get("process_id")?,
            worktree_id: row.try_get("worktree_id")?,
            source_file_id: row.try_get("source_file_id")?,
            title: row.try_get("title")?,
            cwd: row.try_get("cwd")?,
            provider_version: row.try_get("provider_version")?,
            started_at: row.try_get("started_at")?,
            updated_at: row.try_get("updated_at")?,
            ended_at: row.try_get("ended_at")?,
            status: row.try_get("status")?,
            link_confidence: row.try_get("link_confidence")?,
            link_reason: row.try_get("link_reason")?,
            metadata: row.try_get("metadata")?,
            created_at: row.try_get("created_at")?,
            imported_at: row.try_get("imported_at")?,
        };
        write_conversation(&mut self.target, &conversation).await?;
        let session_title: Option<String> = row.try_get("session_title")?;
        sqlx::query("update conversations set session_title = ? where id = ?")
            .bind(session_title)
            .bind(&id)
            .execute(&mut *self.target)
            .await?;
        self.count("conversations", 1);

        let mut after = i64::MIN;
        loop {
            let rows = self
                .read(
                    &format!(
                        "select * from conversation_messages where conversation_id = ? and seq > {after}
                        order by seq limit {PAGE}"
                    ),
                    &[&id],
                )
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.try_get("seq")?;
            for row in rows {
                let message = message(&row)?;
                let encoded = self.history.writer.encode(&message)?;
                self.report.payload_bytes += payload_bytes(&message);
                self.report.stored_payload_bytes += encoded.stored_bytes();
                write_message(&mut self.target, &id, &message, encoded).await?;
                self.pending.bytes += payload_bytes(&message) as usize;
                self.count("conversation_messages", 1);
                self.pending.messages.push((id.clone(), message));
                self.maybe_commit().await?;
            }
        }
        for table in [
            "conversation_media",
            "conversation_skill_uses",
            "conversation_usage",
            "summary_prose_sources",
            "summary_prose",
            "history_embedding_passages",
            "history_embedding_state",
        ] {
            let rows = self
                .read(
                    &format!("select * from {table} where conversation_id = ? order by rowid"),
                    &[&id],
                )
                .await?;
            if table == "history_embedding_passages" {
                for row in &rows {
                    vectors.insert((row.try_get("model_key")?, row.try_get("content_hash")?));
                }
            }
            self.insert_rows(table, &rows).await?;
            self.maybe_commit().await?;
        }
        Ok(())
    }

    /// Indexes every header and message from the view, a window at a time.
    async fn build_index(&mut self) -> Result<()> {
        for (first, table) in [(0, "conversation_messages"), (HEADER_DOCS, "conversations")] {
            let last: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "select max(doc_id) from {table}"
            )))
            .fetch_one(&mut *self.target)
            .await?;
            let mut at = first;
            while let Some(last) = last.filter(|last| at < *last) {
                let end = (at + FTS_WINDOW).min(last);
                self.begin().await?;
                sqlx::query(
                    "insert into conversation_history_fts (rowid, kind, owner_id, conversation_id, project_id, title, body)
                    select rowid, kind, owner_id, conversation_id, project_id, title, body
                    from history_search_documents where rowid > ? and rowid <= ?",
                )
                .bind(at)
                .bind(end)
                .execute(&mut *self.target)
                .await?;
                self.commit().await?;
                at = end;
            }
        }
        // A few bounded merges leave the index in fewer segments without one
        // huge optimise transaction.
        for _ in 0..16 {
            let before: i64 = sqlx::query_scalar("select total_changes()")
                .fetch_one(&mut *self.target)
                .await?;
            sqlx::raw_sql("insert into conversation_history_fts (conversation_history_fts, rank) values ('merge', 64)")
                .execute(&mut *self.target)
                .await?;
            self.bound_wal().await?;
            let after: i64 = sqlx::query_scalar("select total_changes()")
                .fetch_one(&mut *self.target)
                .await?;
            if after - before < 2 {
                break;
            }
        }
        Ok(())
    }

    async fn verify(&mut self) -> Result<()> {
        crate::check_index(&mut self.target).await?;
        let violations = sqlx::query("pragma foreign_key_check")
            .fetch_all(&mut *self.target)
            .await?;
        if !violations.is_empty() {
            return Err(Error::Verification(format!(
                "{} foreign key violations",
                violations.len()
            )));
        }
        let rows = self.report.rows.clone();
        for (table, written) in rows {
            let sql = format!("select count(*) from {table}");
            let target: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .fetch_one(&mut *self.target)
                .await?;
            let expected = match self.selection {
                Selection::All => self.read(&sql, &[]).await?[0].try_get::<i64, _>(0)?,
                Selection::Bucket(_) => written as i64,
            };
            if target != written as i64 || target != expected {
                return Err(Error::Verification(format!(
                    "{table}: wrote {written}, target has {target}, expected {expected}"
                )));
            }
        }
        let running: i64 = sqlx::query_scalar(
            "select count(*) from conversation_import_batches where status = 'running'",
        )
        .fetch_one(&mut *self.target)
        .await?;
        if running != 0 {
            return Err(Error::Verification(format!(
                "{running} import batches still marked running"
            )));
        }
        let documents: i64 = sqlx::query_scalar(
            "select (select count(*) from conversations where link_reason is not ?1) + (select count(*) from conversation_messages m
              join conversations c on c.id = m.conversation_id where c.link_reason is not ?1)",
        )
        .bind(crate::link::OPENCODE_BACKING_REASON)
        .fetch_one(&mut *self.target)
        .await?;
        let indexed: i64 =
            sqlx::query_scalar("select count(*) from conversation_history_fts_docsize")
                .fetch_one(&mut *self.target)
                .await?;
        if documents != indexed {
            return Err(Error::Verification(format!(
                "{indexed} index documents for {documents} rows"
            )));
        }
        sqlx::raw_sql("pragma wal_checkpoint(truncate)")
            .execute(&mut *self.target)
            .await?;
        Ok(())
    }
}

fn message(row: &SqliteRow) -> Result<NewMessage> {
    Ok(NewMessage {
        id: row.try_get("id")?,
        provider_message_id: row.try_get("provider_message_id")?,
        parent_provider_message_id: row.try_get("parent_provider_message_id")?,
        turn_id: row.try_get("turn_id")?,
        seq: row.try_get("seq")?,
        role: row.try_get("role")?,
        kind: row.try_get("kind")?,
        text: row.try_get("text")?,
        tool_name: row.try_get("tool_name")?,
        tool_status: row.try_get("tool_status")?,
        tool_input_summary: row.try_get("tool_input_summary")?,
        tool_output_summary: row.try_get("tool_output_summary")?,
        redaction_count: row.try_get("redaction_count")?,
        token_count: row.try_get("token_count")?,
        provider_created_at: row.try_get("provider_created_at")?,
        metadata: row.try_get("metadata")?,
        created_at: row.try_get("created_at")?,
    })
}

fn payload_bytes(message: &NewMessage) -> u64 {
    let optional = |value: &Option<String>| value.as_ref().map_or(0, String::len);
    (message.text.len()
        + optional(&message.tool_input_summary)
        + optional(&message.tool_output_summary)
        + message.metadata.len()) as u64
}

fn free_bytes(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = std::ffi::CString::new(directory.as_os_str().as_bytes())
        .map_err(|_| Error::Verification("the target path contains a NUL byte".to_owned()))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a NUL-terminated path and a buffer statvfs fills on success.
    if unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(Error::Verification(format!(
            "statvfs failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: statvfs returned 0, so it filled the buffer.
    let stats = unsafe { stats.assume_init() };
    #[allow(
        clippy::useless_conversion,
        reason = "narrower than u64 on some targets"
    )]
    Ok(u64::from(stats.f_bavail) * u64::from(stats.f_frsize))
}

/// Every carried table, so an empty one is still counted and checked.
const CARRIED: &[&str] = &[
    "conversation_import_batches",
    "conversation_import_files",
    "conversation_import_watermarks",
    "conversation_deletions",
    "provider_rate_limits",
    "provider_rate_limit_readings",
    "conversations",
    "conversation_messages",
    "conversation_media",
    "conversation_skill_uses",
    "conversation_usage",
    "summary_prose_sources",
    "summary_prose",
    "history_embedding_passages",
    "history_embedding_state",
    "history_embedding_queue",
    "history_embedding_vectors",
];

/// One short read of the source, timed.
async fn read(
    source: &mut SqliteConnection,
    report: &mut ImportReport,
    sql: &str,
    binds: &[&str],
) -> Result<Vec<SqliteRow>> {
    let started = Instant::now();
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()));
    for bind in binds {
        query = query.bind(*bind);
    }
    let rows = query.fetch_all(source).await?;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    report.longest_source_read_ms = report.longest_source_read_ms.max(elapsed);
    Ok(rows)
}

/// Trains a dictionary on evenly spaced windows of the source's messages, or
/// returns `None` when it has none.
async fn train_on(
    source: &mut SqliteConnection,
    report: &mut ImportReport,
) -> Result<Option<Vec<u8>>> {
    let rows = read(
        source,
        report,
        "select min(rowid), max(rowid) from conversation_messages",
        &[],
    )
    .await?;
    let (Some(first), Some(last)) = (
        rows[0].try_get::<Option<i64>, _>(0)?,
        rows[0].try_get::<Option<i64>, _>(1)?,
    ) else {
        return Ok(None);
    };
    let step = usize::try_from(((last - first) / TRAINING_WINDOWS).max(1)).unwrap_or(1);
    let mut samples = Vec::new();
    for at in (first..=last).step_by(step) {
        let sql = format!(
            "select text, tool_input_summary, tool_output_summary, metadata from conversation_messages
            where rowid >= {at} order by rowid limit {TRAINING_WINDOW_ROWS}"
        );
        for row in read(source, report, &sql, &[]).await? {
            for index in 0..4 {
                if let Some(mut value) = row
                    .try_get::<Option<String>, _>(index)?
                    .map(String::into_bytes)
                {
                    value.truncate(TRAINING_SAMPLE_BYTES);
                    samples.push(value);
                }
            }
        }
    }
    samples.retain(|sample| sample.len() >= RAW_BELOW);
    Ok(train(&samples))
}

impl std::fmt::Display for ImportReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&serde_json::to_string_pretty(self).map_err(|_| std::fmt::Error)?)
    }
}
