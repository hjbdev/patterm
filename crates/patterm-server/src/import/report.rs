//! The import report: what happened to every table and file, and the
//! checks that passed. It holds names, IDs, counts and digests, never a
//! value.

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub source: String,
    pub target: String,
    pub rehearsal: bool,
    pub started_at: String,
    /// The phase the run ended in.
    pub phase: String,
    pub seconds: f64,
    /// Data that waits for an owner's schema, and wasn't imported. Empty
    /// unless this is a rehearsal.
    pub seams: Vec<Seam>,
    pub tables: Vec<TableOutcome>,
    /// Each transform's rows, as counted in the source beforehand and as
    /// changed: the real cutover compares them with the rehearsal's.
    pub expected_vs_actual: Vec<Expectation>,
    /// Every queued peer message the importer settled. Older verified
    /// reports predate this field.
    #[serde(default)]
    pub peer_settlements: Vec<PeerSettlement>,
    /// The bounded history import result, when history.db was staged.
    #[serde(default)]
    pub history: Option<HistoryImport>,
    /// Aggregated source-versus-staged reference joins. Older reports predate
    /// this field.
    #[serde(default)]
    pub history_joins: Vec<JoinAudit>,
    pub sealed: Vec<Sealed>,
    pub files: Files,
    pub checks: Checks,
    /// The source's TypeScript migration ledger, newest last.
    pub source_migrations: Vec<String>,
    /// The most app.db and its WAL took on disk together. App phase only;
    /// the history counters below are separate.
    #[serde(alias = "peak_staging_bytes")]
    pub app_peak_staging_bytes: u64,
    /// The most app.db's WAL took. App phase only.
    #[serde(alias = "peak_wal_bytes")]
    pub app_peak_wal_bytes: u64,
    pub discarded_staging: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Seam {
    pub what: String,
    pub owner: String,
    /// Rows, or non-empty values for a column, or entries for a file.
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableOutcome {
    pub table: String,
    pub disposition: String,
    pub source_rows: u64,
    pub target_rows: u64,
    /// How the rows were checked: `digest`, `rebuilt`, `empty` or `seam`.
    pub verified: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Expectation {
    pub what: String,
    pub expected: u64,
    pub actual: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSettlement {
    pub id: String,
    pub direction: String,
    pub attempts: i64,
    /// The status the row now has: `bounced` or `uncertain`.
    pub status: String,
}

/// The bounded result of the history crate's staged import. Counters describe
/// the history.db phase only; app.db's peaks are separate in [`Report`]. A
/// field absent in an older report means it was not measured, not zero.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct HistoryImport {
    pub conversations: u64,
    pub messages: u64,
    pub titles_redacted: u64,
    pub search_queries: u64,
    pub search_matches: u64,
    pub search_ranked: bool,
    pub search_mismatches: u64,
    pub title_documents_excluded: bool,
    pub discarded_staging: bool,
    /// The history staging's peak WAL bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_wal_bytes: Option<u64>,
    /// The most the history staging and its WAL took on disk together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_disk_bytes: Option<u64>,
    /// The published history database's final size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_bytes: Option<u64>,
}

/// Counts one source/staged logical join. `lost` is the identity-set
/// difference, so equal totals cannot hide a detached and a newly attached
/// reference. Missing source references that already pointed nowhere are
/// report-only; a reference that joined before and not after is a failure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinAudit {
    pub reference: String,
    pub source_joined: u64,
    pub source_missing: u64,
    pub staged_joined: u64,
    pub staged_missing: u64,
    pub lost: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sealed {
    pub table: String,
    pub column: String,
    /// Values sealed and opened back to their source bytes.
    pub values: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Files {
    pub copied: Vec<String>,
    pub missing_optional: Vec<String>,
    pub skipped: Vec<String>,
    pub regular_files: u64,
    pub bytes: u64,
    pub symlinks: u64,
    /// Sockets and pipes inside copied directories, which aren't copied.
    pub special_skipped: u64,
    /// The wrapped `secrets.key` was replaced in staging by an exported key.
    #[serde(default)]
    pub key_override: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Checks {
    pub integrity: bool,
    pub foreign_keys: bool,
    pub search_index: bool,
    pub search_artifacts: u64,
    /// No source secret's plaintext appears in the staged database or WAL.
    pub no_plaintext: bool,
    pub plaintext_values_checked: u64,
    pub file_hashes: bool,
}
