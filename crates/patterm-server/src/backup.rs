//! Backups taken before a migration, ported from the TypeScript server's
//! `DatabaseBackupService`.
//!
//! One set per update, in `backups/pre-migration-<time>/`, holds the databases
//! as they were before it migrated them, with a `manifest.json`. A failed
//! update that is retried keeps its first set as the restore point instead of
//! rotating it away for partly migrated copies. The set's random marker is also
//! written to the live `app.db`'s `user_version`; a restored `app.db` predates
//! it, so a later update is not mistaken for a retry of this one. The two
//! newest sets with a readable manifest are kept, and any made since.
//!
//! `history.db` isn't backed up. It can be many gigabytes, and the history
//! service imports it again from the harnesses' own transcripts.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{self, Connection as _};

use crate::database::{self, MigrationError, MigrationState};
use crate::time::iso;

const BACKUP_PREFIX: &str = "pre-migration-";
const PARTIAL_PREFIX: &str = ".partial-";
const MANIFEST: &str = "manifest.json";
const KEEP_BACKUPS: usize = 2;
const FREE_SPACE_MARGIN: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error(transparent)]
    Migrations(#[from] MigrationError),
    #[error(
        "Patterm could not back up {file} before migrating, so it left the databases unchanged: {reason}"
    )]
    Copy { file: &'static str, reason: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u8,
    created_at: String,
    marker: i32,
    databases: BTreeMap<String, ManifestEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestEntry {
    applied: Vec<String>,
    pending: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
}

/// Backs up `app.db` when it has migrations to run, and returns the new set's
/// directory. Refuses a database a newer build has migrated.
pub async fn before_migrations(data_dir: &Path) -> Result<Option<PathBuf>, BackupError> {
    let file = data_dir.join("app.db");
    // A database no migration has run on is new, so there is nothing to keep.
    let Some(state) = database::migration_state(&file)
        .await?
        .filter(|state| !state.applied.is_empty())
    else {
        return Ok(None);
    };
    if state.pending.is_empty() {
        return Ok(None);
    }
    let failed = |reason: String| BackupError::Copy {
        file: "app.db",
        reason,
    };
    let root = backup_root(data_dir).map_err(|error| failed(error.to_string()))?;
    remove_partial(&root).map_err(|error| failed(error.to_string()))?;
    let marker = read_marker(&file)
        .await
        .map_err(|error| failed(error.to_string()))?;
    if let Some(latest) = latest_manifest(&root).map_err(|error| failed(error.to_string()))?
        && latest.marker == marker
        && unfinished(&latest, &state)
    {
        return Ok(None);
    }

    let now = Timestamp::now();
    let manifest_marker = rand::random_range(1..i32::MAX);
    let partial = root.join(format!("{PARTIAL_PREFIX}{}", std::process::id()));
    let directory = root.join(format!("{BACKUP_PREFIX}{}", iso(now).replace(':', "-")));
    let written = async {
        crate::runtime_lock::create_private_dir(&partial)?;
        let (sha256, bytes) = copy_database(&file, &partial).await?;
        let mut databases = BTreeMap::new();
        databases.insert(
            "app.db".to_owned(),
            ManifestEntry {
                applied: state.applied,
                pending: state.pending,
                sha256: Some(sha256),
                bytes: Some(bytes),
            },
        );
        let manifest = Manifest {
            version: 2,
            created_at: iso(now),
            marker: manifest_marker,
            databases,
        };
        write_manifest(&partial, &manifest)?;
        fsync(&partial)?;
        std::fs::rename(&partial, &directory)?;
        fsync(&root)?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    }
    .await;
    if let Err(error) = written {
        // Best effort: the next start removes partial sets anyway.
        let _ = std::fs::remove_dir_all(&partial);
        return Err(failed(error.to_string()));
    }
    prune(&root).map_err(|error| failed(error.to_string()))?;
    write_marker(&file, manifest_marker)
        .await
        .map_err(|error| failed(error.to_string()))?;
    Ok(Some(directory))
}

/// The update the set was made for has not finished while any migration it
/// was about to run is still pending, such as after a failed migration.
fn unfinished(manifest: &Manifest, state: &MigrationState) -> bool {
    manifest.databases.get("app.db").is_some_and(|entry| {
        entry
            .pending
            .iter()
            .any(|name| state.pending.contains(name))
    })
}

async fn copy_database(
    file: &Path,
    directory: &Path,
) -> Result<(String, u64), Box<dyn std::error::Error + Send + Sync>> {
    assert_free_space(directory, file)?;
    let target = directory.join("app.db");
    // VACUUM INTO accepts an empty target, so the copy keeps mode 0600.
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&target)?;
    }
    let mut source = open(file, true).await?;
    // Includes committed WAL pages, which copying the file would miss.
    sqlx::query("vacuum into ?")
        .bind(target.to_string_lossy().into_owned())
        .execute(&mut source)
        .await?;
    source.close().await?;
    fsync(&target)?;

    let mut copy = open(&target, true).await?;
    let check: Vec<String> = sqlx::query_scalar("pragma integrity_check")
        .fetch_all(&mut copy)
        .await?;
    copy.close().await?;
    if check != ["ok"] {
        return Err("integrity_check failed for the copy of app.db".into());
    }
    Ok((sha256(&target)?, std::fs::metadata(&target)?.len()))
}

async fn open(file: &Path, read_only: bool) -> Result<SqliteConnection, sqlx::Error> {
    // A database the previous run is still closing is briefly locked while it
    // checkpoints; wait for it as the application's own connections do.
    let options = SqliteConnectOptions::new()
        .filename(file)
        .read_only(read_only)
        .busy_timeout(std::time::Duration::from_secs(5));
    SqliteConnection::connect_with(&options).await
}

async fn read_marker(file: &Path) -> Result<i32, sqlx::Error> {
    let mut connection = open(file, true).await?;
    let marker = sqlx::query_scalar("pragma user_version")
        .fetch_one(&mut connection)
        .await?;
    connection.close().await?;
    Ok(marker)
}

async fn write_marker(file: &Path, marker: i32) -> Result<(), sqlx::Error> {
    let mut connection = open(file, false).await?;
    // Pragmas take no parameters; the marker is a number.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "pragma user_version = {marker}"
    )))
    .execute(&mut connection)
    .await?;
    connection.close().await
}

fn backup_root(data_dir: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let root = data_dir.join("backups");
    crate::runtime_lock::create_private_dir(&root)?;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

fn backup_names(root: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(root)? {
        if let Ok(name) = entry?.file_name().into_string()
            && name.starts_with(BACKUP_PREFIX)
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The newest set's manifest. One that can't be read never stops Patterm
/// starting: it counts as no earlier set, so a new one is made.
fn latest_manifest(root: &Path) -> std::io::Result<Option<Manifest>> {
    let Some(name) = backup_names(root)?.pop() else {
        return Ok(None);
    };
    match read_manifest(&root.join(&name)) {
        Ok(manifest) => Ok((manifest.version == 2).then_some(manifest)),
        Err(error) => {
            tracing::warn!(backup = name, %error, "a database backup's manifest could not be read");
            Ok(None)
        }
    }
}

fn read_manifest(directory: &Path) -> std::io::Result<Manifest> {
    let json = std::fs::read(directory.join(MANIFEST))?;
    Ok(serde_json::from_slice(&json)?)
}

fn write_manifest(directory: &Path, manifest: &Manifest) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let temporary = directory.join(format!("{PARTIAL_PREFIX}{MANIFEST}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    serde_json::to_writer_pretty(&mut file, manifest)?;
    file.sync_all()?;
    std::fs::rename(&temporary, directory.join(MANIFEST))
}

/// A damaged set never takes the place of one that can be restored.
fn prune(root: &Path) -> std::io::Result<()> {
    let mut kept = 0;
    for name in backup_names(root)?.iter().rev() {
        let directory = root.join(name);
        if kept == KEEP_BACKUPS {
            std::fs::remove_dir_all(directory)?;
        } else if read_manifest(&directory).is_ok() {
            kept += 1;
        }
    }
    Ok(())
}

/// Left by a crash during an earlier backup; they were never complete.
fn remove_partial(directory: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(PARTIAL_PREFIX)
        {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn assert_free_space(
    directory: &Path,
    file: &Path,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |metadata| metadata.len());
    let mut wal = file.as_os_str().to_owned();
    wal.push("-wal");
    let needed = size(file) + size(Path::new(&wal)) + FREE_SPACE_MARGIN;
    let stats = nix::sys::statvfs::statvfs(directory)?;
    let available = stats.blocks_available() * stats.fragment_size();
    if available < needed {
        let mib = |bytes: u64| bytes / 1024 / 1024;
        return Err(format!(
            "not enough disk space in {}: {} MiB needed, {} MiB free",
            directory.display(),
            mib(needed),
            mib(available)
        )
        .into());
    }
    Ok(())
}

fn fsync(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut hash = sha2::Sha256::new();
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_manifest_counts_as_no_backup() {
        let root = tempfile::tempdir().expect("directory");
        let set = root.path().join(format!("{BACKUP_PREFIX}2026-12-19"));
        std::fs::create_dir(&set).expect("set");
        assert!(latest_manifest(root.path()).expect("missing").is_none());
        std::fs::write(set.join(MANIFEST), "{\"version\": 2").expect("write");
        assert!(latest_manifest(root.path()).expect("cut short").is_none());
    }

    #[test]
    fn a_damaged_set_does_not_push_out_an_intact_one() {
        let root = tempfile::tempdir().expect("directory");
        let add = |day: &str, intact: bool| {
            let set = root.path().join(format!("{BACKUP_PREFIX}{day}"));
            std::fs::create_dir(&set).expect("set");
            if intact {
                let manifest = Manifest {
                    version: 2,
                    created_at: day.to_owned(),
                    marker: 1,
                    databases: BTreeMap::new(),
                };
                write_manifest(&set, &manifest).expect("manifest");
            }
            prune(root.path()).expect("prune");
            backup_names(root.path()).expect("names").len()
        };
        assert_eq!(add("1", true), 1);
        assert_eq!(add("2", false), 2);
        assert_eq!(add("3", true), 3);
        assert_eq!(add("4", true), 2);
    }
}
