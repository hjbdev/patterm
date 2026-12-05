//! Swaps a verified import directory into the live location on the same
//! filesystem, keeping an untouched `.ts-backup-*` sibling on disk.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail, ensure};

/// Moves `live` aside to a fresh `<live>.ts-backup-<YYYYMMDD-HHMMSS>` sibling
/// and renames `target` to `live` on the same filesystem. If the second rename
/// fails, attempts to roll back `backup -> live` before returning the error.
pub fn swap_live(live: &Path, target: &Path) -> anyhow::Result<PathBuf> {
    let live_parent = live
        .parent()
        .context("live directory has no parent")?;
    let target_parent = target
        .parent()
        .context("target directory has no parent")?;
    let live_dev = std::fs::metadata(live_parent)
        .with_context(|| format!("reading {}", live_parent.display()))?
        .dev();
    let target_dev = std::fs::metadata(target_parent)
        .with_context(|| format!("reading {}", target_parent.display()))?
        .dev();
    ensure!(
        live_dev == target_dev,
        "live ({}) and target ({}) must be on the same filesystem for --swap",
        live.display(),
        target.display()
    );

    let base = patterm_history::staging::sidecar(live, &format!(".ts-backup-{}", stamp()));
    let mut backup = base.clone();
    let mut suffix = 1u32;
    while std::fs::symlink_metadata(&backup).is_ok() {
        backup = patterm_history::staging::sidecar(&base, &format!("-{suffix}"));
        suffix += 1;
    }

    std::fs::rename(live, &backup)
        .with_context(|| format!("moving {} to {}", live.display(), backup.display()))?;
    if let Err(error) = std::fs::rename(target, live) {
        if let Err(rollback) = std::fs::rename(&backup, live) {
            bail!(
                "moving {} to {} failed ({error}); rollback also failed ({rollback})",
                target.display(),
                live.display()
            );
        }
        return Err(error).with_context(|| {
            format!("moving {} to {} failed", target.display(), live.display())
        });
    }
    Ok(backup)
}

fn stamp() -> String {
    crate::time::now_iso()
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .enumerate()
        .flat_map(|(i, c)| (i == 8).then_some('-').into_iter().chain([c]))
        .collect()
}
