//! Two databases, each a single-writer pool plus a read-only pool, through Laravel's
//! DatabaseManager (SQLx underneath). Pragmas match app/Services/DatabaseService.ts and
//! HistoryDatabaseService.ts.
use laravel::config::Config;
use laravel::config::database::ConnectionConfig;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use std::time::Duration;

pub const WRITER_PRAGMAS: &[(&str, &str)] =
    &[("foreign_keys", "ON"), ("cache_size", "-32000"), ("mmap_size", "134217728"), ("temp_store", "MEMORY")];
pub const READER_PRAGMAS: &[(&str, &str)] =
    &[("query_only", "ON"), ("cache_size", "-32000"), ("mmap_size", "134217728"), ("temp_store", "MEMORY")];

pub fn writer_options(path: &std::path::Path) -> SqliteConnectOptions {
    let mut o = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_millis(5000))
        // SQLx defaults foreign_keys=ON and a statement cache; keep those.
        .optimize_on_close(true, None);
    for (k, v) in WRITER_PRAGMAS {
        o = o.pragma(*k, *v);
    }
    o
}

pub fn reader_options(path: &std::path::Path, uri_ro: bool) -> SqliteConnectOptions {
    let mut o = if uri_ro {
        // SQLx opens with SQLITE_OPEN_READONLY (= file:<path>?mode=ro, never immutable=1).
        SqliteConnectOptions::new().filename(path).read_only(true)
    } else {
        SqliteConnectOptions::new().filename(path).read_only(true)
    };
    // SQLx would otherwise try to set journal_mode on a read-only handle.
    o = o.journal_mode(SqliteJournalMode::Wal).busy_timeout(Duration::from_millis(5000));
    for (k, v) in READER_PRAGMAS {
        o = o.pragma(*k, *v);
    }
    o
}

pub fn configure_databases(config: &mut Config) {
    let dir = crate::data_dir();
    let db = &mut config.database;
    db.connections.clear();
    db.default = "app".into();
    let app = dir.join("app.db");
    let history = std::env::var_os("M08_HISTORY").map(std::path::PathBuf::from).unwrap_or_else(|| dir.join("history.db"));
    let history_ro = std::env::var_os("M08_HISTORY").is_some();
    db.add_connection("app", ConnectionConfig::sqlite(writer_options(&app)).max_connections(1));
    db.add_connection("app_read", ConnectionConfig::sqlite(reader_options(&app, false)).max_connections(4));
    if !history_ro {
        db.add_connection("history", ConnectionConfig::sqlite(writer_options(&history)).max_connections(1));
    }
    db.add_connection("history_read", ConnectionConfig::sqlite(reader_options(&history, history_ro)).max_connections(4));
}
