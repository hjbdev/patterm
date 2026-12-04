//! What the importer does with every table and file of a TypeScript data
//! directory (IMPORT.md, DISPOSITION.md, PLAN's "Importer manifest").
//!
//! Coverage is checked against these lists, never inferred: a source table
//! or column with no entry here fails every run, so a TypeScript schema
//! change can't be dropped by accident. A *seam* is data whose Rust home
//! hasn't merged yet. An empty seam is fine; one holding data fails the run
//! unless it is a rehearsal, which reports it instead. When a seam's table
//! lands in the Rust schema the run fails until its entry here is filled
//! in.

/// What happens to one `app.db` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    /// Copied row for row; every value keeps its bytes and storage class.
    Carry,
    /// Copied, with the named transform applied to each row as it is read.
    Transform(Transform),
    /// Not copied: rebuilt from content (search) or by the server.
    Rebuild,
    /// Legacy and expected empty. Rows fail every run.
    DropIfEmpty,
    /// Waits for the named owner's schema.
    Seam(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    /// Running processes are marked exited, as after a reboot.
    ExitProcesses,
    /// Open sessions get `exited_at`, as after a reboot.
    CloseSessions,
    /// The secret columns are sealed by the vault.
    SealMcpServers,
    SealMcpCredentials,
}

const M4_PART_2: &str = "M4 part 2 (patterm/rr-m4-sessions)";
const PAIRING: &str = "pairing (patterm/rr-m7-pairing)";
const USAGE: &str = "usage (patterm/rr-m7-usage)";
const ROUTINES: &str = "routines (patterm/rr-m7-routines)";
const UNASSIGNED: &str = "no branch yet (M7)";

/// Every `app.db` table the TypeScript schema has, by name.
pub const TABLES: &[(&str, Table)] = &[
    ("app_artifacts_fts", Table::Rebuild),
    ("app_artifacts_fts_config", Table::Rebuild),
    ("app_artifacts_fts_content", Table::Rebuild),
    ("app_artifacts_fts_data", Table::Rebuild),
    ("app_artifacts_fts_docsize", Table::Rebuild),
    ("app_artifacts_fts_idx", Table::Rebuild),
    ("app_artifacts_fts_rows", Table::Rebuild),
    ("assistant_inbox", Table::Seam(UNASSIGNED)),
    ("assistant_memory", Table::Carry),
    ("auto_summary_enrollments", Table::Seam(UNASSIGNED)),
    ("auto_summary_memory", Table::Seam(UNASSIGNED)),
    ("auto_summary_usage", Table::Seam(USAGE)),
    ("conversation_deletions", Table::DropIfEmpty),
    ("conversation_import_batches", Table::DropIfEmpty),
    ("conversation_import_files", Table::DropIfEmpty),
    ("conversation_import_sources", Table::Seam(USAGE)),
    ("conversation_import_watermarks", Table::DropIfEmpty),
    ("conversation_messages", Table::DropIfEmpty),
    ("conversations", Table::DropIfEmpty),
    ("decisions", Table::Carry),
    ("diff_snapshots", Table::DropIfEmpty),
    ("external_references", Table::Carry),
    ("figure_templates", Table::Carry),
    // Rediscovered on the host the server runs on.
    ("harness_installations", Table::Rebuild),
    ("harness_rate_limit_readings", Table::Seam(USAGE)),
    ("harness_rate_limits", Table::Seam(USAGE)),
    ("host_identity", Table::Seam(PAIRING)),
    ("integrated_held_prompts", Table::Seam(M4_PART_2)),
    ("integrated_submissions", Table::Seam(M4_PART_2)),
    (
        "mcp_server_credentials",
        Table::Transform(Transform::SealMcpCredentials),
    ),
    ("mcp_servers", Table::Transform(Transform::SealMcpServers)),
    ("mcp_tool_permissions", Table::Carry),
    ("memory_review_marks", Table::Carry),
    // The source ledger goes into the report.
    ("migrations", Table::Rebuild),
    ("notifications", Table::Seam(M4_PART_2)),
    ("opencode_pending_prompts", Table::Seam(M4_PART_2)),
    ("paired_hosts", Table::Seam(PAIRING)),
    ("peer_grants", Table::Seam(PAIRING)),
    ("peer_messages", Table::Seam(PAIRING)),
    ("processes", Table::Transform(Transform::ExitProcesses)),
    ("project_links", Table::Seam(PAIRING)),
    ("projects", Table::Carry),
    ("push_subscriptions", Table::Seam(UNASSIGNED)),
    ("rendered_figures", Table::Carry),
    ("revisions", Table::DropIfEmpty),
    ("routine_runs", Table::Seam(ROUTINES)),
    ("routines", Table::Seam(ROUTINES)),
    // Deadlines and host-qualified watches as they are; the server settles
    // overdue ones once, on start.
    ("runtime_timers", Table::Carry),
    ("scratchpad_references", Table::Carry),
    ("scratchpads", Table::Carry),
    ("session_references", Table::Carry),
    ("session_scratchpads", Table::Carry),
    // Sealed by TypeScript for the bare record ID; carried byte for byte
    // with `secrets.key`.
    ("session_secrets", Table::Carry),
    ("session_worktrees", Table::Carry),
    ("sessions", Table::Transform(Transform::CloseSessions)),
    // Unknown keys are kept. The search version is rewritten by the rebuild.
    ("settings", Table::Carry),
    ("sqlite_sequence", Table::Rebuild),
    ("sqlite_stat1", Table::Rebuild),
    ("timeline_events", Table::Carry),
    ("todo_assignments", Table::Carry),
    ("todo_dependencies", Table::Carry),
    // Leases of ended owners are released by the server when it starts.
    ("todo_leases", Table::Carry),
    ("todo_references", Table::Carry),
    ("todos", Table::Carry),
    ("worktrees", Table::Carry),
];

/// Source columns the Rust schema doesn't have yet, by table. Each is a
/// seam: empty (null, or its declared default) everywhere is fine.
pub const SEAM_COLUMNS: &[(&str, &[&str], &str)] = &[
    ("projects", &["snoozed_until"], UNASSIGNED),
    (
        "processes",
        &[
            "asking",
            "background_tasks",
            "cache_compaction",
            "cache_compaction_notice",
            "cache_idle_since",
            "close_request_summary",
            "close_requested_at",
            "goal_status",
            "turn_started_at",
        ],
        M4_PART_2,
    ),
    (
        "processes",
        &[
            "auto_status",
            "auto_summary",
            "auto_summary_at",
            "auto_summary_coverage",
            "auto_summary_model",
            "auto_summary_provider",
            "snooze_reminder",
            "snoozed_at",
        ],
        UNASSIGNED,
    ),
    (
        "sessions",
        &[
            "created_by_actor",
            "interface_mode",
            "last_summary",
            "model",
            "reasoning",
            "resume_id",
            "resume_status",
            "resumed_from_session_id",
            // Typed launch state recovered from `processes.argv` lands here
            // (IMPORT.md, "Transforms").
            "runtime_state",
            "service_tier",
            "title_set_by_user",
        ],
        M4_PART_2,
    ),
];

/// Rows a rebuild rewrites, by table, key column and key: they are left out
/// of both sides of the table's digest and count.
pub const DERIVED_ROWS: &[(&str, &str, &str)] =
    &[("settings", "key", "search.app_artifacts_fts.version")];

pub fn table(name: &str) -> Option<Table> {
    TABLES
        .iter()
        .find(|(table, _)| *table == name)
        .map(|(_, plan)| *plan)
}

pub fn seam_column(table: &str, column: &str) -> Option<&'static str> {
    SEAM_COLUMNS
        .iter()
        .find(|(name, columns, _)| *name == table && columns.contains(&column))
        .map(|(_, _, owner)| *owner)
}

/// What happens to one entry of the data directory, by path relative to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    /// Copied (a directory recursively) and checked by SHA-256.
    Copy,
    /// A database the importer reads and writes itself.
    Database,
    /// Known and deliberately not copied.
    Skip,
    /// Waits for the named owner. Never copied.
    Seam(&'static str),
}

/// Every top-level entry, and the entries of the directories listed in
/// [`MIXED`]. Optional entries may be missing.
pub const FILES: &[(&str, File)] = &[
    ("server-access.json", File::Copy),
    ("push-vapid.json", File::Copy),
    // Copied first: sealed values bind to it.
    ("secrets.key", File::Copy),
    ("opencode-bridge-token", File::Copy),
    ("secret-proxy.json", File::Copy),
    ("mcp-proxy.json", File::Copy),
    ("personal", File::Copy),
    ("assistant", File::Copy),
    ("bots", File::Copy),
    ("routines", File::Copy),
    ("transcript-images", File::Copy),
    ("figure-videos", File::Copy),
    ("uploads", File::Copy),
    ("browser/chrome", File::Copy),
    ("browser/profiles", File::Copy),
    ("models", File::Copy),
    ("harness/claude/quiet-replies", File::Copy),
    ("harness/acp/settings", File::Copy),
    ("archives", File::Copy),
    ("app.db", File::Database),
    (
        "history.db",
        File::Seam("the history importer (patterm/rr-m8-history-import)"),
    ),
    // Sealed into the vault by the bots' owner; the plaintext file is never
    // copied.
    (
        "discord-tokens.json",
        File::Seam("Discord bots, no branch yet (M7)"),
    ),
    ("app.db-wal", File::Skip),
    ("app.db-shm", File::Skip),
    ("history.db-wal", File::Skip),
    ("history.db-shm", File::Skip),
    ("runtime.lock.db", File::Skip),
    ("runtime.lock.db-journal", File::Skip),
    ("mcp.sock", File::Skip),
    ("terminal-hosts", File::Skip),
    ("runtime", File::Skip),
    ("debug.log", File::Skip),
    ("backups", File::Skip),
    ("feed-images", File::Skip),
];

/// Directories whose entries are listed one by one. Under `harness`,
/// anything not listed is per-session state, which is not copied.
pub const MIXED: &[(&str, Option<File>)] = &[
    ("browser", None),
    ("harness", Some(File::Skip)),
    ("harness/claude", Some(File::Skip)),
    ("harness/acp", Some(File::Skip)),
];

pub fn file(path: &str) -> Option<File> {
    FILES
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, plan)| *plan)
}
