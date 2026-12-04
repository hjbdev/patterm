use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail, ensure};
use nix::fcntl::{FcntlArg, fcntl};
use nix::libc;
use patterm_staging::{exchange, rename_no_replace, sync_dir};
use serde::{Deserialize, Serialize};

use super::snapshot::{Identity, directory, metadata};
use super::{Marker, Verified};

pub(super) const LOCK_NAME: &str = "runtime.lock.db";
const BLOCKED: u64 = 512;

pub(super) struct SourceLock(File);

impl SourceLock {
    pub(super) fn acquire(root: &Path, create: bool) -> anyhow::Result<Self> {
        let path = root.join(LOCK_NAME);
        if let Some(meta) = metadata(&path)? {
            ensure!(meta.is_file(), "{} must be a regular file", path.display());
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        // An OFD write lock over the whole file conflicts with every SQLite
        // POSIX locking byte, even when SQLite opened the file before us.
        let range = libc::flock {
            l_type: libc::F_WRLCK as _,
            l_whence: libc::SEEK_SET as _,
            l_start: 0,
            l_len: 0,
            l_pid: 0,
        };
        fcntl(&file, FcntlArg::F_OFD_SETLK(&range)).with_context(|| {
            format!(
                "{} is in use. Stop TypeScript and its host units first",
                root.display()
            )
        })?;
        let lock = Self(file);
        lock.verify_path(root, lock.identity()?)?;
        if create {
            lock.0.sync_all()?;
            sync_dir(root)?;
        }
        Ok(lock)
    }

    pub(super) fn require_unblocked(&self) -> anyhow::Result<()> {
        ensure!(
            self.0.metadata()?.len() == 0,
            "the source runtime lock is blocked or is not an empty SQLite database"
        );
        Ok(())
    }

    fn identity(&self) -> anyhow::Result<Identity> {
        Ok(Identity::from(&self.0.metadata()?))
    }

    fn verify_path(&self, root: &Path, expected: Identity) -> anyhow::Result<()> {
        ensure!(
            self.identity()? == expected && lock_at(root)? == Some(expected),
            "{} has a different runtime lock",
            root.display()
        );
        Ok(())
    }

    fn set_blocked(&self, blocked: bool) -> anyhow::Result<()> {
        // A zero-length file is SQLite's empty database. Extending it adds
        // an invalid database header in-place, even for an already-open fd.
        self.0.set_len(if blocked { BLOCKED } else { 0 })?;
        self.0.sync_all()?;
        Ok(())
    }
}

fn lock_at(root: &Path) -> anyhow::Result<Option<Identity>> {
    let path = root.join(LOCK_NAME);
    match metadata(&path)? {
        Some(meta) if meta.is_file() => Ok(Some(Identity::from(&meta))),
        Some(_) => bail!("{} must be a regular file", path.display()),
        None => Ok(None),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Swap {
    backup: PathBuf,
    lock: Identity,
}

impl Swap {
    pub(super) fn start(
        live: &Path,
        target: &Path,
        source_lock: &SourceLock,
    ) -> anyhow::Result<Self> {
        let lock = source_lock.identity()?;
        source_lock.verify_path(live, lock)?;
        ensure!(
            source_lock.0.metadata()?.len() == 0
                && source_lock.0.metadata()?.nlink() == 1
                && metadata(&live.join("runtime.lock.db-journal"))?.is_none()
                && metadata(&live.join("runtime.lock.db-wal"))?.is_none()
                && metadata(&live.join("runtime.lock.db-shm"))?.is_none(),
            "the TypeScript runtime lock must be an empty, unaliased file without SQLite sidecars"
        );
        ensure!(
            lock_at(target)?.is_none(),
            "the verified output already has a runtime lock"
        );
        let backup = patterm_staging::sidecar(
            live,
            &format!(
                ".ts-backup-{}-{}",
                super::chrono_stamp(),
                uuid::Uuid::new_v4()
            ),
        );
        ensure!(
            metadata(&backup)?.is_none(),
            "{} already exists",
            backup.display()
        );
        check_placement(live, target)?;
        Ok(Self { backup, lock })
    }

    // Before exchange, the output can be at target or at the reserved backup
    // pathname. After exchange, that pathname holds the original source.
    fn locate<'a>(
        &'a self,
        live: &'a Path,
        target: &'a Path,
        verified: &Verified,
    ) -> anyhow::Result<(&'a Path, &'a Path)> {
        let live_tree = directory(live)?;
        let target_tree = directory(target)?;
        let backup_tree = directory(&self.backup)?;
        let source = Some(verified.source.tree);
        let output = Some(verified.output.tree);
        match (live_tree, target_tree, backup_tree) {
            (tree, candidate, None) if tree == source && candidate == output => Ok((live, target)),
            (tree, None, candidate) if tree == source && candidate == output => {
                Ok((live, &self.backup))
            }
            (tree, None, original) if tree == output && original == source => {
                Ok((&self.backup, live))
            }
            _ => bail!("the live, target and backup directories do not match the recorded swap"),
        }
    }

    pub(super) fn finish(
        &self,
        live: &Path,
        target: &Path,
        verified: &Verified,
        committed: bool,
        original_lock: Option<&SourceLock>,
    ) -> anyhow::Result<()> {
        let (source, output) = self.locate(live, target, verified)?;
        ensure!(
            parent(&self.backup)? == parent(live)? && self.backup != live && self.backup != target,
            "the backup must be a separate sibling of the live directory"
        );
        check_placement(live, if source == live { output } else { source })?;
        let output_lock = lock_at(output)?;
        if committed {
            ensure!(
                output == live && output_lock == Some(self.lock),
                "the committed swap has a different live directory or lock"
            );
            // A completed import may have been started and written to since.
            // Zero length is the final durable hand-off to server startup.
            if fs::metadata(output.join(LOCK_NAME))?.len() == 0 {
                ensure!(
                    lock_at(source)? == Some(self.lock),
                    "the backup runtime lock changed"
                );
                File::open(output.join(LOCK_NAME))?.sync_all()?;
                return Ok(());
            }
        }

        let recovered;
        let lock = if let Some(lock) = original_lock {
            lock
        } else {
            recovered = SourceLock::acquire(source, false)?;
            &recovered
        };
        lock.verify_path(source, self.lock)?;
        let lock_meta = lock.0.metadata()?;
        let length = lock_meta.len();
        ensure!(
            lock_meta.nlink() == if output_lock.is_some() { 2 } else { 1 },
            "the recorded swap lock has unexpected aliases"
        );
        ensure!(
            (output == target && length == 0)
                || (length == BLOCKED && output_lock == Some(self.lock)),
            "the recorded swap has an unexpected runtime lock"
        );
        ensure!(
            output_lock.is_none() || output_lock == Some(self.lock),
            "the verified output has an unrelated runtime lock"
        );
        if length == BLOCKED {
            let mut gate = [0; BLOCKED as usize];
            lock.0.read_exact_at(&mut gate, 0)?;
            ensure!(
                gate == [0; BLOCKED as usize],
                "the recorded startup block changed"
            );
        }
        if original_lock.is_none() {
            verified.source.verify_saved_source(source)?;
            verified.output.verify_saved_output(output)?;
        }

        if output == target {
            if output_lock.is_none() {
                fs::hard_link(source.join(LOCK_NAME), output.join(LOCK_NAME))?;
            }
            sync_dir(output)?;
            lock.set_blocked(true)?;
            rename_no_replace(target, &self.backup)?;
        }
        if source == live {
            exchange(live, &self.backup)?;
        }
        // A previous invocation may have been interrupted between a rename
        // and its fsync. Both parents must be durable before unblocking.
        sync_dir(parent(live)?)?;
        sync_dir(parent(target)?)?;
        if !committed {
            super::write_phase(
                target,
                &Marker::Swapped {
                    verified: verified.clone(),
                    swap: self.clone(),
                },
            )?;
        }
        lock.set_blocked(false)
    }
}

fn parent(path: &Path) -> anyhow::Result<&Path> {
    path.parent()
        .with_context(|| format!("{} has no parent", path.display()))
}

pub(super) fn check_placement(live: &Path, target: &Path) -> anyhow::Result<()> {
    let mount = mount_id(parent(live)?)?;
    for path in [live, parent(target)?, target] {
        if metadata(path)?.is_some() {
            ensure!(
                mount_id(path)? == mount,
                "the swap needs the live, target and backup paths on one Linux mount"
            );
        }
    }
    Ok(())
}

pub(super) fn mount_id(path: &Path) -> anyhow::Result<u64> {
    use std::os::unix::ffi::OsStrExt as _;

    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
    // Unlike st_dev, the mount ID also distinguishes bind mounts, across
    // which no rename is possible even on the same filesystem.
    // SAFETY: name is NUL-terminated and stat points to writable storage.
    let result = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("checking mount for {}", path.display()));
    }
    // SAFETY: statx initialised the structure on success.
    let stat = unsafe { stat.assume_init() };
    ensure!(
        stat.stx_mask & libc::STATX_MNT_ID != 0,
        "could not identify the mount for {}",
        path.display()
    );
    Ok(stat.stx_mnt_id)
}
