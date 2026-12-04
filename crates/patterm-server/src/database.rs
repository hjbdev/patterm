//! `app.db`: its connections, its migrations, and the check that refuses a
//! database a newer build has migrated.
//!
//! Laravel's read/write split shares one `max_connections`, so the database
//! has two named connections instead: `app`, one writer, and `app_read`,
//! read-only readers.

use std::path::Path;
use std::time::Duration;

use laravel::config::Config;
use laravel::config::database::ConnectionConfig;
use laravel::db::sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteSynchronous,
};
use laravel::db::sqlx::{self, Connection as _};
use laravel::db::{self, Migrations};
use laravel_database::db::migrations::Migrator;

/// The writer, the default connection.
pub const APP: &str = "app";
/// Read-only connections to the same file.
pub const APP_READ: &str = "app_read";

const READERS: u32 = 4;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// As the TypeScript server set them.
const TUNING: [(&str, &str); 3] = [
    ("cache_size", "-32000"),
    ("mmap_size", "134217728"),
    ("temp_store", "MEMORY"),
];

/// For migrations: the triggers that count each insert, update and delete
/// on `$table` in its project's `context_revision`, which clients watch to
/// reload project context. `$new` and `$old` find the project.
macro_rules! revision_triggers {
    ($table:ident, $new:literal, $old:literal) => {
        [
            concat!(
                "create trigger context_revision_",
                stringify!($table),
                "_insert after insert on ",
                stringify!($table),
                " begin update projects set context_revision = context_revision + 1 where id = ",
                $new,
                "; end"
            ),
            concat!(
                "create trigger context_revision_",
                stringify!($table),
                "_update after update on ",
                stringify!($table),
                " begin update projects set context_revision = context_revision + 1 where id = ",
                $new,
                "; end"
            ),
            concat!(
                "create trigger context_revision_",
                stringify!($table),
                "_delete after delete on ",
                stringify!($table),
                " begin update projects set context_revision = context_revision + 1 where id = ",
                $old,
                "; end"
            ),
        ]
    };
}

pub fn migrations() -> Migrations {
    db::migrations!("database/migrations")
}

pub fn configure_connections(config: &mut Config, file: &Path) {
    let databases = &mut config.database;
    databases.connections.clear();
    databases.default = APP.into();
    databases.add_connection(
        APP,
        ConnectionConfig::sqlite(writer_options(file)).max_connections(1),
    );
    databases.add_connection(
        APP_READ,
        ConnectionConfig::sqlite(reader_options(file)).max_connections(READERS),
    );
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
/// a database that recorded migrations this build doesn't know. `None` when
/// the file doesn't exist yet.
pub async fn migration_state(
    file: &Path,
    migrations: &Migrations,
) -> Result<Option<MigrationState>, MigrationError> {
    if !file.exists() {
        return Ok(None);
    }
    let database = file.display().to_string();
    let read = |source| MigrationError::Read {
        database: database.clone(),
        source,
    };
    let applied = read_applied(file).await.map_err(read)?;
    let known = migrations.by_name();
    let unknown: Vec<&str> = applied
        .iter()
        .map(String::as_str)
        .filter(|name| !known.contains_key(name))
        .collect();
    if !unknown.is_empty() {
        return Err(MigrationError::NewerDatabase {
            database,
            unknown: unknown.join(", "),
        });
    }
    let pending = known
        .keys()
        .filter(|name| !applied.iter().any(|ran| ran == *name))
        .map(|name| (*name).to_owned())
        .collect();
    Ok(Some(MigrationState { applied, pending }))
}

async fn read_applied(file: &Path) -> Result<Vec<String>, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(file)
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let table: Option<i64> = sqlx::query_scalar(
        "select 1 from sqlite_master where type = 'table' and name = 'migrations'",
    )
    .fetch_optional(&mut connection)
    .await?;
    let applied = match table {
        Some(_) => {
            sqlx::query_scalar("select migration from migrations order by batch, id")
                .fetch_all(&mut connection)
                .await?
        }
        None => Vec::new(),
    };
    connection.close().await?;
    Ok(applied)
}

/// Runs the pending migrations on the writer. Call it inside the
/// application's scope, after [`migration_state`] and the backup.
pub async fn migrate(migrations: &Migrations) -> laravel::Result<usize> {
    let migrator = Migrator {
        connection: db::connection(APP)?,
        migrations,
    };
    migrator
        .migrate(|name| tracing::info!(migration = name, "migrating app.db"))
        .await
}
