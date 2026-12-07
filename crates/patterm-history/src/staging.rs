//! Shared SQLite staging primitives and disk-space guards for importers.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, TypeInfo, ValueRef};

use crate::{Error, Result};

/// `<path><suffix>`, such as `history.db-wal` or `data.partial`.
pub fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Free bytes available to an unprivileged writer on the filesystem holding
/// `path` (or its existing parent directory).
pub fn free_bytes(path: &Path) -> Result<u64> {
    let probe = if path.exists() {
        path
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    };
    let stats = nix::sys::statvfs::statvfs(probe)
        .map_err(|error| Error::Verification(format!("statvfs failed: {error}")))?;
    #[allow(
        clippy::useless_conversion,
        reason = "statvfs counters are narrower than u64 on some Unix targets"
    )]
    Ok(u64::from(stats.blocks_available()) * u64::from(stats.fragment_size()))
}

/// Fails unless the disk holds `reserve` plus `headroom`.
pub fn check_free(path: &Path, reserve: u64, headroom: u64) -> Result<()> {
    let free = free_bytes(path)?;
    let needed = reserve.saturating_add(headroom);
    if free < needed {
        return Err(Error::Verification(format!(
            "only {free} bytes of disk left, and the import needs {needed} free"
        )));
    }
    Ok(())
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
pub fn cells(row: &SqliteRow) -> std::result::Result<Vec<Cell>, sqlx::Error> {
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
