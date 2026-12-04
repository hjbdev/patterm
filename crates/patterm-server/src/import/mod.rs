//! `patterm-server import`: turns a stopped TypeScript data directory into
//! a Rust one (PLAN M8 steps 4–5, IMPORT.md).
//!
//! The import is built at `<target>.partial`, under `<target>.import-lock`,
//! and its progress is kept in the fsynced `<target>.import-phase`:
//!
//! - `staging`: building `.partial`. A new run discards it and starts again.
//! - `verified`: `.partial` passed every check; publishing comes next.
//! - `published`: `<target>` holds the import.
//! - `swapping`: the live directory is moving aside and `<target>` into its
//!   place. A new run finishes whichever rename is left.
//! - `swapped`: done.
//!
//! The source is only read, except its `runtime.lock.db`, which the import
//! holds by the TypeScript server's protocol for the whole run: a server
//! still running makes the import fail, and none can start during it.
//! The live data directory is refused unless `--cutover --ts-stopped` are
//! given, and the swap needs `--swap` as well.

pub mod app;
pub mod files;
mod legacy;
pub mod manifest;
pub mod report;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, bail};
use laravel::db::sqlx::Connection as _;
use laravel::db::sqlx::sqlite::SqliteConnection;
use patterm_staging::{Phase, read_phase, rename_no_replace, sidecar, write_phase};

use crate::access::ServerAccess;
use crate::config::ServerConfig;
use crate::runtime_lock::RuntimeLock;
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
}

pub async fn run(options: Options) -> anyhow::Result<Report> {
    let started = Instant::now();
    // The source is missing while a swap is interrupted between its renames.
    let source = std::fs::canonicalize(&options.source).or_else(|_| resolve(&options.source))?;
    let target = resolve(&options.target)?;
    // The live directory may not exist on a fresh host; only compared.
    let live = resolve(&options.live).or_else(|_| std::path::absolute(&options.live))?;
    check_flags(&options, &source, &target, &live)?;

    let _lock = patterm_staging::lock(&target)?;
    if let Some(Phase::Swapping {
        live: swapping,
        backup,
    }) = read_phase(&target)?
    {
        return resume_swap(&options, &target, &live, &swapping, &backup, started).await;
    }
    if !source.is_dir() {
        bail!("{} isn't a directory", source.display());
    }
    // Held until the run ends, swap included.
    let source_lock = RuntimeLock::acquire(&source).await.with_context(|| {
        format!(
            "{} is in use. Stop the TypeScript server and its host units first",
            source.display()
        )
    })?;
    let mut report = match read_phase(&target)? {
        None | Some(Phase::Staging) => {
            if std::fs::symlink_metadata(&target).is_ok() {
                bail!("{} already exists", target.display());
            }
            let mut report = Report {
                source: source.display().to_string(),
                target: target.display().to_string(),
                rehearsal: options.rehearsal,
                started_at: crate::time::now_iso(),
                ..Report::default()
            };
            build(&options, &source, &target, &mut report).await?;
            publish(&target)?;
            report
        }
        Some(Phase::Verified) => {
            let report = load_report(&target)?;
            publish(&target)?;
            report
        }
        Some(Phase::Published) => load_report(&target)?,
        Some(Phase::Swapped { .. }) => load_report(&target)?,
        Some(Phase::Swapping { .. }) => bail!("the swap marker changed during the run"),
    };
    if options.swap && !matches!(read_phase(&target)?, Some(Phase::Swapped { .. })) {
        if report.rehearsal || !report.seams.is_empty() {
            bail!(
                "{} came from a rehearsal, which leaves seams out; it can't be swapped in",
                target.display()
            );
        }
        swap(&target, &live)?;
    }
    source_lock.release().await;
    report.phase = match read_phase(&target)? {
        Some(Phase::Swapped { .. }) => "swapped",
        _ => "published",
    }
    .into();
    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}

/// Finishes a swap a crash interrupted, holding the TypeScript directory's
/// runtime lock wherever the first rename left it.
async fn resume_swap(
    options: &Options,
    target: &Path,
    live: &Path,
    swapping: &Path,
    backup: &Path,
    started: Instant,
) -> anyhow::Result<Report> {
    if !options.swap {
        bail!(
            "a swap of {} was interrupted; finish it with --cutover --ts-stopped --swap",
            swapping.display()
        );
    }
    if swapping != live {
        bail!(
            "the interrupted swap was of {}, not {}",
            swapping.display(),
            live.display()
        );
    }
    let typescript = if backup.exists() { backup } else { swapping };
    let lock = RuntimeLock::acquire(typescript)
        .await
        .with_context(|| format!("{} is in use", typescript.display()))?;
    finish_swap(target, swapping, backup)?;
    lock.release().await;
    let mut report = load_report(target)?;
    report.phase = "swapped".into();
    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}

/// An absolute path without resolving its last component, which may not
/// exist yet.
fn resolve(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        bail!("{} has no parent directory", path.display());
    };
    let parent =
        std::fs::canonicalize(parent).with_context(|| format!("reading {}", parent.display()))?;
    Ok(parent.join(name))
}

fn check_flags(options: &Options, source: &Path, target: &Path, live: &Path) -> anyhow::Result<()> {
    if options.swap && !(options.cutover && options.ts_stopped) {
        bail!("--swap replaces the live data directory; it needs --cutover and --ts-stopped too");
    }
    if options.swap && options.rehearsal {
        bail!("a rehearsal leaves seams out, so it can't be swapped in");
    }
    let live_real = std::fs::canonicalize(live).unwrap_or_else(|_| live.to_owned());
    let touches_live = source == live_real
        || target.starts_with(&live_real)
        || live_real.starts_with(target)
        || source.starts_with(&live_real);
    if touches_live && !(options.cutover && options.ts_stopped) {
        bail!(
            "{} is the live data directory. Import from a copy, or follow the M8 runbook, \
             which passes --cutover --ts-stopped",
            live_real.display()
        );
    }
    if options.swap && source != live_real {
        bail!("--swap moves the live data directory aside, so SOURCE must be it");
    }
    if target.starts_with(source) || source.starts_with(target) {
        bail!("SOURCE and TARGET must not contain each other");
    }
    Ok(())
}

async fn build(
    options: &Options,
    source: &Path,
    target: &Path,
    report: &mut Report,
) -> anyhow::Result<()> {
    let partial = sidecar(target, ".partial");
    write_phase(target, &Phase::Staging)?;
    if std::fs::symlink_metadata(&partial).is_ok() {
        std::fs::remove_dir_all(&partial)
            .with_context(|| format!("discarding {}", partial.display()))?;
        report.discarded_staging = true;
    }
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(&partial)?;
    }
    let result = stage(options, source, &partial, report).await;
    if result.is_err() {
        // Plaintext from the source may be in it.
        let _ = std::fs::remove_dir_all(&partial);
    }
    result?;
    write_report(target, report)?;
    write_phase(target, &Phase::Verified).map_err(anyhow::Error::from)
}

async fn stage(
    options: &Options,
    source: &Path,
    partial: &Path,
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
    if !seams.is_empty() && !options.rehearsal {
        bail!(
            "data waits for schema that hasn't merged, so it can't be imported yet:\n- {}\n\
             Run with --rehearsal to report it and import the rest.",
            seams
                .iter()
                .map(|seam| format!("{} ({}, {})", seam.what, seam.count, seam.owner))
                .collect::<Vec<_>>()
                .join("\n- ")
        );
    }
    files::copy(
        source,
        partial,
        &planned,
        options.reserve_bytes,
        import.report,
    )?;
    import.copy(&plan).await?;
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
    source_app.close().await?;
    report.seams = seams;
    // Everything written to the staging is durable before it is verified.
    patterm_staging::sync_filesystem(partial)?;
    Ok(())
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
    };
    let access = ServerAccess::load(partial)?;
    Ok(crate::configure(config, access).create())
}

fn publish(target: &Path) -> anyhow::Result<()> {
    rename_no_replace(&sidecar(target, ".partial"), target)?;
    write_phase(target, &Phase::Published)?;
    Ok(())
}

/// Moves the live directory aside and the import into its place. The
/// marker names both paths before the first rename, so a crash between the
/// renames is finished by the next run.
fn swap(target: &Path, live: &Path) -> anyhow::Result<()> {
    let name = live
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stamp = chrono_stamp();
    let backup = live.with_file_name(format!("{name}.ts-backup-{stamp}"));
    write_phase(
        target,
        &Phase::Swapping {
            live: live.to_owned(),
            backup: backup.clone(),
        },
    )?;
    finish_swap(target, live, &backup)
}

fn finish_swap(target: &Path, live: &Path, backup: &Path) -> anyhow::Result<()> {
    let exists = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    match (exists(live), exists(backup), exists(target)) {
        (true, false, true) => {
            rename_no_replace(live, backup)?;
            rename_no_replace(target, live)?;
        }
        (false, true, true) => rename_no_replace(target, live)?,
        (true, true, false) => {}
        (live_exists, backup_exists, target_exists) => bail!(
            "the swap can't continue: live {} {}, backup {} {}, import {} {}. Nothing was moved; \
             restore by hand",
            live.display(),
            if live_exists { "exists" } else { "is missing" },
            backup.display(),
            if backup_exists {
                "exists"
            } else {
                "is missing"
            },
            target.display(),
            if target_exists {
                "exists"
            } else {
                "is missing"
            },
        ),
    }
    write_phase(
        target,
        &Phase::Swapped {
            live: live.to_owned(),
            backup: backup.to_owned(),
        },
    )?;
    Ok(())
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

fn write_report(target: &Path, report: &Report) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = report_path(target);
    let _ = std::fs::remove_file(&path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(&serde_json::to_vec_pretty(report)?)?;
    file.sync_all()?;
    Ok(())
}

/// The report the verified run wrote, for a run that resumes after it.
fn load_report(target: &Path) -> anyhow::Result<Report> {
    let path = report_path(target);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(serde_json::from_str(&text)?)
}
