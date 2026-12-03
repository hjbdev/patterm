//! One server per data directory, by the same protocol as the TypeScript
//! server's `ApplicationLock`: an exclusive transaction on `runtime.lock.db`,
//! held for the life of the process.
//!
//! SQLite's lock is released even when the process crashes. The file is kept:
//! unlinking it would let another process lock a different inode for the same
//! directory.

use std::path::Path;
use std::time::Duration;

use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, Connection as _};

#[derive(Debug, thiserror::Error)]
#[error("Patterm is already using {directory}, or its runtime lock is unavailable")]
pub struct LockUnavailable {
    directory: String,
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

/// Held until dropped or [`release`](Self::release)d.
#[derive(Debug)]
pub struct RuntimeLock(SqliteConnection);

impl RuntimeLock {
    pub async fn acquire(directory: &Path) -> Result<Self, LockUnavailable> {
        let unavailable = |source: Box<dyn std::error::Error + Send + Sync>| LockUnavailable {
            directory: directory.display().to_string(),
            source,
        };
        create_private_dir(directory).map_err(|error| unavailable(error.into()))?;
        let options = SqliteConnectOptions::new()
            .filename(directory.join("runtime.lock.db"))
            .create_if_missing(true)
            .busy_timeout(Duration::ZERO)
            .foreign_keys(false);
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .map_err(|error| unavailable(error.into()))?;
        if let Err(error) = sqlx::raw_sql("pragma busy_timeout = 0; begin exclusive")
            .execute(&mut connection)
            .await
        {
            // The connection is useless now; closing it is best effort.
            let _ = connection.close().await;
            return Err(unavailable(error.into()));
        }
        Ok(Self(connection))
    }

    pub async fn release(self) {
        if let Err(error) = self.0.close().await {
            tracing::warn!(%error, "closing the runtime lock failed; the process exit releases it");
        }
    }
}

/// Creates a directory readable only by this user, as the TypeScript server did.
pub fn create_private_dir(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}
