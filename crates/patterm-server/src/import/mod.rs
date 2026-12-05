//! `patterm-server import`: turns a stopped TypeScript data directory into
//! a Rust one (PLAN M8 steps 4–5, IMPORT.md).
//!
pub mod app;
pub mod files;
mod joins;
mod legacy;
pub mod manifest;
pub mod report;
mod snapshot;
mod swap;

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, bail, ensure};
use laravel::db::sqlx::sqlite::SqliteConnection;
use laravel::db::sqlx::{self, Connection as _};
use patterm_staging::{phase_path, read_phase, rename_no_replace, sidecar, write_phase};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use snapshot::{Identity, Snapshot, directory, metadata};
use swap::{LOCK_NAME, SourceLock, Swap};

use crate::access::ServerAccess;
use crate::config::ServerConfig;
use crate::secrets::vault::Vault;
use report::Report;

/// Search artifacts per transaction in the staged rebuild.
const SEARCH_BATCH: usize = 512;

#[derive(Clone, Debug)]
pub struct Options {
    pub source: PathBuf,
    pub target: PathBuf,
    /// The data directory a server would use, which only `--cutover
    /// --ts-stopped` may touch.
    pub live: PathBuf,
    /// Free disk the import never eats into.
    pub reserve_bytes: u64,
    /// Report seams instead of failing on them. A rehearsal is never
    /// swapped in.
    pub rehearsal: bool,
    pub cutover: bool,
    pub ts_stopped: bool,
    pub swap: bool,
    /// The owner's exported plain `secrets.key`, replacing the source's
    /// Electron-wrapped copy in staging only.
    pub secrets_key: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum Marker {
    Staging {
        source: PathBuf,
        source_tree: Identity,
        tree: Identity,
        owner: String,
    },
    Verified {
        verified: Verified,
    },
    Published {
        verified: Verified,
    },
    Swapping {
        verified: Verified,
        swap: Swap,
    },
    Swapped {
        verified: Verified,
        swap: Swap,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Verified {
    source_path: PathBuf,
    source: Snapshot,
    output: Snapshot,
    report_hash: [u8; 32],
    /// The exact exported key bytes and file identity a build consumed.
    #[serde(default)]
    secrets_key: Option<KeyPin>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeyPin {
    identity: Identity,
    digest: [u8; 32],
}

struct KeyOverride {
    pin: KeyPin,
    bytes: Vec<u8>,
}

const OWNER_FILE: &str = ".import-owner";

pub async fn run(options: Options) -> anyhow::Result<Report> {
    let started = Instant::now();
    let source = fs::canonicalize(&options.source)?;
    let target = resolve(&options.target)?;
    let live_path = resolve(&options.live).or_else(|_| std::path::absolute(&options.live))?;
    let live = fs::canonicalize(&live_path).unwrap_or_else(|_| live_path.clone());
    check_flags(&options, &source, &target, &live)?;
    ensure!(
        !options.swap || live_path == live,
        "an atomic swap requires the live pathname to be a real directory"
    );

    let partial = sidecar(&target, ".partial");
    let phase = phase_path(&target);
    let lock = sidecar(&target, ".import-lock");
    let report_path = report_path(&target);
    let phase_next = sidecar(&phase, ".next");
    let source_tree = directory(&source)?.context("SOURCE must be a directory")?;
    for path in [&target, &partial] {
        ensure!(
            !directories_overlap(&source, path)?,
            "SOURCE overlaps {}",
            path.display()
        );
    }
    for path in [&lock, &phase, &phase_next, &report_path] {
        ensure!(
            !paths_overlap(&source, path),
            "SOURCE overlaps {}",
            path.display()
        );
        check_sidecar(path)?;
    }
    ensure!(
        options.cutover && options.ts_stopped || !directories_overlap(&partial, &live)?,
        "{} overlaps the live data directory",
        partial.display()
    );

    if options.swap {
        swap::check_placement(&live, &target)?;
    }
    let _lock = patterm_staging::lock(&target)?;
    let marker = read_phase::<Marker>(&target)?;
    let report = match marker {
        Some(Marker::Swapping { verified, swap }) => {
            finish_swap(&options, &source, &target, &live, &verified, &swap, false)?
        }
        Some(Marker::Swapped { verified, swap }) => {
            finish_swap(&options, &source, &target, &live, &verified, &swap, true)?
        }
        marker => {
            let fresh = marker.is_none();
            let verified_state = match &marker {
                Some(Marker::Verified { verified } | Marker::Published { verified }) => {
                    Some(verified)
                }
                _ => None,
            };
            if let Some(verified) = verified_state {
                ensure!(
                    verified.source_path == source && verified.source.tree == source_tree,
                    "SOURCE does not match the recorded import"
                );
            }
            if let Some(Marker::Staging {
                source: staged_source,
                source_tree: staged_tree,
                ..
            }) = &marker
            {
                ensure!(
                    *staged_source == source && *staged_tree == source_tree,
                    "SOURCE does not own this staging"
                );
            }
            if fresh {
                ensure!(
                    metadata(&partial)?.is_none(),
                    "{} is unowned staging",
                    partial.display()
                );
                ensure!(
                    metadata(&report_path)?.is_none(),
                    "{} already exists",
                    report_path.display()
                );
            }
            if verified_state.is_none() {
                ensure!(
                    directory(&target)?.is_none(),
                    "{} already exists",
                    target.display()
                );
            }
            let source_lock = SourceLock::acquire(&source, fresh)?;
            source_lock.require_unblocked()?;
            let key_override = read_key_override(options.secrets_key.as_deref(), &source)?;
            let published = matches!(&marker, Some(Marker::Published { .. }));
            let reusing = verified_state.is_some();
            let (verified, report) = if let Some(verified) = verified_state {
                match (&verified.secrets_key, key_override.as_ref()) {
                    (None, None) => {}
                    (Some(pin), Some(current)) if *pin == current.pin => {}
                    (Some(_), None) => bail!(
                        "this output was built with an exported secrets key; pass --secrets-key FILE"
                    ),
                    (None, Some(_)) => bail!(
                        "the recorded output was not built with an exported secrets key; use a fresh TARGET"
                    ),
                    (Some(_), Some(_)) => {
                        bail!("the exported secrets key changed since the recorded import")
                    }
                }
                // A marker written before a file became a seam could otherwise
                // be reused on its old fingerprint. The source lock now keeps
                // the cooperating runtime out through both this check and the
                // digest. Rehearsal reuse keeps its old behaviour.
                if !options.rehearsal {
                    let seams = files::seams(&files::plan(&source)?);
                    refuse_seams(&options, &seams)?;
                }
                verified.source.verify_saved_source(&source)?;
                let report = load_report(&target, verified)?;
                if !options.rehearsal && !report.seams.is_empty() {
                    bail!(
                        "the stored report records data that wasn't imported:\n- {}\n\
                         Use a fresh TARGET rather than reusing this output.",
                        report
                            .seams
                            .iter()
                            .map(|seam| format!("{} ({}, {})", seam.what, seam.count, seam.owner))
                            .collect::<Vec<_>>()
                            .join("\n- ")
                    );
                }
                // The source lock is held. Re-run the hard Focus source
                // checks on the authenticated source as well as on the
                // stored report/seams: an older Verified/Published marker
                // predates those checks.
                let mut source_db =
                    SqliteConnection::connect_with(&app::read_only(&source.join("app.db")))
                        .await
                        .with_context(|| {
                            format!("opening {} read-only", source.join("app.db").display())
                        })?;
                let source_sequence = app::assistant_inbox_sequence(&mut source_db).await?;
                let focus = app::focus_problems(&mut source_db).await?;
                source_db.close().await?;
                if !focus.is_empty() {
                    bail!(
                        "the source has unsafe Focus data that the stored import didn't check:\n- {}\n\
                         Refusing to reuse this output; keep the source and report for inspection.",
                        focus.join("\n- ")
                    );
                }
                if source_sequence > 0 {
                    // A prior Verified/Published output may predate the
                    // assistant_inbox high-water carry. The stored report
                    // must prove the Carry digest and its equal counts, and
                    // its sequence expectation must cover the source.
                    let outcome = report
                        .tables
                        .iter()
                        .find(|outcome| outcome.table == "assistant_inbox")
                        .filter(|outcome| {
                            outcome.disposition == "Carry"
                                && outcome.verified == "digest"
                                && outcome.source_rows == outcome.target_rows
                        });
                    let expectation = report.expected_vs_actual.iter().find(|expectation| {
                        expectation.what == app::ASSISTANT_INBOX_SEQUENCE_EXPECTATION
                    });
                    let source_sequence_u64 = u64::try_from(source_sequence).unwrap_or(u64::MAX);
                    let covers = expectation.is_some_and(|expectation| {
                        expectation.expected >= source_sequence_u64
                            && expectation.actual >= source_sequence_u64
                    });
                    if outcome.is_none() || !covers {
                        bail!(
                            "the stored report doesn't prove the source's assistant_inbox \
                             high-water ({source_sequence}); refusing to reuse it. \
                             Use a fresh TARGET instead."
                        );
                    }
                }
                (verified.clone(), report)
            } else {
                build(
                    &options,
                    &source,
                    &target,
                    &partial,
                    marker,
                    key_override.as_ref(),
                )
                .await?
            };
            let output = match (directory(&partial)?, directory(&target)?) {
                (Some(tree), None) if !published && tree == verified.output.tree => &partial,
                (None, Some(tree)) if tree == verified.output.tree => &target,
                _ => bail!("the staging and target directories do not match the verified import"),
            };
            ensure!(
                metadata(&output.join(LOCK_NAME))?.is_none(),
                "the verified output already has a runtime lock"
            );
            if reusing {
                verified.output.verify_saved_output(output)?;
            }
            if !published {
                if output == &partial {
                    rename_no_replace(&partial, &target)?;
                }
                // Also makes a publish inferred on retry durable before recording it.
                patterm_staging::sync_dir(target.parent().context("TARGET has no parent")?)?;
                write_phase(
                    &target,
                    &Marker::Published {
                        verified: verified.clone(),
                    },
                )?;
            }
            if options.swap {
                ensure!(
                    !report.rehearsal && report.seams.is_empty(),
                    "a rehearsal can't be swapped in"
                );
                let swap = Swap::start(&live, &target, &source_lock)?;
                write_phase(
                    &target,
                    &Marker::Swapping {
                        verified: verified.clone(),
                        swap: swap.clone(),
                    },
                )?;
                swap.finish(&live, &target, &verified, false, Some(&source_lock))?;
            }
            report
        }
    };
    Ok(Report {
        phase: if options.swap { "swapped" } else { "published" }.into(),
        seconds: started.elapsed().as_secs_f64(),
        ..report
    })
}

fn finish_swap(
    options: &Options,
    source: &Path,
    target: &Path,
    live: &Path,
    verified: &Verified,
    swap: &Swap,
    committed: bool,
) -> anyhow::Result<Report> {
    ensure!(
        options.swap && verified.source_path == source,
        "finish the recorded swap with the original SOURCE and --cutover --ts-stopped --swap"
    );
    let report = load_report(target, verified)?;
    swap.finish(live, target, verified, committed, None)?;
    Ok(report)
}

/// Canonicalise the parent while preserving a possibly absent leaf.
fn resolve(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        bail!("{} has no parent directory", path.display());
    };
    let parent =
        fs::canonicalize(parent).with_context(|| format!("reading {}", parent.display()))?;
    Ok(parent.join(name))
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn directories_overlap(left: &Path, right: &Path) -> anyhow::Result<bool> {
    if paths_overlap(left, right) {
        return Ok(true);
    }
    for (root, child) in [(left, right), (right, left)] {
        if let Some(tree) = directory(root)? {
            for ancestor in child.ancestors() {
                if directory(ancestor)? == Some(tree) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn check_sidecar(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    if let Some(meta) = metadata(path)? {
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "{} must be a regular, unaliased file",
            path.display()
        );
    }
    Ok(())
}

fn check_flags(options: &Options, source: &Path, target: &Path, live: &Path) -> anyhow::Result<()> {
    let cutover = options.cutover && options.ts_stopped;
    ensure!(
        !options.swap || (cutover && !options.rehearsal),
        "--swap needs --cutover and --ts-stopped and can't be used with --rehearsal"
    );
    if !cutover && (directories_overlap(source, live)? || directories_overlap(target, live)?) {
        bail!(
            "{} is the live data directory. Import from a copy, or follow the M8 runbook, which passes --cutover --ts-stopped",
            live.display()
        );
    }
    ensure!(
        !options.swap || source == live,
        "SOURCE must be the live directory for --swap"
    );
    Ok(())
}

fn read_key_override(path: Option<&Path>, source: &Path) -> anyhow::Result<Option<KeyOverride>> {
    let source_key = source.join("secrets.key");
    let Some(path) = path else {
        if crate::secrets::vault::is_wrapped(&source_key)? == Some(true) {
            bail!(
                "SOURCE has an Electron-wrapped secrets.key; export it with \
                 scripts/release/export-secrets-key.cjs and pass --secrets-key FILE"
            );
        }
        return Ok(None);
    };
    match crate::secrets::vault::is_wrapped(&source_key)? {
        Some(true) => {}
        Some(false) => bail!("SOURCE already has a plain secrets.key; omit --secrets-key"),
        None => bail!("SOURCE has no secrets.key for an exported key to replace"),
    }
    let path = resolve(path)?;
    ensure!(
        !path.starts_with(source),
        "keep the exported key outside SOURCE"
    );
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
        .with_context(|| format!("opening the exported key {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "the exported key must be a regular, unaliased file"
    );
    ensure!(
        meta.uid() == nix::unistd::geteuid().as_raw(),
        "the exported key must be owned by this user"
    );
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "the exported key must not be group- or other-accessible"
    );
    ensure!(
        meta.len() <= 4096,
        "the exported key file is larger than 4096 bytes"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    (&mut file).take(4097).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len(),
        "the exported key changed while reading"
    );
    crate::secrets::vault::check_plain_key_file(&bytes)
        .map_err(|error| anyhow::anyhow!("the exported key is invalid: {error}"))?;
    Ok(Some(KeyOverride {
        pin: KeyPin {
            identity: Identity::from(&meta),
            digest: Sha256::digest(&bytes).into(),
        },
        bytes,
    }))
}

async fn build(
    options: &Options,
    source: &Path,
    target: &Path,
    partial: &Path,
    marker: Option<Marker>,
    key_override: Option<&KeyOverride>,
) -> anyhow::Result<(Verified, Report)> {
    let snapshot = Snapshot::capture(source, true)?;
    let mut report = Report {
        source: source.display().to_string(),
        target: target.display().to_string(),
        rehearsal: options.rehearsal,
        started_at: crate::time::now_iso(),
        ..Report::default()
    };
    if let Some(Marker::Staging { tree, owner, .. }) = marker {
        ensure!(
            directory(partial)? == Some(tree)
                && metadata(&partial.join(OWNER_FILE))?.is_some_and(|meta| meta.is_file())
                && fs::read_to_string(partial.join(OWNER_FILE))? == owner,
            "{} is not the staging directory owned by this marker",
            partial.display()
        );
        clear_staging(partial)?;
        report.discarded_staging = true;
    } else {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new().mode(0o700).create(partial)?;
        let owner = uuid::Uuid::new_v4().to_string();
        use std::io::Write as _;
        let mut token = fs::File::create_new(partial.join(OWNER_FILE))?;
        token.write_all(owner.as_bytes())?;
        token.sync_all()?;
        let tree = directory(partial)?.context("created staging directory disappeared")?;
        patterm_staging::sync_dir(partial)?;
        write_phase(
            target,
            &Marker::Staging {
                source: source.to_owned(),
                source_tree: snapshot.tree,
                tree,
                owner,
            },
        )?;
    }

    if let Err(error) = stage(options, source, partial, key_override, &mut report).await {
        // Keep ownership available for a retry, with the partial files cleared.
        if let Err(cleanup) = clear_staging(partial) {
            return Err(error.context(format!("could not clear staging: {cleanup:#}")));
        }
        return Err(error);
    }
    snapshot.verify(source, true)?;
    let verified = Verified {
        source_path: source.to_owned(),
        source: snapshot,
        output: Snapshot::capture(partial, false)?,
        report_hash: write_report(target, &report)?,
        secrets_key: key_override.map(|key| key.pin.clone()),
    };
    write_phase(
        target,
        &Marker::Verified {
            verified: verified.clone(),
        },
    )?;
    Ok((verified, report))
}

fn clear_staging(partial: &Path) -> anyhow::Result<()> {
    let mount = swap::mount_id(partial.parent().context("staging has no parent")?)?;
    check_staging_mount(partial, mount)?;
    widen_owned_directories(partial)?;
    for entry in fs::read_dir(partial)? {
        let entry = entry?;
        if entry.file_name() == OWNER_FILE {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Copied directories keep their source's modes, so an interrupted copy can
/// leave a read-only directory that `remove_dir_all` cannot empty. Add the
/// owner's write and search bits to real directories only, inside the staging
/// directory already proved to be ours. O_NOFOLLOW refuses a symlink rather
/// than changing whatever it points at, and the mount guard has already
/// covered every directory here.
fn widen_owned_directories(directory: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY)
        .open(directory)?;
    let mode = handle.metadata()?.permissions().mode();
    if mode & 0o700 != 0o700 {
        handle.set_permissions(fs::Permissions::from_mode(mode | 0o700))?;
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            children.push(entry.path());
        }
    }
    for child in children {
        widen_owned_directories(&child)?;
    }
    Ok(())
}

fn check_staging_mount(path: &Path, mount: u64) -> anyhow::Result<()> {
    ensure!(
        swap::mount_id(path)? == mount,
        "{} is on a different mount from its staging parent",
        path.display()
    );
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            check_staging_mount(&entry.path(), mount)?;
        }
    }
    Ok(())
}

/// Fails a real run on data whose owner's import handling hasn't merged.
fn refuse_seams(options: &Options, seams: &[report::Seam]) -> anyhow::Result<()> {
    if seams.is_empty() || options.rehearsal {
        return Ok(());
    }
    bail!(
        "data waits for an owner's import transform, so it can't be imported yet:\n- {}\n\
         Run with --rehearsal to report it and import the rest.",
        seams
            .iter()
            .map(|seam| format!("{} ({}, {})", seam.what, seam.count, seam.owner))
            .collect::<Vec<_>>()
            .join("\n- ")
    );
}

async fn stage(
    options: &Options,
    source: &Path,
    partial: &Path,
    key_override: Option<&KeyOverride>,
    report: &mut Report,
) -> anyhow::Result<()> {
    patterm_staging::check_free(partial, options.reserve_bytes, app::WRITE_HEADROOM)?;
    let planned = files::plan(source)?;
    let source_db = source.join("app.db");
    let mut source_app = SqliteConnection::connect_with(&app::read_only(&source_db))
        .await
        .with_context(|| format!("opening {} read-only", source_db.display()))?;

    // The Rust schema, by the server's own migrations.
    let application = staging_application(partial)?;
    application
        .boot()
        .await
        .map_err(|error| anyhow::anyhow!("booting the staging application: {error:#}"))?;
    let migrations = crate::database::migrations();
    application
        .scope(async || crate::database::migrate(&migrations).await)
        .await
        .map_err(|error| anyhow::anyhow!("migrating the staged app.db: {error:#}"))?;

    let vault = Vault::new(partial.join("secrets.key"));
    let now = crate::time::now_iso();
    let mut import = app::Import::new(
        &mut source_app,
        partial.to_owned(),
        &vault,
        now,
        options.reserve_bytes,
        report,
    );
    let plan = import.preflight().await?;
    let mut seams: Vec<report::Seam> = plan.seams().to_vec();
    seams.extend(files::seams(&planned));
    refuse_seams(options, &seams)?;
    files::copy(
        source,
        partial,
        &planned,
        options.reserve_bytes,
        import.report,
    )?;
    if let Some(key_override) = key_override {
        files::replace_secret_key(partial, &key_override.bytes)?;
        import.report.files.key_override = true;
    }
    import.copy(&plan).await?;
    import.authenticate_carried().await?;
    import
        .seal_discord_tokens(&source.join("discord-tokens.json"))
        .await?;
    let artifacts = application
        .scope(async || crate::search::rebuild_index_in_batches(SEARCH_BATCH).await)
        .await
        .map_err(|error| anyhow::anyhow!("rebuilding app search: {error:#}"))?;
    application
        .resolve::<laravel::db::DatabaseManager>()
        .await
        .shutdown()
        .await;
    import.verify(plan).await?;
    if import.report.checks.search_artifacts != artifacts as u64 {
        bail!(
            "app search indexed {artifacts} artifacts, but {} are mapped",
            import.report.checks.search_artifacts
        );
    }
    drop(import);
    let history_source = source.join("history.db");
    let mut history_joins = Vec::new();
    report.history = if metadata(&history_source)?.is_some() {
        let known_values = staged_known_values(partial, &vault).await?;
        let imported = patterm_history::import_with_known_values(
            &history_source,
            &partial.join("history.db"),
            options.reserve_bytes,
            &known_values,
        )
        .await
        .map_err(|error| anyhow::anyhow!("importing history.db: {error}"))?;
        let _ = fs::remove_file(partial.join("history.db.import-lock"));
        let rows = &imported.rows;
        let summary = report::HistoryImport {
            conversations: rows.get("conversations").copied().unwrap_or(0),
            messages: rows.get("conversation_messages").copied().unwrap_or(0),
            titles_redacted: imported.titles_redacted,
            search_queries: imported.search.queries as u64,
            search_matches: imported.search.matches,
            search_ranked: imported.search.ranked,
            search_mismatches: imported.search.mismatches.len() as u64,
            title_documents_excluded: imported.search.title_documents_excluded,
            discarded_staging: imported.discarded_staging,
            peak_wal_bytes: Some(imported.peak_wal_bytes),
            peak_disk_bytes: Some(imported.peak_disk_bytes),
            database_bytes: Some(imported.database_bytes),
        };
        history_joins = joins::audit(&mut source_app, &history_source, partial).await?;
        if let Some(lost) = history_joins.iter().find(|audit| audit.lost != 0) {
            bail!(
                "the combined import detached {} source references for {}",
                lost.lost,
                lost.reference
            );
        }
        Some(summary)
    } else {
        None
    };
    report.history_joins = history_joins;
    source_app.close().await?;
    report.seams = seams;
    // Everything written to the staging is durable before it is verified.
    patterm_staging::sync_filesystem(partial)?;
    Ok(())
}

/// Readable known values from the already-staged app vault, in process only.
async fn staged_known_values(partial: &Path, vault: &Vault) -> anyhow::Result<Vec<String>> {
    let options = app::read_only_staged(&partial.join("app.db"))?;
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .context("opening the staged app.db for known values")?;
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "select id, ciphertext from session_secrets
         where status = 'ready' and ciphertext is not null",
    )
    .fetch_all(&mut connection)
    .await?;
    connection.close().await?;
    Ok(crate::secrets::known_values_from(vault, rows))
}

/// A Laravel application on the staging directory: its migrations and its
/// search rebuild are the server's own. Nothing listens.
fn staging_application(partial: &Path) -> anyhow::Result<laravel::Application> {
    let config = ServerConfig {
        data_dir: partial.to_owned(),
        port: 1,
        public_origin: "http://127.0.0.1:1".into(),
        owner_login: None,
        renderer_dir: partial.join("renderer"),
        listen: Vec::new(),
        host_binary: std::env::current_exe()?.with_file_name("patterm-host"),
        origin_from_env: false,
        supervised: false,
        app_root: partial.to_owned(),
        browser_idle_retire: None,
        // The staging app never runs a server, so never touches Serve.
        service_data_dir: false,
        mcp_binary: std::env::current_exe()?.with_file_name("patterm-mcp"),
        // The staging app never starts history; keep it away from the owner's.
        history_home: crate::history::HistoryHome::Isolated(partial.join("history-home")),
    };
    let access = ServerAccess::load(partial)?;
    Ok(crate::configure(config, access).create())
}

/// `YYYYMMDD-HHMMSS` in UTC, from the server's ISO time.
fn chrono_stamp() -> String {
    crate::time::now_iso()
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .enumerate()
        .flat_map(|(i, c)| (i == 8).then_some('-').into_iter().chain([c]))
        .collect()
}

fn report_path(target: &Path) -> PathBuf {
    sidecar(target, ".import-report.json")
}

fn write_report(target: &Path, report: &Report) -> anyhow::Result<[u8; 32]> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = report_path(target);
    let _ = std::fs::remove_file(&path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let bytes = serde_json::to_vec_pretty(report)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(Sha256::digest(&bytes).into())
}

fn load_report(target: &Path, verified: &Verified) -> anyhow::Result<Report> {
    let path = report_path(target);
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    ensure!(
        digest == verified.report_hash,
        "{} does not match the verified report",
        path.display()
    );
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::vault::Vault;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;

    fn key_file(wrapped: bool, key: [u8; 32]) -> String {
        serde_json::json!({
            "version": 1,
            "wrapped": wrapped,
            "key": BASE64.encode(key),
        })
        .to_string()
    }

    #[test]
    fn an_exported_key_replaces_the_wrapped_copy_and_opens_carried_ciphertext() {
        let root = tempfile::tempdir().expect("root");
        let source = root.path().join("source");
        std::fs::create_dir(&source).expect("source");
        std::fs::write(source.join("secrets.key"), key_file(true, [9; 32])).expect("wrapped key");
        let exported = root.path().join("exported.secrets.key");
        std::fs::write(&exported, key_file(false, [7; 32])).expect("exported key");
        std::fs::set_permissions(&exported, std::fs::Permissions::from_mode(0o600))
            .expect("private export");

        let error = read_key_override(None, &source)
            .err()
            .expect("a wrapped source needs an export");
        assert!(error.to_string().contains("Electron-wrapped"));
        let key = read_key_override(Some(&exported), &source)
            .expect("override")
            .expect("key");
        let carried = Vault::new(&exported)
            .seal("session_1", "carried secret")
            .expect("seal");
        let staging = root.path().join("staging");
        std::fs::create_dir(&staging).expect("staging");
        std::fs::write(staging.join("secrets.key"), key_file(true, [9; 32]))
            .expect("wrapped staged key");
        files::replace_secret_key(&staging, &key.bytes).expect("replace staged key");
        assert_eq!(
            Vault::new(staging.join("secrets.key"))
                .open("session_1", &carried)
                .expect("open carried ciphertext"),
            "carried secret"
        );
        assert_eq!(key.pin.digest, <[u8; 32]>::from(Sha256::digest(&key.bytes)));
    }

    // The MCP contract fixture's TypeScript-sealed session secret and the
    // synthetic key that sealed it. No real key or database is used.
    #[test]
    fn a_wrong_export_fails_on_existing_carried_ciphertext() {
        let root = tempfile::tempdir().expect("root");
        let mut right_key = [0u8; 32];
        for (index, byte) in right_key.iter_mut().enumerate() {
            *byte = index as u8 + 1;
        }
        let right = root.path().join("right.secrets.key");
        std::fs::write(&right, key_file(false, right_key)).expect("right key");
        let wrong = root.path().join("wrong.secrets.key");
        std::fs::write(&wrong, key_file(false, [9; 32])).expect("wrong key");
        std::fs::set_permissions(&right, std::fs::Permissions::from_mode(0o600))
            .expect("private right key");
        std::fs::set_permissions(&wrong, std::fs::Permissions::from_mode(0o600))
            .expect("private wrong key");
        let hex = "d0e390658994f972bc9e7264e986d3edaeeba6bfc5292324ede5bb7851819e0a\
                   cfbed86db5d3197cdcc906cb956d437c221393598cde713615f6c044";
        let ciphertext: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
            .collect();
        let carried = [(
            "secret_00000000-0000-4000-8000-000000000001".to_owned(),
            ciphertext,
        )];
        app::authenticate_carried_values(&Vault::new(&right), &carried).expect("right key opens");
        app::authenticate_carried_values(&Vault::new(&wrong), &[]).expect("no carried ciphertext");
        let error = app::authenticate_carried_values(&Vault::new(&wrong), &carried)
            .expect_err("a wrong key is refused");
        assert_eq!(
            error.to_string(),
            "the staged secrets.key does not open the carried session secrets"
        );
    }

    #[test]
    fn an_exported_key_must_be_private() {
        let root = tempfile::tempdir().expect("root");
        let source = root.path().join("source");
        std::fs::create_dir(&source).expect("source");
        std::fs::write(source.join("secrets.key"), key_file(true, [9; 32])).expect("wrapped key");
        let exported = root.path().join("exported.secrets.key");
        std::fs::write(&exported, key_file(false, [7; 32])).expect("exported key");
        std::fs::set_permissions(&exported, std::fs::Permissions::from_mode(0o644))
            .expect("public export");
        let error = read_key_override(Some(&exported), &source)
            .err()
            .expect("a public export is refused");
        assert_eq!(
            error.to_string(),
            "the exported key must not be group- or other-accessible"
        );
    }
}
