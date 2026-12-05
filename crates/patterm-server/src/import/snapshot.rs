use std::fs::{self, Metadata};
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::{
    ffi::OsStrExt as _,
    fs::{MetadataExt as _, OpenOptionsExt as _},
};
use std::path::Path;

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{files, manifest::File, swap::LOCK_NAME};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
}

impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

pub(super) fn metadata(path: &Path) -> anyhow::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

pub(super) fn directory(path: &Path) -> anyhow::Result<Option<Identity>> {
    match metadata(path)? {
        Some(meta) if meta.is_dir() => Ok(Some(Identity::from(&meta))),
        Some(_) => bail!("{} must be a real directory", path.display()),
        None => Ok(None),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub(super) tree: Identity,
    digest: [u8; 32],
}

impl Snapshot {
    pub(super) fn capture(root: &Path, source: bool) -> anyhow::Result<Self> {
        Self::capture_with(root, source, false)
    }

    /// `legacy` selects the older, stricter digest: source pins include an
    /// empty WAL, and output pins include the empty coordination pair. Saved
    /// pins are compared with it only after the normalised digest differs.
    fn capture_with(root: &Path, source: bool, legacy: bool) -> anyhow::Result<Self> {
        let tree = directory(root)?.with_context(|| format!("{} is missing", root.display()))?;
        let mut hash = Sha256::new();
        if source {
            // Pin import inputs, including WAL bytes. Beside a complete
            // database, the shared-memory coordination sidecar is not pinned:
            // SQLite updates its read mark and mtime on a read-only open, and
            // it holds no data that the main files and WAL do not. An orphan
            // sidecar is a manifest seam and is pinned as one. A zero-length
            // WAL holds no frames either, and a read-only open can materialise
            // one where none existed; pinning it would fail a source that did
            // not change. Earlier pins did include one, so
            // `verify_saved_source` retries that exact digest for an unchanged
            // saved marker.
            for (relative, plan) in files::plan(root)? {
                let path = Path::new(&relative);
                let database = matches!(
                    relative.as_str(),
                    "app.db"
                        | "app.db-wal"
                        | "app.db-journal"
                        | "history.db"
                        | "history.db-wal"
                        | "history.db-journal"
                );
                let database_sidecar = matches!(relative.as_str(), "app.db-shm" | "history.db-shm");
                let empty_wal = !legacy
                    && matches!(relative.as_str(), "app.db-wal" | "history.db-wal")
                    && fs::symlink_metadata(root.join(path))?.len() == 0;
                if (database || database_sidecar)
                    && !fs::symlink_metadata(root.join(path))?.is_file()
                {
                    bail!(
                        "{} must be a regular database file",
                        root.join(path).display()
                    );
                }
                if matches!(plan, File::DiscordTokens)
                    && !fs::symlink_metadata(root.join(path))?.file_type().is_file()
                {
                    bail!(
                        "{} must be a regular legacy Discord token file, not a symlink",
                        root.join(path).display()
                    );
                }
                if (database && !empty_wal)
                    || matches!(plan, File::Copy | File::Seam(_) | File::DiscordTokens)
                {
                    hash_entry(root, path, &mut hash)?;
                }
            }
        } else {
            validate_output_leaves(root)?;
            // A read-only inspection of a checkpointed staged database can
            // leave SQLite's complete empty coordination pair: a zero-byte
            // WAL and an initialised, empty WAL-index shared-memory file.
            // Those hold no data; normalise the deliberate pair. The output
            // leaf check rejects a symlink, hard link or non-regular named
            // SQLite DB/WAL/SHM; the digest still covers a changed main
            // database, a non-empty WAL and an orphan.
            let skipped = if legacy {
                Vec::new()
            } else {
                empty_coordination_names(root)?
            };
            for name in names(root)? {
                if name == LOCK_NAME || skipped.contains(&name) {
                    continue;
                }
                hash_entry(root, Path::new(&name), &mut hash)?;
            }
        }
        Ok(Self {
            tree,
            digest: hash.finalize().into(),
        })
    }

    pub(super) fn verify(&self, root: &Path, source: bool) -> anyhow::Result<()> {
        let current = Self::capture(root, source)?;
        if self.tree != current.tree || self.digest != current.digest {
            let role = if source {
                "source snapshot"
            } else {
                "verified output"
            };
            bail!("{} no longer matches the pinned {role}", root.display());
        }
        Ok(())
    }

    /// Verifies a pin saved by an earlier importer, which hashed an empty WAL
    /// that was already present. An unchanged source with one must still reuse
    /// its Verified or Published marker. Both call sites verify a source, so
    /// this is source-only. The normalised source is captured once; a legacy
    /// capture is retried only for the same directory and a digest mismatch
    /// with an empty non-orphan WAL, and a final mismatch is returned without
    /// a third capture.
    pub(super) fn verify_saved_source(&self, root: &Path) -> anyhow::Result<()> {
        let current = Self::capture(root, true)?;
        if self.tree == current.tree && self.digest == current.digest {
            return Ok(());
        }
        if self.tree == current.tree && has_empty_non_orphan_wal(root)? {
            let legacy = Self::capture_with(root, true, true)?;
            if self.tree == legacy.tree && self.digest == legacy.digest {
                return Ok(());
            }
        }
        bail!(
            "{} no longer matches the pinned source snapshot",
            root.display()
        );
    }

    /// Verifies a saved output pin. New pins exclude a complete empty
    /// coordination pair; an older pin that included the pair still matches
    /// its exact legacy digest. If the pair is present but its bytes changed,
    /// neither digest matches, so an invalidated legacy pin still fails.
    pub(super) fn verify_saved_output(&self, root: &Path) -> anyhow::Result<()> {
        let current = Self::capture(root, false)?;
        if self.tree == current.tree && self.digest == current.digest {
            return Ok(());
        }
        if !empty_coordination_names(root)?.is_empty() {
            let legacy = Self::capture_with(root, false, true)?;
            if self.tree == legacy.tree && self.digest == legacy.digest {
                return Ok(());
            }
        }
        bail!(
            "{} no longer matches the pinned verified output",
            root.display()
        );
    }
}

/// The two sidecars of every complete empty coordination pair, for an output
/// digest that deliberately ignores them.
fn empty_coordination_names(root: &Path) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for database in ["app.db", "history.db"] {
        if is_empty_coordination_pair(root, database)? {
            names.push(format!("{database}-wal").into());
            names.push(format!("{database}-shm").into());
        }
    }
    Ok(names)
}

/// A regular zero-byte WAL and a regular initialised empty WAL-index beside a
/// regular database, all singly linked. Anything else is an artifact.
fn is_empty_coordination_pair(root: &Path, database: &str) -> anyhow::Result<bool> {
    let database = root.join(database);
    let Some(database_meta) = metadata(&database)? else {
        return Ok(false);
    };
    if !database_meta.is_file() || database_meta.nlink() != 1 {
        return Ok(false);
    }
    let wal = patterm_staging::sidecar(&database, "-wal");
    let shm = patterm_staging::sidecar(&database, "-shm");
    let journal = patterm_staging::sidecar(&database, "-journal");
    if metadata(&journal)?.is_some() {
        return Ok(false);
    }
    let Some(wal_meta) = metadata(&wal)? else {
        return Ok(false);
    };
    let Some(shm_meta) = metadata(&shm)? else {
        return Ok(false);
    };
    if !wal_meta.is_file() || !shm_meta.is_file() {
        return Ok(false);
    }
    if wal_meta.nlink() != 1 || shm_meta.nlink() != 1 {
        return Ok(false);
    }
    if wal_meta.len() != 0 || shm_meta.len() != 32768 {
        return Ok(false);
    }
    // Re-open without following a symlink and compare the opened descriptor
    // with the classified one, so a replacement or growth between the stat
    // and the read is not normalised.
    let Some(wal_file) = open_sidecar(&wal, &wal_meta, 0)? else {
        return Ok(false);
    };
    let Some(mut shm_file) = open_sidecar(&shm, &shm_meta, 32768)? else {
        return Ok(false);
    };
    let mut bytes = Vec::with_capacity(32768);
    let mut reader = (&mut shm_file).take(32769);
    reader.read_to_end(&mut bytes)?;
    if bytes.len() != 32768 {
        return Ok(false);
    }
    let wal_after = wal_file.metadata()?;
    if !wal_after.is_file() || wal_after.nlink() != 1 || wal_after.len() != 0 {
        return Ok(false);
    }
    let after = shm_file.metadata()?;
    if !after.is_file()
        || after.nlink() != 1
        || after.len() != 32768
        || after.dev() != shm_meta.dev()
        || after.ino() != shm_meta.ino()
    {
        return Ok(false);
    }
    // The descriptors cannot see a pathname swap; re-stat both while they are
    // open and require the same inodes.
    let Some(wal_now) = metadata(&wal)? else {
        return Ok(false);
    };
    let Some(shm_now) = metadata(&shm)? else {
        return Ok(false);
    };
    if !wal_now.is_file()
        || wal_now.nlink() != 1
        || wal_now.len() != 0
        || wal_now.dev() != wal_after.dev()
        || wal_now.ino() != wal_after.ino()
        || !shm_now.is_file()
        || shm_now.nlink() != 1
        || shm_now.len() != 32768
        || shm_now.dev() != after.dev()
        || shm_now.ino() != after.ino()
    {
        return Ok(false);
    }
    Ok(validate_empty_wal_index(&bytes))
}

fn open_sidecar(path: &Path, expected: &Metadata, size: u64) -> anyhow::Result<Option<fs::File>> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("opening {}", path.display()));
        }
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.len() != size
        || meta.dev() != expected.dev()
        || meta.ino() != expected.ino()
    {
        return Ok(None);
    }
    Ok(Some(file))
}

/// SQLite's two initialised `WalIndexHdr` copies, an at-rest `WalCkptInfo`,
/// `mxFrame == 0`, a valid header checksum and no page-map bytes. A fabricated
/// regular file of the same size fails the header shape or checksum.
fn validate_empty_wal_index(bytes: &[u8]) -> bool {
    const WAL_INDEX_BYTES: usize = 32768;
    const HEADER_BYTES: usize = 48;
    const HDR_AREA: usize = 136;
    if bytes.len() != WAL_INDEX_BYTES {
        return false;
    }
    let header = &bytes[..HEADER_BYTES];
    if &bytes[HEADER_BYTES..HEADER_BYTES * 2] != header {
        return false;
    }
    if word(header, 0) != 3_007_000 {
        return false;
    }
    if header[12] != 1 {
        return false;
    }
    if word(header, 16) != 0 {
        return false;
    }
    let (checksum0, checksum1) = wal_index_checksum(header);
    if word(header, 40) != checksum0 || word(header, 44) != checksum1 {
        return false;
    }
    // WalCkptInfo: an empty backfill, read mark 0 idle and the rest unused.
    if word(bytes, 96) != 0 || word(bytes, 100) != 0 {
        return false;
    }
    for offset in (104..120).step_by(4) {
        let mark = word(bytes, offset);
        if mark != 0 && mark != u32::MAX {
            return false;
        }
    }
    if bytes[120..HDR_AREA].iter().any(|byte| *byte != 0) {
        return false;
    }
    bytes[HDR_AREA..].iter().all(|byte| *byte == 0)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn wal_index_checksum(header: &[u8]) -> (u32, u32) {
    let mut s1 = 0u32;
    let mut s2 = 0u32;
    for offset in (0..40).step_by(8) {
        s1 = s1.wrapping_add(word(header, offset)).wrapping_add(s2);
        s2 = s2.wrapping_add(word(header, offset + 4)).wrapping_add(s1);
    }
    (s1, s2)
}

/// Every SQLite main and present WAL/SHM leaf in an owned output must be a
/// regular file owned by this process, singly linked and reached without a
/// symlink. The intentional `runtime.lock.db` swap link is separate.
fn validate_output_leaves(root: &Path) -> anyhow::Result<()> {
    let uid = nix::unistd::geteuid().as_raw();
    for (database, required) in [("app.db", true), ("history.db", false)] {
        let path = root.join(database);
        match metadata(&path)? {
            Some(meta) => owned_leaf(&path, &meta, uid)?,
            None if required => bail!("{} is missing", path.display()),
            None => {}
        }
        for suffix in ["-wal", "-shm"] {
            let leaf = patterm_staging::sidecar(&path, suffix);
            if let Some(meta) = metadata(&leaf)? {
                owned_leaf(&leaf, &meta, uid)?;
            }
        }
    }
    Ok(())
}

fn owned_leaf(path: &Path, meta: &Metadata, uid: u32) -> anyhow::Result<()> {
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != uid {
        bail!(
            "{} must be a regular, singly linked file owned by this process",
            path.display()
        );
    }
    Ok(())
}

/// A zero-length WAL beside its database, which an older pin hashed. An
/// orphan WAL is a manifest seam, not this compatibility case.
fn has_empty_non_orphan_wal(root: &Path) -> anyhow::Result<bool> {
    for (database, wal) in [("app.db", "app.db-wal"), ("history.db", "history.db-wal")] {
        let Some(database) = metadata(&root.join(database))? else {
            continue;
        };
        if !database.is_file() {
            continue;
        }
        let Some(meta) = metadata(&root.join(wal))? else {
            continue;
        };
        if meta.is_file() && meta.len() == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn names(path: &Path) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    Ok(names)
}

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn hash_entry(root: &Path, relative: &Path, hash: &mut Sha256) -> anyhow::Result<()> {
    let path = root.join(relative);
    let meta = fs::symlink_metadata(&path)?;
    field(hash, relative.as_os_str().as_bytes());
    hash.update(meta.mode().to_le_bytes());
    if meta.is_symlink() {
        field(hash, fs::read_link(path)?.as_os_str().as_bytes());
    } else if meta.is_dir() {
        for name in names(&path)? {
            hash_entry(root, &relative.join(name), hash)?;
        }
    } else if meta.is_file() {
        hash.update(meta.mtime().to_le_bytes());
        hash.update(meta.mtime_nsec().to_le_bytes());
        hash.update(meta.len().to_le_bytes());
        let mut input = BufReader::with_capacity(1 << 20, fs::File::open(&path)?);
        let mut copied = 0;
        loop {
            let bytes = input.fill_buf()?;
            if bytes.is_empty() {
                break;
            }
            hash.update(bytes);
            let len = bytes.len();
            copied += len as u64;
            input.consume(len);
        }
        let after = input.get_ref().metadata()?;
        if copied != meta.len()
            || Identity::from(&meta) != Identity::from(&after)
            || (meta.ctime(), meta.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
        {
            bail!("{} changed while hashing it", path.display());
        }
    }
    Ok(())
}
