//! Imports a TypeScript-era `history.db` into a fresh database in the
//! compressed layout (PLAN M8 step 4).
//!
//! The source is opened read-only and read in short statements. The target
//! is staged beside its final path, written in bounded transactions, its WAL
//! checkpointed whenever it grows, and free disk checked after every commit.
//! Every message is read back through `history_text` and compared with its
//! source bytes, every carried table is compared with what was read from the
//! source, and keyword search is compared with the source's. Only then is
//! the staged database linked into place, which fails rather than replace a
//! target that appeared meanwhile. A failed import deletes the staging, and
//! one a crash left behind is discarded when the next starts, so staging
//! always restarts from nothing.
//!
//! An exclusive lock on `<target>.import-lock` is held from before the
//! staging is touched until the target is published, and a source that is
//! the target, the staging or one of their sidecars is refused. Free disk is
//! checked before the staging is created and before every write
//! transaction, with room for the largest one, so the reserve is never
//! spent.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::{Connection, Row, Sqlite, SqliteConnection, TypeInfo, ValueRef};

use crate::codec::{RAW_BELOW, train};
use crate::parity::{SearchParity, check_search, check_search_redacted};
use crate::write::{NewConversation, NewMessage, write_conversation, write_message};
use crate::{Error, HEADER_DOCS, History, Options, Result};

/// Rows and payload bytes per target transaction.
const BATCH_ROWS: usize = 512;
const BATCH_BYTES: usize = 8 << 20;
/// Rows per source read.
const PAGE: i64 = 256;
/// The WAL is checkpointed once it passes this, and must never reach twice it.
const WAL_CHECKPOINT: u64 = 64 << 20;
/// Free disk a write transaction needs above the reserve: the most the WAL
/// may hold, and a batch with its indexes several times over.
const WRITE_HEADROOM: u64 = 2 * WAL_CHECKPOINT + 4 * BATCH_BYTES as u64;
/// Index documents per transaction, and the most payload they may expand to.
const FTS_WINDOW: i64 = 500;
const FTS_WINDOW_BYTES: f64 = BATCH_BYTES as f64;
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
    pub(crate) fn includes(self, conversation_id: &str) -> bool {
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
    pub search_seconds: f64,
    pub longest_source_read_ms: f64,
    pub peak_wal_bytes: u64,
    /// The most the staged database and its WAL took on disk together.
    pub peak_disk_bytes: u64,
    pub database_bytes: u64,
    /// A staging an earlier, interrupted import left behind was discarded.
    pub discarded_staging: bool,
    /// Conversations whose native or learned title changed during redaction.
    #[serde(skip_serializing_if = "is_zero")]
    pub titles_redacted: u64,
    pub search: SearchParity,
}

/// Imports `source` into a new database at `target`, which must not exist.
/// The database is built at `<target>.partial` and renamed to `target` once
/// verified. `min_free_bytes` is the disk reserve the import never eats into.
pub async fn import(
    source: &Path,
    target: &Path,
    selection: Selection,
    min_free_bytes: u64,
) -> Result<ImportReport> {
    import_with(source, target, selection, min_free_bytes, None, true).await
}

/// Imports a complete history database and masks native and learned
/// conversation titles before they are written or indexed. The caller holds
/// the source runtime lock and supplies `target` fresh inside its own owned
/// staging directory; a stale `<target>.partial` is left for that owner's
/// cleanup. The values are the readable, known secrets from the already-owned
/// app vault, supplied in process, never from argv, environment or a log.
pub async fn import_with_known_values(
    source: &Path,
    target: &Path,
    min_free_bytes: u64,
    known_values: &[String],
) -> Result<ImportReport> {
    import_with(
        source,
        target,
        Selection::All,
        min_free_bytes,
        Some(known_values),
        false,
    )
    .await
}

async fn import_with(
    source: &Path,
    target: &Path,
    selection: Selection,
    min_free_bytes: u64,
    known_values: Option<&[String]>,
    discard_stale: bool,
) -> Result<ImportReport> {
    let staging = sidecar(target, ".partial");
    let _lock = lock(target)?;
    refuse_aliases(source, target, &staging)?;
    refuse_existing(target)?;
    check_free(target, min_free_bytes)?;
    let discarded = if discard_stale {
        remove_database(&staging)?
    } else {
        refuse_existing(&staging)?;
        false
    };
    let outcome = run(source, &staging, selection, min_free_bytes, known_values).await;
    let outcome = match outcome {
        Ok(report) => publish(&staging, target).map(|()| report),
        Err(error) => Err(error),
    };
    match outcome {
        Ok(mut report) => {
            report.discarded_staging = discarded;
            Ok(report)
        }
        Err(error) => {
            let _ = remove_database(&staging);
            Err(error)
        }
    }
}

/// Holds `<target>.import-lock` exclusively until dropped, so two imports
/// never share a staging. The file is kept, as unlinking it would let
/// another import lock a different inode for the same target.
fn lock(target: &Path) -> Result<std::fs::File> {
    let path = sidecar(target, ".import-lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|error| {
            Error::Verification(format!("could not open {}: {error}", path.display()))
        })?;
    file.try_lock().map_err(|error| {
        Error::Verification(format!("another import holds {}: {error}", path.display()))
    })?;
    Ok(file)
}

/// Refuses a source that is the target, the staging or one of their
/// sidecars, which the import would delete or overwrite.
fn refuse_aliases(source: &Path, target: &Path, staging: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let source_meta = std::fs::metadata(source).map_err(|error| {
        Error::Verification(format!("could not read {}: {error}", source.display()))
    })?;
    for base in [target, staging] {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = sidecar(base, suffix);
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.dev() == source_meta.dev()
                && meta.ino() == source_meta.ino()
            {
                return Err(Error::Verification(format!(
                    "the source is {}, which the import writes",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Refuses a target that exists, or whose WAL, shared-memory or journal
/// file does: SQLite would replay a stale WAL over the imported database.
/// Each is named, so it can be recovered or moved deliberately.
fn refuse_existing(target: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = sidecar(target, suffix);
        if std::fs::symlink_metadata(&path).is_ok() {
            return Err(Error::Verification(format!(
                "{} already exists",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Fails unless the disk holds the reserve and room for a write
/// transaction.
fn check_free(path: &Path, min_free_bytes: u64) -> Result<()> {
    let free = free_bytes(path)?;
    let needed = min_free_bytes.saturating_add(WRITE_HEADROOM);
    if free < needed {
        return Err(Error::Verification(format!(
            "only {free} bytes of disk left, and the import needs {needed} free"
        )));
    }
    Ok(())
}

/// Deletes a database and its WAL and shared-memory files, saying whether
/// there was anything to delete.
fn remove_database(path: &Path) -> Result<bool> {
    let mut removed = false;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        match std::fs::remove_file(sidecar(path, suffix)) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Error::Verification(format!(
                    "could not remove the earlier staging: {error}"
                )));
            }
        }
    }
    Ok(removed)
}

/// Links the closed, checkpointed staging into place, durably. Linking
/// fails if the target exists, so a target created during the import is
/// never replaced.
fn publish(staging: &Path, target: &Path) -> Result<()> {
    let failed = |what: &str, error: std::io::Error| {
        Error::Verification(format!("could not {what} the staged database: {error}"))
    };
    for suffix in ["-wal", "-shm"] {
        let path = sidecar(staging, suffix);
        if let Ok(meta) = std::fs::metadata(&path) {
            if suffix == "-wal" && meta.len() > 0 {
                return Err(Error::Verification(
                    "the staged database's WAL was not checkpointed".to_owned(),
                ));
            }
            std::fs::remove_file(&path).map_err(|error| failed("tidy", error))?;
        }
    }
    std::fs::File::open(staging)
        .and_then(|file| file.sync_all())
        .map_err(|error| failed("sync", error))?;
    refuse_existing(target)?;
    std::fs::hard_link(staging, target).map_err(|error| failed("publish", error))?;
    std::fs::remove_file(staging).map_err(|error| failed("unlink", error))?;
    let directory = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::File::open(directory)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| failed("sync the directory of", error))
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
    known_values: Option<&[String]>,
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
    if let Some(values) = known_values {
        history.redactor.use_known_values(values);
    }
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
        digests: BTreeMap::new(),
        max_expansion: 1.0,
        redact_titles: known_values.is_some(),
    };

    let started = Instant::now();
    import.copy().await?;
    import.report.copy_seconds = started.elapsed().as_secs_f64();

    let started = Instant::now();
    import.build_index().await?;
    import.report.index_seconds = started.elapsed().as_secs_f64();

    let started = Instant::now();
    import.verify().await?;
    import.verify_digests().await?;
    import.report.verify_seconds = started.elapsed().as_secs_f64();

    let started = Instant::now();
    let parity = if import.report.titles_redacted > 0 {
        check_search_redacted(import.source, &history).await?
    } else {
        check_search(import.source, &history, selection).await?
    };
    import.report.search_seconds = started.elapsed().as_secs_f64();
    if !parity.mismatches.is_empty() {
        return Err(Error::Verification(format!(
            "search differs from the source in {} of {} queries: {}",
            parity.mismatches.len(),
            parity.queries,
            parity.mismatches[..parity.mismatches.len().min(5)].join("; ")
        )));
    }
    import.report.search = parity;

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
    /// What was read from the source for each carried table.
    digests: BTreeMap<&'static str, TableDigest>,
    /// The most any message's payload expanded from its stored bytes, which
    /// bounds what an index window decompresses to.
    max_expansion: f64,
    redact_titles: bool,
}

/// An order-independent digest of a table's rows: their count and the sum of
/// each row's hash over its columns by name, with each value's storage class.
#[derive(Debug, Default, PartialEq, Eq)]
struct TableDigest {
    columns: Vec<String>,
    rows: u64,
    sum: u128,
}

impl TableDigest {
    fn add(&mut self, columns: &[&str], cells: &[Cell]) {
        if self.columns.is_empty() {
            self.columns = columns.iter().map(|c| (*c).to_owned()).collect();
        }
        let mut fields: Vec<(&str, &Cell)> = columns.iter().copied().zip(cells).collect();
        fields.sort_by_key(|(name, _)| *name);
        let mut hash = Sha256::new();
        for (name, cell) in fields {
            hash.update(name.as_bytes());
            let (tag, bytes): (u8, std::borrow::Cow<'_, [u8]>) = match cell {
                Cell::Null => (0, (&[][..]).into()),
                Cell::Integer(value) => (1, value.to_le_bytes().to_vec().into()),
                Cell::Real(value) => (2, value.to_bits().to_le_bytes().to_vec().into()),
                Cell::Text(value) => (3, value.as_bytes().into()),
                Cell::Blob(value) => (4, value.as_slice().into()),
            };
            hash.update([0, tag]);
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
        let digest = hash.finalize();
        let mut low = [0u8; 16];
        low.copy_from_slice(&digest[..16]);
        self.rows += 1;
        self.sum = self.sum.wrapping_add(u128::from_le_bytes(low));
    }
}

/// Message columns stored compressed, read back through `history_text`.
const PAYLOADS: &[&str] = &[
    "text",
    "tool_input_summary",
    "tool_output_summary",
    "metadata",
];

/// A source value with its storage class, so it is written back unchanged.
#[derive(Debug, Clone, PartialEq)]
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
        check_free(self.path, self.min_free_bytes)?;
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
        let database = std::fs::metadata(self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        self.report.peak_disk_bytes = self.report.peak_disk_bytes.max(database + wal);
        if wal >= 2 * WAL_CHECKPOINT {
            return Err(Error::Verification(format!("the WAL reached {wal} bytes")));
        }
        if wal >= WAL_CHECKPOINT {
            let (busy, _, _): (i64, i64, i64) = sqlx::query_as("pragma wal_checkpoint(truncate)")
                .fetch_one(&mut *self.target)
                .await?;
            let left = std::fs::metadata(sidecar(self.path, "-wal"))
                .map(|meta| meta.len())
                .unwrap_or(0);
            if busy != 0 || left != 0 {
                return Err(Error::Verification(format!(
                    "the WAL checkpoint left {left} bytes"
                )));
            }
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

    /// Adds a source row, less any leading `rowid`, to its table's digest.
    fn digest(&mut self, table: &'static str, row: &SqliteRow) -> Result<()> {
        self.digest_with(table, row, &[])
    }

    /// Digests a source row after named columns have been transformed, so the
    /// pin compares the staged value with the value the transform will write.
    fn digest_with(
        &mut self,
        table: &'static str,
        row: &SqliteRow,
        overrides: &[(&str, Cell)],
    ) -> Result<()> {
        let columns: Vec<&str> = row
            .columns()
            .iter()
            .map(sqlx::Column::name)
            .filter(|c| *c != "rowid")
            .collect();
        let skip = row.len() - columns.len();
        let mut values: Vec<Cell> = cells(row)?.into_iter().skip(skip).collect();
        for (name, value) in overrides {
            if let Some(index) = columns.iter().position(|column| column == name) {
                values[index] = value.clone();
            }
        }
        self.digests
            .entry(table)
            .or_default()
            .add(&columns, &values);
        Ok(())
    }

    /// Reads every carried table back, column for column as the source had
    /// them and with payloads decompressed, and compares it with what was
    /// read from the source: IDs, text bytes, null versus empty, timestamps
    /// and vectors.
    async fn verify_digests(&mut self) -> Result<()> {
        let digests = std::mem::take(&mut self.digests);
        for (table, expected) in &digests {
            let select: Vec<String> = expected
                .columns
                .iter()
                .map(|column| {
                    if *table == "conversation_messages" && PAYLOADS.contains(&column.as_str()) {
                        format!("history_text({column}, dict_id) as {column}")
                    } else {
                        column.clone()
                    }
                })
                .collect();
            let columns: Vec<&str> = expected.columns.iter().map(String::as_str).collect();
            let mut actual = TableDigest::default();
            if *table == "history_embedding_vectors" {
                let mut after = (String::new(), String::new());
                loop {
                    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                        "select {} from {table} where (model_key, content_hash) > (?, ?)
                        order by model_key, content_hash limit {PAGE}",
                        select.join(", ")
                    )))
                    .bind(&after.0)
                    .bind(&after.1)
                    .fetch_all(&mut *self.target)
                    .await?;
                    let Some(last) = rows.last() else { break };
                    after = (last.try_get("model_key")?, last.try_get("content_hash")?);
                    for row in &rows {
                        actual.add(&columns, &cells(row)?);
                    }
                }
            } else {
                let mut after = i64::MIN;
                loop {
                    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                        "select rowid, {} from {table} where rowid > {after} order by rowid limit {PAGE}",
                        select.join(", ")
                    )))
                    .fetch_all(&mut *self.target)
                    .await?;
                    let Some(last) = rows.last() else { break };
                    after = last.try_get(0)?;
                    for row in &rows {
                        let values: Vec<Cell> = cells(row)?.into_iter().skip(1).collect();
                        actual.add(&columns, &values);
                    }
                }
            }
            actual.columns.clone_from(&expected.columns);
            if actual != *expected {
                return Err(Error::Verification(format!(
                    "{table}: {} rows read back differently from the {} read from the source",
                    actual.rows, expected.rows
                )));
            }
        }
        self.digests = digests;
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
            let mut values: Vec<Cell> = cells(row)?.into_iter().skip(skip).collect();
            // The TypeScript server is quit before the import, so a batch
            // still marked running was cut short.
            if table == "conversation_import_batches"
                && let Some(status) = columns.iter().position(|c| *c == "status")
                && values[status] == Cell::Text("running".to_owned())
            {
                values[status] = Cell::Text("interrupted".to_owned());
                self.report.interrupted_batches += 1;
            }
            self.digests
                .entry(table)
                .or_default()
                .add(&columns, &values);
            for cell in values {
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
            self.count(table, 1);
            self.maybe_commit().await?;
        }
        Ok(())
    }

    async fn copy_conversation(
        &mut self,
        row: &SqliteRow,
        vectors: &mut HashSet<(String, String)>,
    ) -> Result<()> {
        let id: String = row.try_get("id")?;
        let provider: String = row.try_get("provider")?;
        let raw_title: Option<String> = row.try_get("title")?;
        let raw_session_title: Option<String> = row.try_get("session_title")?;
        let (title, session_title) = if self.redact_titles {
            let title = self
                .history
                .redactor
                .stored_native_title(&provider, raw_title.as_deref());
            let session_title = self
                .history
                .redactor
                .stored_learned_title(raw_session_title.as_deref());
            if title != raw_title || session_title != raw_session_title {
                self.report.titles_redacted += 1;
            }
            (title, session_title)
        } else {
            (raw_title, raw_session_title)
        };
        let conversation = NewConversation {
            id: id.clone(),
            provider,
            provider_conversation_id: row.try_get("provider_conversation_id")?,
            project_id: row.try_get("project_id")?,
            session_id: row.try_get("session_id")?,
            process_id: row.try_get("process_id")?,
            worktree_id: row.try_get("worktree_id")?,
            source_file_id: row.try_get("source_file_id")?,
            title,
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
        sqlx::query("update conversations set session_title = ? where id = ?")
            .bind(&session_title)
            .bind(&id)
            .execute(&mut *self.target)
            .await?;
        self.count("conversations", 1);
        self.digest_with(
            "conversations",
            row,
            &[
                (
                    "title",
                    conversation.title.clone().map_or(Cell::Null, Cell::Text),
                ),
                (
                    "session_title",
                    session_title.clone().map_or(Cell::Null, Cell::Text),
                ),
            ],
        )?;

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
                self.digest("conversation_messages", &row)?;
                let message = message(&row)?;
                let encoded = self.history.writer.encode(&message)?;
                self.report.payload_bytes += payload_bytes(&message);
                self.report.stored_payload_bytes += encoded.stored_bytes();
                self.max_expansion = self
                    .max_expansion
                    .max(payload_bytes(&message) as f64 / encoded.stored_bytes().max(1) as f64);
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
                let end = if table == "conversation_messages" {
                    self.message_window(at, last).await?
                } else {
                    (at + FTS_WINDOW).min(last)
                };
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
            check_free(self.path, self.min_free_bytes)?;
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

    /// The last message document of the index window after `at`: at most
    /// [`FTS_WINDOW`] documents whose payloads, at the largest expansion
    /// seen, stay within [`FTS_WINDOW_BYTES`], and at least one.
    async fn message_window(&mut self, at: i64, last: i64) -> Result<i64> {
        let stored: Vec<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select doc_id, length(text) + coalesce(length(tool_input_summary), 0)
               + coalesce(length(tool_output_summary), 0) + length(metadata)
             from conversation_messages where doc_id > ? and doc_id <= ? order by doc_id limit {FTS_WINDOW}"
        )))
        .bind(at)
        .bind(last)
        .fetch_all(&mut *self.target)
        .await?;
        let mut end = (at + FTS_WINDOW).min(last);
        let mut bytes = 0.0;
        for (position, (doc_id, length)) in stored.iter().enumerate() {
            bytes += *length as f64 * self.max_expansion;
            if position > 0 && bytes > FTS_WINDOW_BYTES {
                return Ok(stored[position - 1].0);
            }
            end = *doc_id;
        }
        Ok(end)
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

fn is_zero(value: &u64) -> bool {
    *value == 0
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
