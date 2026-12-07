//! The data directory's files (PLAN's "Importer manifest"): every entry is
//! looked up in [`manifest::FILES`]; copies keep modes and modification
//! times, symlinks stay symlinks and are never followed, and each regular
//! file is read back and checked against the source's SHA-256.

use std::io::{Read as _, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

use anyhow::{Context as _, bail};
use sha2::{Digest as _, Sha256};

use super::manifest::{self, File};
use super::report::{Report, Seam};

const CHUNK: usize = 1 << 20;
/// Room kept beyond each file for the filesystem's own writes.
const FILE_HEADROOM: u64 = 64 << 20;

/// Every entry of `source` with its plan, by relative path. Fails on an
/// entry the manifest doesn't know.
pub fn plan(source: &Path) -> anyhow::Result<Vec<(String, File)>> {
    let mut planned = Vec::new();
    let mut unknown = Vec::new();
    walk(source, "", &mut planned, &mut unknown)?;
    // A sidecar beside history.db belongs to that database; without it the
    // sidecar is an orphan and stays a named history seam. The walk already
    // enumerated history.db, so no second metadata lookup or swallowed error.
    if planned.iter().any(|(path, _)| path == "history.db") {
        for (path, plan) in &mut planned {
            if is_history_sidecar(path) {
                *plan = File::Skip;
            }
        }
    }
    if !unknown.is_empty() {
        bail!(
            "the data directory has entries the importer doesn't know: {}. \
             Add them to the import manifest before importing.",
            unknown.join(", ")
        );
    }
    Ok(planned)
}

fn walk(
    root: &Path,
    prefix: &str,
    planned: &mut Vec<(String, File)>,
    unknown: &mut Vec<String>,
) -> anyhow::Result<()> {
    let directory = root.join(prefix);
    let mut names: Vec<String> = std::fs::read_dir(&directory)
        .with_context(|| format!("reading {}", directory.display()))?
        .map(|entry| {
            entry?
                .file_name()
                .into_string()
                .map_err(|_| std::io::Error::other("a manifest entry is not valid UTF-8"))
        })
        .collect::<Result<_, _>>()?;
    names.sort();
    let default = manifest::MIXED
        .iter()
        .find(|(name, _)| *name == prefix)
        .and_then(|(_, default)| *default);
    for name in names {
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if manifest::MIXED.iter().any(|(mixed, _)| *mixed == path) {
            if !std::fs::symlink_metadata(root.join(&path))?.is_dir() {
                bail!("{} must be a real directory", root.join(&path).display());
            }
            walk(root, &path, planned, unknown)?;
        } else if let Some(plan) = manifest::file(&path).or(default) {
            planned.push((path, plan));
        } else {
            unknown.push(path);
        }
    }
    Ok(())
}

fn is_history_sidecar(path: &str) -> bool {
    matches!(path, "history.db-wal" | "history.db-shm")
}

/// Seams that hold something: each fails a real run.
pub fn seams(planned: &[(String, File)]) -> Vec<Seam> {
    planned
        .iter()
        .filter_map(|(path, plan)| match plan {
            File::Seam(owner) => Some(Seam {
                what: path.clone(),
                owner: (*owner).to_owned(),
                count: 1,
            }),
            _ => None,
        })
        .collect()
}

/// Copies every `Copy` entry into `staging`, `secrets.key` first.
pub fn copy(
    source: &Path,
    staging: &Path,
    planned: &[(String, File)],
    reserve: u64,
    report: &mut Report,
) -> anyhow::Result<()> {
    let mut copies: Vec<&String> = planned
        .iter()
        .filter(|(_, plan)| *plan == File::Copy)
        .map(|(path, _)| path)
        .collect();
    copies.sort_by_key(|path| *path != "secrets.key");
    for path in copies {
        let to = staging.join(path);
        if let Some(parent) = to.parent() {
            create_dirs(staging, parent)?;
        }
        copy_entry(&source.join(path), &to, reserve, report)
            .with_context(|| format!("copying {path}"))?;
        report.files.copied.push(path.clone());
    }
    for (path, plan) in planned {
        if *plan == File::Skip {
            report.files.skipped.push(path.clone());
        }
    }
    for (path, plan) in manifest::FILES {
        if *plan == File::Copy && !planned.iter().any(|(planned, _)| planned == path) {
            report.files.missing_optional.push((*path).to_owned());
        }
    }
    report.checks.file_hashes = true;
    Ok(())
}

/// Replaces the staged copy of the wrapped `secrets.key` with the owner's
/// exported plain key via atomic temp+rename with `0o600` permissions.
pub fn replace_secret_key(staging: &Path, key: &[u8]) -> anyhow::Result<()> {
    let path = staging.join("secrets.key");
    let tmp = patterm_history::staging::sidecar(&path, ".tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let write = (|| -> std::io::Result<()> {
        output.write_all(key)?;
        output.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = std::fs::remove_file(&tmp);
        return Err(error.into());
    }
    drop(output);
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Creates `directory` and its parents below `staging`, private.
fn create_dirs(staging: &Path, directory: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    if directory.starts_with(staging) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    Ok(())
}

fn copy_entry(from: &Path, to: &Path, reserve: u64, report: &mut Report) -> anyhow::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        report.files.symlinks += 1;
    } else if kind.is_dir() {
        std::fs::create_dir(to)?;
        let mut names: Vec<_> = std::fs::read_dir(from)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<_, _>>()?;
        names.sort();
        for name in names {
            copy_entry(&from.join(&name), &to.join(&name), reserve, report)?;
        }
        std::fs::set_permissions(
            to,
            std::fs::Permissions::from_mode(meta.permissions().mode()),
        )?;
    } else if kind.is_file() {
        patterm_history::staging::check_free(
            to,
            reserve,
            meta.len().saturating_add(FILE_HEADROOM),
        )?;
        let written = copy_file(from, to, &meta)?;
        if hash(to)? != written {
            bail!("{} doesn't match its source after copying", to.display());
        }
        report.files.regular_files += 1;
        report.files.bytes += meta.len();
    } else {
        report.files.special_skipped += 1;
    }
    Ok(())
}

/// Copies one file, returning the source's SHA-256 as it was read.
fn copy_file(from: &Path, to: &Path, meta: &std::fs::Metadata) -> anyhow::Result<[u8; 32]> {
    let mut input = std::fs::File::open(from)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(meta.permissions().mode() & 0o7777)
        .open(to)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    // The mode a umask may have narrowed, and the source's mtime.
    output.set_permissions(std::fs::Permissions::from_mode(meta.permissions().mode()))?;
    output.set_modified(meta.modified()?)?;
    output.sync_all()?;
    Ok(digest.finalize().into())
}

fn hash(path: &Path) -> anyhow::Result<[u8; 32]> {
    let mut input = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buffer[..read]);
    }
}
