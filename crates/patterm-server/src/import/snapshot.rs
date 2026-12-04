use std::fs::{self, Metadata};
use std::io::{BufRead as _, BufReader};
use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};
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
        let tree = directory(root)?.with_context(|| format!("{} is missing", root.display()))?;
        let mut hash = Sha256::new();
        if source {
            // Pin import inputs, including WAL bytes. A read-only SQLite
            // connection may still change the shared-memory coordination file.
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
                if (database || database_sidecar)
                    && !fs::symlink_metadata(root.join(path))?.is_file()
                {
                    bail!(
                        "{} must be a regular database file",
                        root.join(path).display()
                    );
                }
                if database || matches!(plan, File::Copy | File::Seam(_)) {
                    hash_entry(root, path, &mut hash)?;
                }
            }
        } else {
            for name in names(root)? {
                if name != LOCK_NAME {
                    hash_entry(root, Path::new(&name), &mut hash)?;
                }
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
