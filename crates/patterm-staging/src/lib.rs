//! What the M8 importers share (PLAN M8 step 4, IMPORT.md): an exclusive
//! import lock, refusing sources the import would overwrite and targets
//! that already exist, a free-disk reserve, publishing a staged file or
//! directory without replacing anything, an fsynced phase marker, and
//! order-independent table digests.
//!
//! Every path here is a sibling name of the target (`<target><suffix>`), so
//! a staging is always on the target's filesystem and a rename publishes it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, TypeInfo, ValueRef};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Sqlite(#[from] sqlx::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

fn refused(message: impl Into<String>) -> Error {
    Error::Refused(message.into())
}

/// `<path><suffix>`, such as `history.db-wal` or `data.partial`.
pub fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A database's own file and the files SQLite keeps beside it.
pub const DATABASE_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// Holds `<target>.import-lock` exclusively until dropped, so two imports
/// never share a staging. The file is kept, as unlinking it would let
/// another import lock a different inode for the same target.
pub fn lock(target: &Path) -> Result<std::fs::File> {
    let path = sidecar(target, ".import-lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|error| refused(format!("could not open {}: {error}", path.display())))?;
    file.try_lock()
        .map_err(|error| refused(format!("another import holds {}: {error}", path.display())))?;
    Ok(file)
}

/// Refuses a source database that is one of `written` or their sidecars,
/// which the import would delete or overwrite.
pub fn refuse_aliases(source: &Path, written: &[&Path]) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let source_meta = std::fs::metadata(source)
        .map_err(|error| refused(format!("could not read {}: {error}", source.display())))?;
    for base in written {
        for suffix in DATABASE_SUFFIXES {
            let path = sidecar(base, suffix);
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.dev() == source_meta.dev()
                && meta.ino() == source_meta.ino()
            {
                return Err(refused(format!(
                    "the source is {}, which the import writes",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Refuses a target database that exists, or whose WAL, shared-memory or
/// journal file does: SQLite would replay a stale WAL over the imported
/// database. Each is named, so it can be recovered or moved deliberately.
pub fn refuse_existing(target: &Path) -> Result<()> {
    for suffix in DATABASE_SUFFIXES {
        let path = sidecar(target, suffix);
        if std::fs::symlink_metadata(&path).is_ok() {
            return Err(refused(format!("{} already exists", path.display())));
        }
    }
    Ok(())
}

/// Free bytes an unprivileged writer has on the filesystem holding `path`
/// (or its parent, when `path` doesn't exist yet).
pub fn free_bytes(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let probe = if path.exists() {
        path
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    };
    let name = std::ffi::CString::new(probe.as_os_str().as_bytes())
        .map_err(|_| refused("the target path contains a NUL byte"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a NUL-terminated path and a buffer statvfs fills on success.
    if unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(refused(format!(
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

/// Fails unless the disk holds `reserve` plus `headroom`, the most the next
/// write can take.
pub fn check_free(path: &Path, reserve: u64, headroom: u64) -> Result<()> {
    let free = free_bytes(path)?;
    let needed = reserve.saturating_add(headroom);
    if free < needed {
        return Err(refused(format!(
            "only {free} bytes of disk left, and the import needs {needed} free"
        )));
    }
    Ok(())
}

/// Deletes a database and its sidecars, saying whether there was anything
/// to delete.
pub fn remove_database(path: &Path) -> Result<bool> {
    let mut removed = false;
    for suffix in DATABASE_SUFFIXES {
        match std::fs::remove_file(sidecar(path, suffix)) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(refused(format!(
                    "could not remove the earlier staging: {error}"
                )));
            }
        }
    }
    Ok(removed)
}

/// Fsyncs a directory, so renames and links in it are durable.
pub fn sync_dir(directory: &Path) -> Result<()> {
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    std::fs::File::open(directory)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| refused(format!("could not sync {}: {error}", directory.display())))
}

/// Flushes the whole filesystem holding `path` (syncfs(2)), so a staging
/// written file by file is durable before it is marked verified.
pub fn sync_filesystem(path: &Path) -> Result<()> {
    use std::os::fd::AsRawFd as _;
    let handle = std::fs::File::open(path)
        .map_err(|error| refused(format!("could not open {}: {error}", path.display())))?;
    // SAFETY: a descriptor this function owns, open until it returns.
    if unsafe { libc::syncfs(handle.as_raw_fd()) } != 0 {
        return Err(refused(format!(
            "could not sync {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Links the closed, checkpointed staged database into place, durably.
/// Linking fails if the target exists, so a target created during the
/// import is never replaced.
pub fn publish_database(staging: &Path, target: &Path) -> Result<()> {
    let failed = |what: &str, error: std::io::Error| {
        refused(format!("could not {what} the staged database: {error}"))
    };
    for suffix in ["-wal", "-shm"] {
        let path = sidecar(staging, suffix);
        if let Ok(meta) = std::fs::metadata(&path) {
            if suffix == "-wal" && meta.len() > 0 {
                return Err(refused("the staged database's WAL was not checkpointed"));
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
    sync_dir(parent(target))
}

/// Renames `from` to `to`, failing rather than replacing anything at `to`,
/// then fsyncs both parents.
pub fn rename_no_replace(from: &Path, to: &Path) -> Result<()> {
    let failed = |error: std::io::Error| {
        refused(format!(
            "could not move {} to {}: {error}",
            from.display(),
            to.display()
        ))
    };
    rename_noreplace(from, to).map_err(failed)?;
    sync_dir(parent(to))?;
    if parent(from) != parent(to) {
        sync_dir(parent(from))?;
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::other("a path contains a NUL byte"))
    };
    let (from, to) = (path(from)?, path(to)?);
    // SAFETY: two NUL-terminated paths, resolved against the working
    // directory as rename(2) would.
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Without renameat2 the check and the rename can race; the import lock
/// still keeps other imports out.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    std::fs::rename(from, to)
}

/// Where a directory import has got to, kept in `<target>.import-phase`.
/// Each phase is written durably before the step it names begins
/// (`Swapping`) or after the step it names has finished (the rest), so a
/// crash leaves a marker that says what to resume or discard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    /// `<target>.partial` is being built; a new run discards it.
    Staging,
    /// `<target>.partial` passed every check; publishing renames it.
    Verified,
    /// `<target>` holds the finished import.
    Published,
    /// The live directory is moving to `backup` and `<target>` into its
    /// place.
    Swapping { live: PathBuf, backup: PathBuf },
    /// `live` is the import and `backup` the TypeScript directory.
    Swapped { live: PathBuf, backup: PathBuf },
}

pub fn phase_path(target: &Path) -> PathBuf {
    sidecar(target, ".import-phase")
}

pub fn read_phase(target: &Path) -> Result<Option<Phase>> {
    let path = phase_path(target);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| refused(format!("{} is unreadable: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(refused(format!(
            "could not read {}: {error}",
            path.display()
        ))),
    }
}

/// Replaces the marker durably: a new file, fsynced, renamed over the old
/// one, and the directory fsynced.
pub fn write_phase(target: &Path, phase: &Phase) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = phase_path(target);
    let next = sidecar(&path, ".next");
    let failed =
        |error: std::io::Error| refused(format!("could not write {}: {error}", path.display()));
    let _ = std::fs::remove_file(&next);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&next)
        .map_err(failed)?;
    let bytes = serde_json::to_vec(phase).map_err(|error| refused(error.to_string()))?;
    file.write_all(&bytes).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    std::fs::rename(&next, &path).map_err(failed)?;
    sync_dir(parent(&path))
}

/// A value with its SQLite storage class, so it is written back unchanged.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// A row's values, in column order, with their storage classes.
pub fn cells(row: &SqliteRow) -> Result<Vec<Cell>> {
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

/// An order-independent digest of a table's rows: their count and the sum of
/// each row's hash over its columns by name, with each value's storage class.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TableDigest {
    pub columns: Vec<String>,
    pub rows: u64,
    pub sum: u128,
}

impl TableDigest {
    pub fn add(&mut self, columns: &[&str], cells: &[Cell]) {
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
