//! `app.db`: writer and read-only SQLite pools, embedded SQLx migrations, and
//! migration state verification before startup backups.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::Duration;

use sqlx::migrate::Migrator;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteSynchronous,
};
use sqlx::{Connection as _, Sqlite, Transaction};

const READERS: u32 = 4;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// As the TypeScript server set them.
const TUNING: [(&str, &str); 3] = [
    ("cache_size", "-32000"),
    ("mmap_size", "134217728"),
    ("temp_store", "MEMORY"),
];

pub static MIGRATOR: Migrator = sqlx::migrate!("database/migrations");

/// Single-writer + multi-reader SQLite pools for `app.db`.
#[derive(Clone, Debug)]
pub struct Database {
    writer: SqlitePool,
    reader: SqlitePool,
}

impl Database {
    /// Opens the writer (1 connection, WAL, foreign keys) and reader (4 read-only connections) pools.
    pub async fn open(file: &Path) -> Result<Self, sqlx::Error> {
        if let Some(parent) = file.parent() {
            crate::runtime_lock::create_private_dir(parent).map_err(sqlx::Error::Io)?;
        }
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(writer_options(file))
            .await?;
        let reader = SqlitePoolOptions::new()
            .max_connections(READERS)
            .connect_with(reader_options(file))
            .await?;
        Ok(Self { writer, reader })
    }

    /// Single writer connection pool (`max_connections = 1`).
    pub fn write(&self) -> &SqlitePool {
        &self.writer
    }

    /// Read-only connection pool (`query_only = ON`, up to 4 concurrent readers).
    pub fn read(&self) -> &SqlitePool {
        &self.reader
    }

    /// Begins a transaction on the writer pool.
    pub async fn begin(&self) -> Result<Transaction<'_, Sqlite>, sqlx::Error> {
        self.writer.begin().await
    }

    /// Applies any pending embedded migrations and returns how many ran.
    pub async fn migrate(&self) -> Result<usize, sqlx::migrate::MigrateError> {
        let before = self.applied_count().await?;
        MIGRATOR.run(&self.writer).await?;
        let after = self.applied_count().await?;
        Ok(after.saturating_sub(before))
    }

    async fn applied_count(&self) -> Result<usize, sqlx::Error> {
        let has_table: Option<i64> = sqlx::query_scalar(
            "select 1 from sqlite_master where type = 'table' and name = '_sqlx_migrations'",
        )
        .fetch_optional(&self.writer)
        .await?;
        if has_table.is_none() {
            return Ok(0);
        }
        let count: i64 =
            sqlx::query_scalar("select count(*) from _sqlx_migrations where success = 1")
                .fetch_one(&self.writer)
                .await?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Closes both pools gracefully (allowing SQLite `optimize_on_close` to finish).
    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

fn writer_options(file: &Path) -> SqliteConnectOptions {
    TUNING.iter().fold(
        SqliteConnectOptions::new()
            .filename(file)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT)
            .optimize_on_close(true, None),
        |options, (name, value)| options.pragma(*name, *value),
    )
}

fn reader_options(file: &Path) -> SqliteConnectOptions {
    TUNING.iter().fold(
        SqliteConnectOptions::new()
            .filename(file)
            .read_only(true)
            // Otherwise SQLx sets the journal mode, which a read-only handle can't.
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(BUSY_TIMEOUT)
            .pragma("query_only", "ON"),
        |options, (name, value)| options.pragma(*name, *value),
    )
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error(
        "{database} uses the legacy migration table and cannot run with this build. \
         Import the TypeScript data directory or remove the old app.db before starting."
    )]
    LegacyDatabase { database: String },
    #[error(
        "{database} was migrated by a newer version of Patterm, or by the TypeScript server \
         (unknown migrations: {unknown}). Install that version or restore a backup taken before it ran."
    )]
    NewerDatabase { database: String, unknown: String },
    #[error("reading {database}'s migrations failed")]
    Read {
        database: String,
        #[source]
        source: sqlx::Error,
    },
}

/// Which migrations a database has run and which it has yet to.
#[derive(Debug)]
pub struct MigrationState {
    pub applied: Vec<String>,
    pub pending: Vec<String>,
}

/// Reads a database's migration state without creating anything, and refuses
/// a database that recorded migrations this build doesn't know or uses the
/// retired `migrations` table. `None` when the file doesn't exist yet.
pub async fn migration_state(file: &Path) -> Result<Option<MigrationState>, MigrationError> {
    if !file.exists() {
        return Ok(None);
    }
    let database = file.display().to_string();
    let applied_rows = read_applied(file, &database).await?;
    let known: BTreeMap<i64, String> = MIGRATOR
        .iter()
        .filter(|migration| !migration.migration_type.is_down_migration())
        .map(|migration| {
            (
                migration.version,
                format!("{}_{}", migration.version, migration.description),
            )
        })
        .collect();
    let unknown: Vec<String> = applied_rows
        .iter()
        .filter(|(version, _)| !known.contains_key(version))
        .map(|(version, description)| format!("{version}_{description}"))
        .collect();
    if !unknown.is_empty() {
        return Err(MigrationError::NewerDatabase {
            database,
            unknown: unknown.join(", "),
        });
    }
    let applied_versions: HashSet<i64> = applied_rows.iter().map(|(version, _)| *version).collect();
    let applied = applied_rows
        .into_iter()
        .map(|(version, description)| format!("{version}_{description}"))
        .collect();
    let pending = known
        .into_iter()
        .filter(|(version, _)| !applied_versions.contains(version))
        .map(|(_, name)| name)
        .collect();
    Ok(Some(MigrationState { applied, pending }))
}

async fn read_applied(file: &Path, database: &str) -> Result<Vec<(i64, String)>, MigrationError> {
    let read = |source| MigrationError::Read {
        database: database.to_owned(),
        source,
    };
    let options = SqliteConnectOptions::new()
        .filename(file)
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(read)?;
    let has_sqlx: Option<i64> = sqlx::query_scalar(
        "select 1 from sqlite_master where type = 'table' and name = '_sqlx_migrations'",
    )
    .fetch_optional(&mut connection)
    .await
    .map_err(read)?;
    if has_sqlx.is_none() {
        let has_legacy: Option<i64> = sqlx::query_scalar(
            "select 1 from sqlite_master where type = 'table' and name = 'migrations'",
        )
        .fetch_optional(&mut connection)
        .await
        .map_err(read)?;
        let _ = connection.close().await;
        if has_legacy.is_some() {
            return Err(MigrationError::LegacyDatabase {
                database: database.to_owned(),
            });
        }
        return Ok(Vec::new());
    }
    let applied: Vec<(i64, String)> = sqlx::query_as(
        "select version, description from _sqlx_migrations where success = 1 order by version",
    )
    .fetch_all(&mut connection)
    .await
    .map_err(read)?;
    connection.close().await.map_err(read)?;
    Ok(applied)
}
