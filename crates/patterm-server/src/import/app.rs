//! `app.db` (IMPORT.md): every table is checked against the manifest
//! before anything is written, then carried tables are copied row for row
//! in bounded transactions, transforms applied to each row as it is read
//! (so plaintext secrets are sealed in memory and never reach the staging
//! database or its WAL), and every copied table is digested on both sides.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow, bail};
use patterm_history::staging::{Cell, TableDigest, cells};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteRow, SqliteSynchronous,
};
use sqlx::{self, Connection as _, Row as _};

use super::legacy;
use super::manifest::{self, Table, Transform};
use super::report::{Expectation, PeerSettlement, Report, Sealed, Seam, TableOutcome};
use crate::mcp::external::{credentials, servers};
use crate::push;
use crate::secrets::vault::Vault;

/// Rows and bytes per write transaction.
const BATCH_ROWS: usize = 512;
const BATCH_BYTES: usize = 8 << 20;
/// Rows per source read.
const PAGE: i64 = 256;
/// The staging WAL is checkpointed when it passes this.
const WAL_CHECKPOINT: u64 = 64 << 20;
/// Free disk a write transaction needs above the reserve.
pub const WRITE_HEADROOM: u64 = 2 * WAL_CHECKPOINT + 4 * BATCH_BYTES as u64;
/// Token fields whose values are searched for in the staged files.
const TOKEN_FIELDS: [&str; 5] = [
    "access_token",
    "refresh_token",
    "id_token",
    "client_secret",
    "code_verifier",
];
const PAIRED_HOSTS: &str = "paired_hosts";
const PAIRED_CREDENTIAL: &str = "credential";
/// PEER-V3: an outbound message whose first try never started.
const UPGRADED_BOUNCE: &str = "Patterm was upgraded before this message was sent.";

pub fn read_only(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new().filename(path).read_only(true)
}

/// A staged database that is ours. When it is fully checkpointed, open it
/// immutable so a read neither replays nor materialises SQLite sidecars.
pub fn read_only_staged(path: &Path) -> anyhow::Result<SqliteConnectOptions> {
    let mut options = read_only(path);
    if is_checkpointed(path)? {
        options = options.immutable(true);
    }
    Ok(options)
}

/// No non-empty WAL and no journal: the database file alone is current.
pub fn is_checkpointed(path: &Path) -> anyhow::Result<bool> {
    let wal = patterm_history::staging::sidecar(path, "-wal");
    let journal = patterm_history::staging::sidecar(path, "-journal");
    let wal_clear = match optional_metadata(&wal)? {
        None => true,
        Some(meta) => meta.is_file() && meta.len() == 0,
    };
    Ok(wal_clear && optional_metadata(&journal)?.is_none())
}

fn optional_metadata(path: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The staging writer: private, durable, foreign keys checked at the end.
fn writer(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(false)
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Dynamic SQL, audited: only table names from the manifest or the
/// schema and column names from `pragma table_xinfo` are spliced in, each
/// through [`quote`]; values are always bound.
fn sql(text: String) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(text)
}

/// A source table the importer copies, with the columns it carries.
struct Copy {
    table: String,
    transform: Option<Transform>,
    columns: Vec<String>,
    without_rowid: bool,
}

/// What [`preflight`] found.
pub struct Plan {
    copies: Vec<Copy>,
    seams: Vec<Seam>,
    outcomes: Vec<TableOutcome>,
}

impl Plan {
    pub fn seams(&self) -> &[Seam] {
        &self.seams
    }
}

#[derive(Debug)]
struct Column {
    name: String,
    default: Option<String>,
    hidden: i64,
}

async fn columns(connection: &mut SqliteConnection, table: &str) -> anyhow::Result<Vec<Column>> {
    let rows = sqlx::query(sql(format!("pragma table_xinfo({})", quote(table))))
        .fetch_all(connection)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Column {
                name: row.try_get("name")?,
                default: row.try_get("dflt_value")?,
                hidden: row.try_get("hidden")?,
            })
        })
        .collect()
}

async fn tables(connection: &mut SqliteConnection) -> anyhow::Result<BTreeMap<String, bool>> {
    // `wr`: WITHOUT ROWID. Virtual tables and their shadows are listed too.
    let rows = sqlx::query("select name, wr from pragma_table_list where schema = 'main'")
        .fetch_all(connection)
        .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("name")?,
                row.try_get::<i64, _>("wr")? == 1,
            ))
        })
        .filter(|entry: &anyhow::Result<(String, bool)>| {
            entry.as_ref().map_or(true, |(name, _)| {
                name != "sqlite_schema" && name != "sqlite_temp_schema"
            })
        })
        .collect()
}

async fn count(connection: &mut SqliteConnection, text: &str) -> anyhow::Result<u64> {
    let count: i64 = sqlx::query_scalar(sql(text.to_owned()))
        .fetch_one(connection)
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// The report expectation that proves the staged assistant_inbox
/// AUTOINCREMENT high-water reached at least the source's.
pub const ASSISTANT_INBOX_SEQUENCE_EXPECTATION: &str =
    "assistant_inbox sequence at or above the source high-water";

/// The source's assistant_inbox AUTOINCREMENT high-water. The table may be
/// empty; sqlite_sequence still carries a deleted high row. A source without
/// sqlite_sequence reports zero.
pub async fn assistant_inbox_sequence(source: &mut SqliteConnection) -> anyhow::Result<i64> {
    let sequence = sqlx::query_scalar::<_, i64>(
        "select seq from sqlite_sequence where name = 'assistant_inbox'",
    )
    .fetch_optional(&mut *source)
    .await;
    match sequence {
        Ok(seq) => Ok(seq.unwrap_or(0)),
        Err(error) if error.to_string().contains("no such table") => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// Hard Focus-source checks shared by fresh staging and authenticated reuse.
/// They run before any copy or publication and return sanitised, count-only
/// diagnostics.
pub async fn focus_problems(source: &mut SqliteConnection) -> anyhow::Result<Vec<String>> {
    let present = tables(source).await?;
    let mut problems = Vec::new();
    if present.contains_key("assistant_inbox") {
        let ambiguous = count(
            source,
            "select count(*) from assistant_inbox
             where digest_id is not null and delivered_at is null",
        )
        .await?;
        if ambiguous > 0 {
            problems.push(format!(
                "assistant_inbox has {ambiguous} in-flight claim(s) with a digest_id but no delivered_at; \
                 their delivery is ambiguous. Refusing to drop, requeue or map them: resolve the delivery \
                 while preserving the original source"
            ));
        }
    }
    if present.contains_key("integrated_held_prompts") {
        let focused = count(
            source,
            "select count(*) from integrated_held_prompts
             where json_valid(payload)
               and json_extract(payload, '$.focusDigestId') is not null",
        )
        .await?;
        if focused > 0 {
            problems.push(format!(
                "integrated_held_prompts has {focused} legacy Focus marker(s) carrying focusDigestId; \
                 their placeholder text cannot be drained as an ordinary prompt without losing its scope. \
                 Refusing to import them while preserving the original source"
            ));
        }
    }
    Ok(problems)
}

/// Checks every source table and column against the manifest and the Rust
/// schema, before anything is copied.
pub async fn preflight(
    source: &mut SqliteConnection,
    target: &mut SqliteConnection,
) -> anyhow::Result<Plan> {
    let source_tables = tables(source).await?;
    let target_tables = tables(target).await?;
    let mut problems = focus_problems(source).await?;
    let mut plan = Plan {
        copies: Vec::new(),
        seams: Vec::new(),
        outcomes: Vec::new(),
    };
    let mut unknown = Vec::new();
    for (table, &without_rowid) in &source_tables {
        let Some(disposition) = manifest::table(table) else {
            unknown.push(table.clone());
            continue;
        };
        let rows = count(source, &format!("select count(*) from {}", quote(table))).await?;
        let mut outcome = TableOutcome {
            table: table.clone(),
            disposition: format!("{disposition:?}"),
            source_rows: rows,
            target_rows: 0,
            verified: String::new(),
        };
        match disposition {
            Table::Rebuild => outcome.verified = "rebuilt".into(),
            Table::DropIfEmpty => {
                if rows > 0 {
                    problems.push(format!(
                        "{table} has {rows} rows, but it's a legacy table the Rust server \
                         replaced; archive or merge them first"
                    ));
                }
                outcome.verified = "empty".into();
            }
            Table::Seam(owner) => {
                if target_tables.contains_key(table) {
                    problems.push(format!(
                        "{table} is now in the Rust schema; give it a disposition in the \
                         import manifest"
                    ));
                }
                if rows > 0 {
                    plan.seams.push(Seam {
                        what: table.clone(),
                        owner: owner.into(),
                        count: rows,
                    });
                }
                outcome.verified = "seam".into();
            }
            Table::Carry | Table::Transform(_) => {
                if !target_tables.contains_key(table) {
                    problems.push(format!("{table} is missing from the Rust schema"));
                    continue;
                }
                let target_columns = columns(target, table).await?;
                let writable: Vec<&str> = target_columns
                    .iter()
                    .filter(|column| column.hidden == 0)
                    .map(|column| column.name.as_str())
                    .collect();
                let mut carried = Vec::new();
                for column in columns(source, table).await? {
                    if column.hidden != 0 || manifest::dropped_column(table, &column.name) {
                        continue;
                    }
                    if writable.contains(&column.name.as_str()) {
                        if let Some(owner) = manifest::seam_column(table, &column.name) {
                            problems.push(format!(
                                "{table}.{} is a seam for {owner}, but the Rust schema now has it; give it a disposition",
                                column.name
                            ));
                        }
                        carried.push(column.name);
                        continue;
                    }
                    let Some(owner) = manifest::seam_column(table, &column.name) else {
                        problems.push(format!(
                            "{table}.{} isn't in the Rust schema or the import manifest",
                            column.name
                        ));
                        continue;
                    };
                    let name = quote(&column.name);
                    let empty = match &column.default {
                        Some(default) => format!("{name} is null or {name} is ({default})"),
                        None => format!("{name} is null"),
                    };
                    let values = count(
                        source,
                        &format!("select count(*) from {} where not ({empty})", quote(table)),
                    )
                    .await?;
                    if values > 0 {
                        plan.seams.push(Seam {
                            what: format!("{table}.{}", column.name),
                            owner: owner.into(),
                            count: values,
                        });
                    }
                }
                plan.copies.push(Copy {
                    table: table.clone(),
                    transform: match disposition {
                        Table::Transform(transform) => Some(transform),
                        _ => None,
                    },
                    columns: carried,
                    without_rowid,
                });
                outcome.verified = "digest".into();
            }
        }
        plan.outcomes.push(outcome);
    }
    if !unknown.is_empty() {
        problems.push(format!(
            "tables the import manifest doesn't know: {}",
            unknown.join(", ")
        ));
    }
    for (table, _) in manifest::TABLES {
        if !source_tables.contains_key(*table) && !table.starts_with("sqlite_") {
            problems.push(format!("the source has no {table} table"));
        }
    }
    if !problems.is_empty() {
        bail!(
            "the source doesn't match the import manifest:\n- {}",
            problems.join("\n- ")
        );
    }
    Ok(plan)
}

/// One sealed value, kept to check that it opens to its source bytes.
struct SealedValue {
    table: &'static str,
    id: String,
    column: &'static str,
    plaintext: String,
}

pub struct Import<'a> {
    pub source: &'a mut SqliteConnection,
    pub staging: PathBuf,
    pub vault: &'a Vault,
    pub now: String,
    pub reserve: u64,
    pub report: &'a mut Report,
    target: Option<SqliteConnection>,
    digests: BTreeMap<String, TableDigest>,
    sealed: Vec<SealedValue>,
    /// Plaintext the staged files must not contain.
    secrets: Vec<Vec<u8>>,
    /// Argv a supervised TypeScript host packed, by process ID, for the
    /// sessions' runtime state. Never logged.
    packed_argv: HashMap<String, Vec<String>>,
    /// `held_` prompts with a submission: a send may have started.
    held_submitted: HashSet<(String, String)>,
}

impl<'a> Import<'a> {
    pub fn new(
        source: &'a mut SqliteConnection,
        staging: PathBuf,
        vault: &'a Vault,
        now: String,
        reserve: u64,
        report: &'a mut Report,
    ) -> Self {
        Self {
            source,
            staging,
            vault,
            now,
            reserve,
            report,
            target: None,
            digests: BTreeMap::new(),
            sealed: Vec::new(),
            secrets: Vec::new(),
            packed_argv: HashMap::new(),
            held_submitted: HashSet::new(),
        }
    }

    fn database(&self) -> PathBuf {
        self.staging.join("app.db")
    }

    /// Fails before publishing if the staged key does not open the carried
    /// TypeScript ciphertext. No values or IDs are included in the error.
    pub async fn authenticate_carried(&self) -> anyhow::Result<()> {
        let mut target = SqliteConnection::connect_with(&read_only(&self.database())).await?;
        let carried: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "select id, ciphertext from session_secrets where ciphertext is not null",
        )
        .fetch_all(&mut target)
        .await?;
        authenticate_carried_values(self.vault, &carried)
    }

    async fn target(&mut self) -> anyhow::Result<&mut SqliteConnection> {
        if self.target.is_none() {
            self.target = Some(SqliteConnection::connect_with(&writer(&self.database())).await?);
        }
        self.target
            .as_mut()
            .ok_or_else(|| anyhow!("the staging database isn't open"))
    }

    /// Checks the manifest against both schemas.
    pub async fn preflight(&mut self) -> anyhow::Result<Plan> {
        let mut target = SqliteConnection::connect_with(&read_only(&self.database())).await?;
        let plan = preflight(self.source, &mut target).await;
        target.close().await?;
        plan
    }

    /// Copies every carried and transformed table, then closes the staging
    /// writer with its WAL checkpointed away.
    pub async fn copy(&mut self, plan: &Plan) -> anyhow::Result<()> {
        self.report.source_migrations =
            sqlx::query_scalar("select migration from migrations order by id")
                .fetch_all(&mut *self.source)
                .await
                .context("reading the source migration ledger")?;
        for copy in &plan.copies {
            self.expect(copy).await?;
            self.copy_table(copy)
                .await
                .with_context(|| format!("copying {}", copy.table))?;
        }
        self.restore_assistant_inbox_sequence().await?;
        self.restore_context_revisions().await?;
        self.count_kept().await?;
        self.checkpoint(true).await?;
        if let Some(target) = self.target.take() {
            target.close().await?;
        }
        Ok(())
    }

    /// Seals the TypeScript `discord-tokens.json` into `bot_discord_tokens`,
    /// with the same vault format the running server writes. The file is
    /// never copied, and every value joins the plaintext scan.
    pub async fn seal_discord_tokens(&mut self, source: &Path) -> anyhow::Result<()> {
        let tokens = crate::bots::discord::tokens::read_file(source)?;
        if tokens.is_empty() {
            return Ok(());
        }
        self.report.expected_vs_actual.push(Expectation {
            what: "discord bot tokens sealed".into(),
            expected: tokens.len() as u64,
            actual: 0,
        });
        let mut rows = Vec::with_capacity(tokens.len());
        for (bot_id, token) in tokens {
            let sealed = crate::bots::discord::tokens::seal(self.vault, &bot_id, &token)
                .map_err(|error| anyhow!("sealing a Discord token for {bot_id}: {error}"))?;
            self.remember(
                crate::bots::discord::tokens::TABLE,
                &bot_id,
                crate::bots::discord::tokens::COLUMN,
                token,
            );
            rows.push((bot_id, sealed));
        }
        let sealed_count = rows.len() as u64;
        let now = self.now.clone();
        let target = self.target().await?;
        let mut tx = target.begin().await?;
        for (bot_id, sealed) in rows {
            sqlx::query(
                "insert into bot_discord_tokens (bot_id, token, updated_at) values (?, ?, ?)
                 on conflict(bot_id) do update set token = excluded.token, updated_at = excluded.updated_at",
            )
            .bind(bot_id)
            .bind(sealed)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.checkpoint(true).await?;
        if let Some(target) = self.target.take() {
            target.close().await?;
        }
        for _ in 0..sealed_count {
            self.actual("discord bot tokens sealed");
        }
        Ok(())
    }

    /// Counts in the source what each transform will change, before it
    /// runs, and loads what the transform needs from other tables.
    async fn expect(&mut self, copy: &Copy) -> anyhow::Result<()> {
        let held = "message_id like 'held\\_%' escape '\\'";
        let submitted = "exists (select 1 from integrated_submissions s
             where s.process_id = integrated_held_prompts.process_id
               and s.message_id = integrated_held_prompts.message_id)";
        let checks: Vec<(&str, String)> = match copy.transform {
            Some(Transform::ExitProcesses) => vec![
                (
                    "running processes marked exited",
                    "select count(*) from processes where status = 'running'".into(),
                ),
                (
                    "agent argv bookkeeping removed",
                    format!(
                        "select count(*) from processes where {}",
                        legacy::PACKED_ARGV
                    ),
                ),
            ],
            Some(Transform::CloseSessions) => {
                let rows: Vec<(String, String)> = sqlx::query_as(sql(format!(
                    "select id, argv from processes where {}",
                    legacy::PACKED_ARGV
                )))
                .fetch_all(&mut *self.source)
                .await?;
                self.packed_argv = rows
                    .into_iter()
                    .map(|(id, argv)| (id, legacy::argv(&argv)))
                    .collect();
                vec![
                    (
                        "open sessions closed",
                        "select count(*) from sessions where exited_at is null".into(),
                    ),
                    (
                        "session runtime states recovered from argv",
                        format!(
                            "select count(*) from sessions where runtime_state is null
                               and process_id in (select id from processes where {})",
                            legacy::PACKED_ARGV
                        ),
                    ),
                ]
            }
            Some(Transform::SettleHeldPrompts) => {
                self.held_submitted = sqlx::query_as::<_, (String, String)>(sql(format!(
                    "select process_id, message_id from integrated_held_prompts
                      where {held} and {submitted}"
                )))
                .fetch_all(&mut *self.source)
                .await?
                .into_iter()
                .collect();
                vec![
                    (
                        "unsent held prompts given a native UUID",
                        format!(
                            "select count(*) from integrated_held_prompts
                              where {held} and state = 'held' and not {submitted}"
                        ),
                    ),
                    (
                        "ambiguous held prompts kept unconfirmed",
                        format!(
                            "select count(*) from integrated_held_prompts
                              where {held} and (state != 'held' or {submitted})"
                        ),
                    ),
                ]
            }
            Some(Transform::SettlePeerMessages) => vec![
                (
                    "queued peer messages settled",
                    "select count(*) from peer_messages where status = 'queued'".into(),
                ),
                (
                    "outbound peer messages bounced before sending",
                    "select count(*) from peer_messages
                      where direction = 'out' and status = 'queued' and attempts = 0"
                        .into(),
                ),
                (
                    "outbound peer messages settled uncertain",
                    "select count(*) from peer_messages
                      where direction = 'out' and status = 'queued' and attempts > 0"
                        .into(),
                ),
                (
                    "inbound peer messages settled uncertain",
                    "select count(*) from peer_messages
                      where direction = 'in' and status = 'queued'"
                        .into(),
                ),
            ],
            _ => Vec::new(),
        };
        for (what, query) in checks {
            let expected = count(self.source, &query).await?;
            self.report.expected_vs_actual.push(Expectation {
                what: what.into(),
                expected,
                actual: 0,
            });
        }
        Ok(())
    }

    /// Rows carried as they are whose state matters at cutover, counted
    /// in the source and again in the staging.
    async fn count_kept(&mut self) -> anyhow::Result<()> {
        const KEPT: [(&str, &str); 2] = [
            (
                "uncertain submissions kept uncertain",
                "select count(*) from integrated_submissions where state = 'uncertain'",
            ),
            (
                "OpenCode prompts kept pending or uncertain",
                "select count(*) from opencode_pending_prompts where state in ('pending', 'uncertain')",
            ),
        ];
        for (what, query) in KEPT {
            let expected = count(self.source, query).await?;
            let actual = count(self.target().await?, query).await?;
            self.report.expected_vs_actual.push(Expectation {
                what: what.into(),
                expected,
                actual,
            });
        }
        Ok(())
    }

    fn actual(&mut self, what: &str) {
        if let Some(entry) = self
            .report
            .expected_vs_actual
            .iter_mut()
            .find(|entry| entry.what == what)
        {
            entry.actual += 1;
        }
    }

    async fn copy_table(&mut self, copy: &Copy) -> anyhow::Result<()> {
        let list = copy
            .columns
            .iter()
            .map(|c| quote(c))
            .collect::<Vec<_>>()
            .join(", ");
        let insert = format!(
            "insert into {} ({list}) values ({})",
            quote(&copy.table),
            vec!["?"; copy.columns.len()].join(", ")
        );
        let names: Vec<&str> = copy.columns.iter().map(String::as_str).collect();
        let mut digest = TableDigest::default();
        let mut after: i64 = i64::MIN;
        loop {
            let rows: Vec<SqliteRow> = if copy.without_rowid {
                if after != i64::MIN {
                    break;
                }
                after = i64::MAX;
                sqlx::query(sql(format!("select {list} from {}", quote(&copy.table))))
                    .fetch_all(&mut *self.source)
                    .await?
            } else {
                sqlx::query(sql(format!(
                    "select rowid, {list} from {} where rowid > ? order by rowid limit {PAGE}",
                    quote(&copy.table)
                )))
                .bind(after)
                .fetch_all(&mut *self.source)
                .await?
            };
            if rows.is_empty() {
                break;
            }
            let mut batch = Vec::with_capacity(rows.len());
            for row in &rows {
                let mut values = cells(row)?;
                if !copy.without_rowid {
                    let Cell::Integer(rowid) = values.remove(0) else {
                        bail!("a row has no integer rowid");
                    };
                    after = rowid;
                }
                self.transform(copy, &names, &mut values)?;
                if !derived(&copy.table, &names, &values) {
                    digest.add(&names, &values);
                }
                batch.push(values);
            }
            self.write(&insert, batch).await?;
            if (rows.len() as i64) < PAGE && !copy.without_rowid {
                break;
            }
        }
        self.digests.insert(copy.table.clone(), digest);
        Ok(())
    }

    /// Writes rows in transactions of at most [`BATCH_ROWS`] rows or
    /// [`BATCH_BYTES`], checking the disk reserve before each.
    async fn write(&mut self, insert: &str, rows: Vec<Vec<Cell>>) -> anyhow::Result<()> {
        let mut rows = rows.into_iter().peekable();
        while rows.peek().is_some() {
            patterm_history::staging::check_free(&self.database(), self.reserve, WRITE_HEADROOM)?;
            let target = self.target().await?;
            let mut tx = target.begin().await?;
            let (mut count, mut bytes) = (0, 0);
            while count < BATCH_ROWS && bytes < BATCH_BYTES {
                let Some(row) = rows.next() else { break };
                bytes += row.iter().map(cell_bytes).sum::<usize>();
                let mut query = sqlx::query(sql(insert.to_owned()));
                for cell in row {
                    query = match cell {
                        Cell::Null => query.bind(None::<String>),
                        Cell::Integer(value) => query.bind(value),
                        Cell::Real(value) => query.bind(value),
                        Cell::Text(value) => query.bind(value),
                        Cell::Blob(value) => query.bind(value),
                    };
                }
                query.execute(&mut *tx).await?;
                count += 1;
            }
            tx.commit().await?;
            self.checkpoint(false).await?;
        }
        Ok(())
    }

    /// Records the staging's size and WAL, checkpointing a WAL past
    /// [`WAL_CHECKPOINT`] (or any, when `always`).
    async fn checkpoint(&mut self, always: bool) -> anyhow::Result<()> {
        let database = self.database();
        let wal = std::fs::metadata(patterm_history::staging::sidecar(&database, "-wal"))
            .map_or(0, |meta| meta.len());
        let main = std::fs::metadata(&database).map_or(0, |meta| meta.len());
        self.report.app_peak_wal_bytes = self.report.app_peak_wal_bytes.max(wal);
        self.report.app_peak_staging_bytes = self.report.app_peak_staging_bytes.max(main + wal);
        if always || wal > WAL_CHECKPOINT {
            let target = self.target().await?;
            sqlx::query("pragma wal_checkpoint(TRUNCATE)")
                .execute(target)
                .await?;
        }
        Ok(())
    }

    /// The staging schema is rebuilt, so `sqlite_sequence` starts from the
    /// migration's inserts. Carry the source's assistant_inbox high-water
    /// explicitly: an empty table or deleted high rows still reserves their
    /// old AUTOINCREMENT identities.
    async fn restore_assistant_inbox_sequence(&mut self) -> anyhow::Result<()> {
        let source = assistant_inbox_sequence(&mut *self.source).await?;
        patterm_history::staging::check_free(&self.database(), self.reserve, WRITE_HEADROOM)?;
        let target = self.target().await?;
        let mut tx = target.begin().await?;
        let existing: Option<i64> =
            sqlx::query_scalar("select seq from sqlite_sequence where name = 'assistant_inbox'")
                .fetch_optional(&mut *tx)
                .await?;
        let desired = source.max(existing.unwrap_or(0));
        if desired > 0 {
            let updated =
                sqlx::query("update sqlite_sequence set seq = ? where name = 'assistant_inbox'")
                    .bind(desired)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            if updated == 0 {
                sqlx::query(
                    "insert into sqlite_sequence (name, seq) values ('assistant_inbox', ?)",
                )
                .bind(desired)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        let target = self.target().await?;
        let actual: Option<i64> =
            sqlx::query_scalar("select seq from sqlite_sequence where name = 'assistant_inbox'")
                .fetch_optional(&mut *target)
                .await?;
        let actual = actual.unwrap_or(0);
        let expected = u64::try_from(source.max(0)).unwrap_or(0);
        let actual = u64::try_from(actual.max(0)).unwrap_or(0);
        self.report.expected_vs_actual.push(Expectation {
            what: ASSISTANT_INBOX_SEQUENCE_EXPECTATION.into(),
            expected,
            actual: actual.min(expected),
        });
        Ok(())
    }

    /// Child tables' triggers bumped `context_revision` as they were
    /// copied; projects get their source counters back.
    async fn restore_context_revisions(&mut self) -> anyhow::Result<()> {
        let revisions: Vec<(String, i64)> =
            sqlx::query_as("select id, context_revision from projects")
                .fetch_all(&mut *self.source)
                .await?;
        let target = self.target().await?;
        let mut tx = target.begin().await?;
        for (id, revision) in revisions {
            sqlx::query("update projects set context_revision = ? where id = ?")
                .bind(revision)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    fn transform(
        &mut self,
        copy: &Copy,
        names: &[&str],
        values: &mut [Cell],
    ) -> anyhow::Result<()> {
        let index = |name: &str| names.iter().position(|column| *column == name);
        let text = |values: &[Cell], name: &str| match index(name).map(|i| &values[i]) {
            Some(Cell::Text(value)) => Some(value.clone()),
            _ => None,
        };
        match copy.transform {
            None => {}
            Some(Transform::ExitProcesses) => {
                if text(values, "status").as_deref() == Some("running") {
                    let now = Cell::Text(self.now.clone());
                    set(values, index("status"), Cell::Text("exited".into()));
                    if matches!(index("exited_at").map(|i| &values[i]), Some(Cell::Null)) {
                        set(values, index("exited_at"), now.clone());
                    }
                    set(values, index("pty_process_id"), Cell::Null);
                    set(values, index("updated_at"), now);
                    self.actual("running processes marked exited");
                }
                if let Some(raw) = text(values, "argv") {
                    let argv = legacy::argv(&raw);
                    if legacy::packed(&argv) {
                        set(values, index("argv"), Cell::Text(legacy::strip(&argv)));
                        self.actual("agent argv bookkeeping removed");
                    }
                }
            }
            Some(Transform::CloseSessions) => {
                if matches!(index("exited_at").map(|i| &values[i]), Some(Cell::Null)) {
                    set(values, index("exited_at"), Cell::Text(self.now.clone()));
                    self.actual("open sessions closed");
                }
                let stored = text(values, "runtime_state");
                let argv = text(values, "process_id")
                    .and_then(|id| self.packed_argv.get(&id).cloned())
                    .unwrap_or_default();
                if stored.is_some() || !argv.is_empty() {
                    let (model, reasoning, tier) = (
                        text(values, "model"),
                        text(values, "reasoning"),
                        text(values, "service_tier"),
                    );
                    let state = legacy::runtime_state(
                        stored.as_deref(),
                        &argv,
                        &legacy::CodexColumns {
                            model: model.as_deref(),
                            reasoning: reasoning.as_deref(),
                            service_tier: tier.as_deref(),
                        },
                    );
                    if stored.is_none() && state.is_some() {
                        self.actual("session runtime states recovered from argv");
                    }
                    set(
                        values,
                        index("runtime_state"),
                        state.map_or(Cell::Null, Cell::Text),
                    );
                }
            }
            Some(Transform::SealPairCredential) => {
                let host = text(values, "host_id")
                    .ok_or_else(|| anyhow!("a paired host has no host ID"))?;
                let credential = match index(PAIRED_CREDENTIAL).map(|i| &values[i]) {
                    Some(Cell::Text(value)) => value.clone(),
                    _ => bail!("paired_hosts.credential isn't text for {host}"),
                };
                let sealed = self
                    .vault
                    .seal_field(PAIRED_HOSTS, &host, PAIRED_CREDENTIAL, &credential)
                    .map_err(|error| anyhow!("sealing paired host credential: {error}"))?;
                self.remember(PAIRED_HOSTS, &host, PAIRED_CREDENTIAL, credential);
                set(values, index(PAIRED_CREDENTIAL), Cell::Blob(sealed));
            }
            Some(Transform::SettlePeerMessages) => {
                if text(values, "status").as_deref() == Some("queued") {
                    let id = text(values, "id")
                        .ok_or_else(|| anyhow!("a queued peer message has no ID"))?;
                    let direction = text(values, "direction")
                        .ok_or_else(|| anyhow!("peer message {id} has no direction"))?;
                    let attempts = match index("attempts").map(|i| &values[i]) {
                        Some(Cell::Integer(attempts)) if *attempts >= 0 => *attempts,
                        Some(Cell::Integer(_)) => {
                            bail!("peer message {id} has a negative attempts count")
                        }
                        Some(_) => bail!("peer message {id} has a non-integer attempts count"),
                        None => bail!("peer message {id} has no attempts count"),
                    };
                    let status = match direction.as_str() {
                        "out" if attempts == 0 => {
                            set(values, index("error"), Cell::Text(UPGRADED_BOUNCE.into()));
                            self.actual("outbound peer messages bounced before sending");
                            "bounced"
                        }
                        "out" => {
                            self.actual("outbound peer messages settled uncertain");
                            "uncertain"
                        }
                        "in" => {
                            self.actual("inbound peer messages settled uncertain");
                            "uncertain"
                        }
                        _ => bail!("peer message {id} has direction {direction}"),
                    };
                    set(values, index("status"), Cell::Text(status.into()));
                    self.actual("queued peer messages settled");
                    self.report.peer_settlements.push(PeerSettlement {
                        id,
                        direction,
                        attempts,
                        status: status.into(),
                    });
                }
            }
            Some(Transform::SettleHeldPrompts) => {
                let process = text(values, "process_id").unwrap_or_default();
                let message = text(values, "message_id").unwrap_or_default();
                if legacy::held_fallback(&message) {
                    let submitted = self
                        .held_submitted
                        .contains(&(process.clone(), message.clone()));
                    if text(values, "state").as_deref() == Some("held") && !submitted {
                        let native = legacy::native_message_id(&process, &message);
                        if let Some(payload) = text(values, "payload").and_then(|payload| {
                            legacy::rename_in_payload(&payload, &message, &native)
                        }) {
                            set(values, index("payload"), Cell::Text(payload));
                        }
                        set(values, index("message_id"), Cell::Text(native));
                        self.actual("unsent held prompts given a native UUID");
                    } else {
                        set(values, index("state"), Cell::Text("unconfirmed".into()));
                        self.actual("ambiguous held prompts kept unconfirmed");
                    }
                }
            }
            Some(Transform::SealMcpServers) => {
                let id = text(values, "id").ok_or_else(|| anyhow!("an MCP server has no ID"))?;
                for column in servers::SEALED {
                    let Some(i) = index(column) else { continue };
                    values[i] = match std::mem::replace(&mut values[i], Cell::Null) {
                        Cell::Null => Cell::Null,
                        Cell::Text(value) => {
                            let sealed =
                                servers::seal(self.vault, &id, column, Some(value.as_str()))
                                    .map_err(|error| anyhow!("sealing {column}: {error}"))?;
                            match sealed {
                                None => Cell::Null,
                                Some(sealed) => {
                                    self.remember(servers::TABLE, &id, column, value);
                                    Cell::Blob(sealed)
                                }
                            }
                        }
                        _ => bail!("mcp_servers.{column} isn't text for {id}"),
                    };
                }
            }
            Some(Transform::SealMcpCredentials) => {
                let id = text(values, "server_id")
                    .ok_or_else(|| anyhow!("MCP credentials have no server ID"))?;
                for column in credentials::SEALED {
                    let Some(i) = index(column) else { continue };
                    values[i] = match std::mem::replace(&mut values[i], Cell::Null) {
                        Cell::Null => Cell::Null,
                        Cell::Text(value) => {
                            let sealed = self
                                .vault
                                .seal_field(credentials::TABLE, &id, column, &value)
                                .map_err(|error| anyhow!("sealing {column}: {error}"))?;
                            self.remember(credentials::TABLE, &id, column, value);
                            Cell::Blob(sealed)
                        }
                        _ => bail!("mcp_server_credentials.{column} isn't text for {id}"),
                    };
                }
            }
            Some(Transform::SealPushAuth) => {
                let id =
                    text(values, "id").ok_or_else(|| anyhow!("a push subscription has no ID"))?;
                let auth = match index("auth").map(|i| &values[i]) {
                    Some(Cell::Text(value)) => value.clone(),
                    _ => bail!("push_subscriptions.auth isn't text for {id}"),
                };
                let sealed = self
                    .vault
                    .seal_field(push::TABLE, &id, push::SEALED_COLUMN, &auth)
                    .map_err(|error| anyhow!("sealing push auth: {error}"))?;
                self.remember(push::TABLE, &id, push::SEALED_COLUMN, auth);
                set(values, index("auth"), Cell::Blob(sealed));
            }
        }
        Ok(())
    }

    /// Keeps a sealed value to check it opens, and the plaintext the staged
    /// files must not contain: the whole value, and any token in it.
    fn remember(&mut self, table: &'static str, id: &str, column: &'static str, plaintext: String) {
        if plaintext.len() >= 8 {
            self.secrets.push(plaintext.clone().into_bytes());
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&plaintext) {
            collect_tokens(&value, &mut self.secrets);
        }
        self.sealed.push(SealedValue {
            table,
            id: id.to_owned(),
            column,
            plaintext,
        });
    }

    /// Checks the closed staging against what was copied: digests and
    /// counts, sealed values, SQLite's own checks, and that no plaintext
    /// secret reached the database file or its WAL.
    pub async fn verify(&mut self, mut plan: Plan) -> anyhow::Result<()> {
        let mut target = SqliteConnection::connect_with(&read_only(&self.database())).await?;
        let mut failures = Vec::new();
        for copy in &plan.copies {
            let list = copy
                .columns
                .iter()
                .map(|c| quote(c))
                .collect::<Vec<_>>()
                .join(", ");
            let names: Vec<&str> = copy.columns.iter().map(String::as_str).collect();
            let rows = sqlx::query(sql(format!("select {list} from {}", quote(&copy.table))))
                .fetch_all(&mut target)
                .await?;
            let mut digest = TableDigest::default();
            for row in &rows {
                let values = cells(row)?;
                if !derived(&copy.table, &names, &values) {
                    digest.add(&names, &values);
                }
            }
            let expected = self.digests.get(&copy.table).cloned().unwrap_or_default();
            if digest.rows != expected.rows || digest.sum != expected.sum {
                failures.push(format!(
                    "{}: {} rows staged, {} copied, or their values differ",
                    copy.table, digest.rows, expected.rows
                ));
            }
            if let Some(outcome) = plan
                .outcomes
                .iter_mut()
                .find(|outcome| outcome.table == copy.table)
            {
                outcome.target_rows = rows.len() as u64;
            }
        }
        let mut opened: BTreeMap<(&str, &str), u64> = BTreeMap::new();
        for value in &self.sealed {
            let key = if value.table == credentials::TABLE {
                "server_id"
            } else if value.table == PAIRED_HOSTS {
                "host_id"
            } else if value.table == crate::bots::discord::tokens::TABLE {
                "bot_id"
            } else {
                "id"
            };
            let blob: Option<Vec<u8>> = sqlx::query_scalar(sql(format!(
                "select {} from {} where {key} = ?",
                quote(value.column),
                quote(value.table)
            )))
            .bind(&value.id)
            .fetch_optional(&mut target)
            .await?
            .flatten();
            let matches = blob
                .and_then(|blob| {
                    self.vault
                        .open_field(value.table, &value.id, value.column, &blob)
                        .ok()
                })
                .is_some_and(|text| text == value.plaintext);
            if matches {
                *opened.entry((value.table, value.column)).or_default() += 1;
            } else {
                failures.push(format!(
                    "{}.{} for {} doesn't open to its source value",
                    value.table, value.column, value.id
                ));
            }
        }
        // Carried as TypeScript sealed them: they open with the copied key
        // for their bare record IDs.
        let carried: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "select id, ciphertext from session_secrets where ciphertext is not null",
        )
        .fetch_all(&mut target)
        .await?;
        for (id, ciphertext) in &carried {
            if self.vault.open(id, ciphertext).is_ok() {
                *opened.entry(("session_secrets", "ciphertext")).or_default() += 1;
            } else {
                failures.push(format!("session_secrets.ciphertext for {id} doesn't open"));
            }
        }
        self.report.sealed = opened
            .into_iter()
            .map(|((table, column), values)| Sealed {
                table: table.into(),
                column: column.into(),
                values,
            })
            .collect();
        let integrity: String = sqlx::query_scalar("pragma integrity_check")
            .fetch_one(&mut target)
            .await?;
        self.report.checks.integrity = integrity == "ok";
        if !self.report.checks.integrity {
            failures.push("integrity_check failed".into());
        }
        let violations = sqlx::query("pragma foreign_key_check")
            .fetch_all(&mut target)
            .await?;
        self.report.checks.foreign_keys = violations.is_empty();
        if !violations.is_empty() {
            failures.push(format!("{} foreign key violations", violations.len()));
        }
        let queued: i64 =
            sqlx::query_scalar("select count(*) from peer_messages where status = 'queued'")
                .fetch_one(&mut target)
                .await?;
        if queued != 0 {
            failures.push(format!("{queued} peer messages are still queued"));
        }
        target.close().await?;
        // FTS's integrity check writes nothing, but needs a writable handle.
        let mut writer = SqliteConnection::connect_with(&writer(&self.database())).await?;
        let search = sqlx::query(
            "insert into app_artifacts_fts(app_artifacts_fts) values ('integrity-check')",
        )
        .execute(&mut writer)
        .await;
        self.report.checks.search_index = search.is_ok();
        if search.is_err() {
            failures.push("the app search index failed its integrity check".into());
        }
        self.report.checks.search_artifacts =
            count(&mut writer, "select count(*) from app_artifacts_fts_rows").await?;
        writer.close().await?;
        self.scan_for_plaintext(&mut failures)?;
        for entry in &self.report.expected_vs_actual {
            if entry.expected != entry.actual {
                failures.push(format!(
                    "{}: expected {}, got {}",
                    entry.what, entry.expected, entry.actual
                ));
            }
        }
        self.report.tables = std::mem::take(&mut plan.outcomes);
        if !failures.is_empty() {
            bail!(
                "the staged app.db failed verification:\n- {}",
                failures.join("\n- ")
            );
        }
        Ok(())
    }

    fn scan_for_plaintext(&mut self, failures: &mut Vec<String>) -> anyhow::Result<()> {
        let database = self.database();
        let mut found = false;
        for suffix in ["", "-wal"] {
            let path = patterm_history::staging::sidecar(&database, suffix);
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            for secret in &self.secrets {
                if memchr::memmem::find(&bytes, secret).is_some() {
                    found = true;
                }
            }
        }
        self.report.checks.plaintext_values_checked = self.secrets.len() as u64;
        self.report.checks.no_plaintext = !found;
        if found {
            failures.push("a source secret appears unsealed in the staged database".into());
        }
        Ok(())
    }
}

/// Checks carried TypeScript sealed values with the staged vault and their
/// bare record IDs. An empty set is allowed; a mismatch is a fixed refusal.
pub(crate) fn authenticate_carried_values(
    vault: &Vault,
    carried: &[(String, Vec<u8>)],
) -> anyhow::Result<()> {
    for (id, ciphertext) in carried {
        if vault.open(id, ciphertext).is_err() {
            bail!("the staged secrets.key does not open the carried session secrets");
        }
    }
    Ok(())
}

fn set(values: &mut [Cell], index: Option<usize>, value: Cell) {
    if let Some(index) = index {
        values[index] = value;
    }
}

fn cell_bytes(cell: &Cell) -> usize {
    match cell {
        Cell::Text(value) => value.len(),
        Cell::Blob(value) => value.len(),
        _ => 8,
    }
}

fn derived(table: &str, names: &[&str], values: &[Cell]) -> bool {
    manifest::DERIVED_ROWS.iter().any(|(name, column, key)| {
        *name == table
            && names
                .iter()
                .position(|n| n == column)
                .is_some_and(|i| values[i] == Cell::Text((*key).to_owned()))
    })
}

fn collect_tokens(value: &serde_json::Value, out: &mut Vec<Vec<u8>>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                match value {
                    serde_json::Value::String(text)
                        if TOKEN_FIELDS.contains(&key.as_str()) && text.len() >= 8 =>
                    {
                        out.push(text.clone().into_bytes());
                    }
                    other => collect_tokens(other, out),
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_tokens(item, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::discord::tokens;

    #[tokio::test]
    async fn discord_tokens_are_sealed_into_the_staging_database() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let staging = dir.path().to_path_buf();
        let source_path = dir.path().join("source.db");
        std::fs::File::create(&source_path).expect("source file");
        let mut source = SqliteConnection::connect_with(&writer(&source_path))
            .await
            .expect("source database");
        let target = staging.join("app.db");
        std::fs::File::create(&target).expect("staging file");
        let mut setup = SqliteConnection::connect_with(&writer(&target))
            .await
            .expect("staging database");
        sqlx::query(
            "create table bot_discord_tokens (
                bot_id text primary key,
                token blob not null,
                updated_at text not null
            ) strict",
        )
        .execute(&mut setup)
        .await
        .expect("token table");
        setup.close().await.expect("close setup");

        let vault = Vault::new(staging.join("secrets.key"));
        let mut report = Report::default();
        let mut import = Import::new(
            &mut source,
            staging,
            &vault,
            "2026-01-01T00:00:00Z".into(),
            0,
            &mut report,
        );
        let file = dir.path().join("discord-tokens.json");
        let token = "a".repeat(50);
        std::fs::write(
            &file,
            serde_json::json!({"bot_1": token.clone()}).to_string(),
        )
        .expect("token file");
        import
            .seal_discord_tokens(&file)
            .await
            .expect("seal tokens");
        drop(import);

        let sealed_count = report
            .expected_vs_actual
            .iter()
            .find(|entry| entry.what == "discord bot tokens sealed")
            .expect("an expectation");
        assert_eq!((sealed_count.expected, sealed_count.actual), (1, 1));

        let mut staged = SqliteConnection::connect_with(&read_only(&target))
            .await
            .expect("read staging");
        let sealed: Vec<u8> = sqlx::query_scalar("select token from bot_discord_tokens")
            .fetch_one(&mut staged)
            .await
            .expect("a sealed token");
        assert_eq!(
            vault
                .open_field(tokens::TABLE, "bot_1", tokens::COLUMN, &sealed)
                .expect("open"),
            token
        );
        staged.close().await.expect("close");
        source.close().await.expect("close source");
    }
}
