//! `patterm-server import`: turns a stopped TypeScript data directory into a
//! Rust one, building in `<target>.partial` and promoting on full verification.

pub mod app;
pub mod files;
mod joins;
mod legacy;
pub mod manifest;
pub mod report;
mod swap;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context as _, bail, ensure};
use patterm_history::staging::{check_free, sidecar};
use sqlx::sqlite::SqliteConnection;
use sqlx::{self, Connection as _};

use crate::runtime_lock::{RuntimeLock, create_private_dir};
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

pub async fn run(options: Options) -> anyhow::Result<Report> {
    let started = Instant::now();
    let source = patterm_platform::fs::canonicalize(&options.source)?;
    ensure!(source.is_dir(), "SOURCE must be a directory");
    let target = resolve(&options.target)?;
    let live_path = resolve(&options.live).or_else(|_| std::path::absolute(&options.live))?;
    let live = patterm_platform::fs::canonicalize(&live_path).unwrap_or_else(|_| live_path.clone());
    check_flags(&options, &source, &target, &live)?;
    ensure!(
        !options.swap || live_path == live,
        "an atomic swap requires the live pathname to be a real directory"
    );

    let partial = sidecar(&target, ".partial");
    for path in [&target, &partial] {
        ensure!(
            !paths_overlap(&source, path),
            "SOURCE overlaps {}",
            path.display()
        );
        ensure!(
            fs::symlink_metadata(path).is_err(),
            "{} already exists",
            path.display()
        );
    }
    ensure!(
        (options.cutover && options.ts_stopped) || !paths_overlap(&partial, &live),
        "{} overlaps the live data directory",
        partial.display()
    );

    let acquire_lock =
        (options.cutover && options.ts_stopped) || source.join("runtime.lock.db").exists();
    let source_lock = if acquire_lock {
        Some(RuntimeLock::acquire(&source).await?)
    } else {
        None
    };

    let key_override = read_key_override(options.secrets_key.as_deref(), &source)?;
    create_private_dir(&partial)?;

    let mut report = Report {
        source: source.display().to_string(),
        target: target.display().to_string(),
        rehearsal: options.rehearsal,
        started_at: crate::time::now_iso(),
        ..Report::default()
    };

    if let Err(error) = stage(
        &options,
        &source,
        &partial,
        key_override.as_deref(),
        &mut report,
    )
    .await
    {
        let _ = fs::remove_dir_all(&partial);
        return Err(error);
    }

    if let Err(error) = fs::rename(&partial, &target) {
        let _ = fs::remove_dir_all(&partial);
        return Err(error)
            .with_context(|| format!("moving {} to {}", partial.display(), target.display()));
    }

    if let Some(lock) = source_lock {
        lock.release().await;
    }

    if options.swap {
        ensure!(
            !report.rehearsal && report.seams.is_empty(),
            "a rehearsal can't be swapped in"
        );
        swap::swap_live(&live, &target)?;
    }

    Ok(Report {
        phase: if options.swap { "swapped" } else { "published" }.into(),
        seconds: started.elapsed().as_secs_f64(),
        ..report
    })
}

/// Canonicalise the parent while preserving a possibly absent leaf.
fn resolve(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        bail!("{} has no parent directory", path.display());
    };
    let parent = patterm_platform::fs::canonicalize(parent)
        .with_context(|| format!("reading {}", parent.display()))?;
    Ok(parent.join(name))
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn check_flags(options: &Options, source: &Path, target: &Path, live: &Path) -> anyhow::Result<()> {
    let cutover = options.cutover && options.ts_stopped;
    ensure!(
        !options.swap || (cutover && !options.rehearsal),
        "--swap needs --cutover and --ts-stopped and can't be used with --rehearsal"
    );
    if !cutover && (paths_overlap(source, live) || paths_overlap(target, live)) {
        bail!(
            "{} is the live data directory. Import from a copy, or follow the cutover runbook (IMPORT.md), which passes --cutover --ts-stopped",
            live.display()
        );
    }
    ensure!(
        !options.swap || source == live,
        "SOURCE must be the live directory for --swap"
    );
    Ok(())
}

fn read_key_override(path: Option<&Path>, source: &Path) -> anyhow::Result<Option<Vec<u8>>> {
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
    let meta = fs::metadata(&path)
        .with_context(|| format!("reading the exported key {}", path.display()))?;
    ensure!(meta.is_file(), "the exported key must be a regular file");
    ensure!(
        fs::File::open(&path)
            .and_then(|file| patterm_platform::fs::is_private(&file))
            .with_context(|| format!("reading the exported key {}", path.display()))?,
        "the exported key must not be group- or other-accessible"
    );
    ensure!(
        meta.len() <= 4096,
        "the exported key file is larger than 4096 bytes"
    );
    let bytes =
        fs::read(&path).with_context(|| format!("reading the exported key {}", path.display()))?;
    crate::secrets::vault::check_plain_key_file(&bytes)
        .map_err(|error| anyhow::anyhow!("the exported key is invalid: {error}"))?;
    Ok(Some(bytes))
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
    key_override: Option<&[u8]>,
    report: &mut Report,
) -> anyhow::Result<()> {
    check_free(partial, options.reserve_bytes, app::WRITE_HEADROOM)?;
    let planned = files::plan(source)?;
    let source_db = source.join("app.db");
    let mut source_app = SqliteConnection::connect_with(&app::read_only(&source_db))
        .await
        .with_context(|| format!("opening {} read-only", source_db.display()))?;

    let db = crate::database::Database::open(&partial.join("app.db"))
        .await
        .map_err(|error| anyhow::anyhow!("opening the staged app.db: {error:#}"))?;
    db.migrate()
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
    if let Some(key_bytes) = key_override {
        files::replace_secret_key(partial, key_bytes)?;
        import.report.files.key_override = true;
    }
    import.copy(&plan).await?;
    import.authenticate_carried().await?;
    import
        .seal_discord_tokens(&source.join("discord-tokens.json"))
        .await?;
    let artifacts = crate::search::rebuild_index_in_batches(&db, SEARCH_BATCH)
        .await
        .map_err(|error| anyhow::anyhow!("rebuilding app search: {error:#}"))?;
    db.close().await;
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
    report.history = if fs::symlink_metadata(&history_source).is_ok() {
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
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
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("secrets.key"), key_file(true, [9; 32])).unwrap();
        let exported = root.path().join("exported.secrets.key");
        fs::write(&exported, key_file(false, [7; 32])).unwrap();
        fs::set_permissions(&exported, fs::Permissions::from_mode(0o600)).unwrap();

        let error = read_key_override(None, &source).expect_err("a wrapped source needs an export");
        assert!(error.to_string().contains("Electron-wrapped"));
        let key = read_key_override(Some(&exported), &source)
            .unwrap()
            .expect("key");
        let carried = Vault::new(&exported)
            .seal("session_1", "carried secret")
            .unwrap();
        let staging = root.path().join("staging");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("secrets.key"), key_file(true, [9; 32])).unwrap();
        files::replace_secret_key(&staging, &key).unwrap();
        assert_eq!(
            Vault::new(staging.join("secrets.key"))
                .open("session_1", &carried)
                .unwrap(),
            "carried secret"
        );
    }

    #[test]
    fn unknown_entries_are_refused_unless_the_desktop_app_left_them() {
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("app.db"), "").unwrap();
        fs::create_dir(source.path().join("GPUCache")).unwrap();
        let error = files::plan(source.path()).expect_err("an unknown entry");
        assert!(error.to_string().contains("GPUCache"));

        fs::write(source.path().join("Local State"), "{}").unwrap();
        let planned = files::plan(source.path()).unwrap();
        assert!(planned.contains(&("GPUCache".to_owned(), manifest::File::Skip)));
        assert!(planned.contains(&("app.db".to_owned(), manifest::File::Database)));
    }

    #[test]
    fn a_wrong_export_fails_on_existing_carried_ciphertext() {
        let root = tempfile::tempdir().unwrap();
        let mut right_key = [0u8; 32];
        for (index, byte) in right_key.iter_mut().enumerate() {
            *byte = index as u8 + 1;
        }
        let right = root.path().join("right.secrets.key");
        fs::write(&right, key_file(false, right_key)).unwrap();
        let wrong = root.path().join("wrong.secrets.key");
        fs::write(&wrong, key_file(false, [9; 32])).unwrap();
        fs::set_permissions(&right, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&wrong, fs::Permissions::from_mode(0o600)).unwrap();
        let hex = "d0e390658994f972bc9e7264e986d3edaeeba6bfc5292324ede5bb7851819e0a\
                   cfbed86db5d3197cdcc906cb956d437c221393598cde713615f6c044";
        let ciphertext: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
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
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("secrets.key"), key_file(true, [9; 32])).unwrap();
        let exported = root.path().join("exported.secrets.key");
        fs::write(&exported, key_file(false, [7; 32])).unwrap();
        fs::set_permissions(&exported, fs::Permissions::from_mode(0o644)).unwrap();
        let error =
            read_key_override(Some(&exported), &source).expect_err("a public export is refused");
        assert_eq!(
            error.to_string(),
            "the exported key must not be group- or other-accessible"
        );
    }
}
