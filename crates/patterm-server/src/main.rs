//! `patterm-server`: serves Patterm until stopped.
//!
//! - `patterm-server` serves.
//! - `patterm-server migrate` backs up `app.db` and runs its pending migrations.
//! - `patterm-server migrate:status` lists what has run and what is pending.
//! - `patterm-server import SOURCE TARGET` imports a TypeScript data
//!   directory (PLAN M8, IMPORT.md) and prints its report.
//! - `patterm-server install-service --output-dir DIR` renders the systemd
//!   user unit and environment file for a Rust server install.
//! - `patterm-server verify-release ...` verifies a local release manifest,
//!   signature and archive for the installer without fetching anything.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use axum::serve::ListenerExt as _;
use patterm_server::access::ServerAccess;
use patterm_server::agents::Agents;
use patterm_server::app::{App, AppOverrides, AppState, init_logging};
use patterm_server::config::ServerConfig;
use patterm_server::mcp::McpSocket;
use patterm_server::peer::CheckedListener;
use patterm_server::remote::{self, Plan, RemoteStatus, Tailscale};
use patterm_server::routines::Routines;
use patterm_server::runtime_lock::RuntimeLock;
use patterm_server::secrets::{self, proxy::Proxy};
use patterm_server::snooze::ProjectSnoozes;
use patterm_server::terminals::{self, frames};
use patterm_server::timers::Timers;
use patterm_server::{backup, browser, database, processes, projects, relay, search};

/// EX_TEMPFAIL: systemd's `Restart=on-failure` starts the service again.
const RESTART_EXIT_CODE: u8 = 75;
/// How long requests in flight get to finish once the server stops.
const DRAIN: Duration = Duration::from_secs(10);

/// Arguments are paths and flags the installer validates as text. Refuse an
/// unrepresentable one instead of letting `std::env::args` panic.
fn utf8_args() -> anyhow::Result<Vec<String>> {
    std::env::args_os()
        .enumerate()
        .map(|(index, argument)| {
            argument
                .into_string()
                .map_err(|_| anyhow::anyhow!("argument {} is not valid UTF-8", index + 1))
        })
        .collect()
}

fn main() -> ExitCode {
    // Files the server creates are this user's alone.
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Patterm could not start its runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    let args = match utf8_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error:#}");
            return ExitCode::FAILURE;
        }
    };
    let command = args.get(1).map(String::as_str);
    let result = runtime.block_on(async {
        match command {
            None | Some("serve") => serve().await,
            Some("migrate") => migrate().await.map(|()| 0),
            Some("migrate:status") => migration_status().await.map(|()| 0),
            Some("import") => import(args[2..].to_vec()).await.map(|()| 0),
            Some("import:history") => import_history(args[2..].to_vec()).await.map(|()| 0),
            Some("install-service") => {
                patterm_server::service::install(args[2..].to_vec())
                    .map(|()| 0)
                    .map_err(Into::into)
            }
            Some("verify-release") => verify_release(args[2..].to_vec()).map(|()| 0),
            Some(other) => Err(anyhow::anyhow!(
                "unknown command `{other}`; use serve, migrate, migrate:status, import, import:history, install-service or verify-release"
            )),
        }
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

const HISTORY_IMPORT_USAGE: &str =
    "usage: patterm-server import:history SOURCE TARGET [--bucket 0-19] [--reserve-gib N]";

/// `import:history`: imports a TypeScript server's `history.db` into a new
/// database in the compressed layout and verifies it, for the cutover (PLAN
/// M8 step 4). The source is only read. Prints the import's report as JSON.
async fn import_history(args: Vec<String>) -> anyhow::Result<()> {
    let mut paths = Vec::new();
    let mut selection = patterm_history::Selection::All;
    let mut reserve_gib: u64 = 8;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| anyhow::anyhow!("{name} needs a value\n{HISTORY_IMPORT_USAGE}"))
        };
        match arg.as_str() {
            "--bucket" => {
                let bucket: u64 = value("--bucket")?.parse().context(HISTORY_IMPORT_USAGE)?;
                anyhow::ensure!(bucket < 20, "{HISTORY_IMPORT_USAGE}");
                selection = patterm_history::Selection::Bucket(bucket);
            }
            "--reserve-gib" => {
                reserve_gib = value("--reserve-gib")?
                    .parse()
                    .context(HISTORY_IMPORT_USAGE)?;
            }
            flag if flag.starts_with("--") => {
                anyhow::bail!("unknown option {flag}\n{HISTORY_IMPORT_USAGE}")
            }
            path => paths.push(std::path::PathBuf::from(path)),
        }
    }
    let [source, target] =
        <[_; 2]>::try_from(paths).map_err(|_| anyhow::anyhow!(HISTORY_IMPORT_USAGE))?;
    anyhow::ensure!(source.is_file(), "{} is not a file", source.display());
    // No Patterm server may use the target's data directory meanwhile.
    let directory = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let lock = RuntimeLock::acquire(directory)
        .await
        .context("stop the Patterm server that uses the target's directory first")?;
    let imported = patterm_history::import(&source, &target, selection, reserve_gib << 30).await;
    lock.release().await;
    let report = imported.context("importing history failed")?;
    println!("{report}");
    Ok(())
}

const VERIFY_RELEASE_USAGE: &str = "usage: patterm-server verify-release --manifest FILE --signature FILE --sha256 APPROVED_SHA256 --archive FILE --version VERSION --platform PLATFORM --arch ARCH --public-key FILE";
const VERIFY_SMALL_FILE_LIMIT: u64 = 1024 * 1024;
const VERIFY_ARCHIVE_LIMIT: u64 = 1 << 30;

fn verify_release(args: Vec<String>) -> anyhow::Result<()> {
    let mut manifest = None;
    let mut signature = None;
    let mut approved_sha256 = None;
    let mut archive = None;
    let mut version = None;
    let mut platform = None;
    let mut arch = None;
    let mut public_key = None;
    let mut index = 0;
    while index < args.len() {
        let slot = match args[index].as_str() {
            "--manifest" => &mut manifest,
            "--signature" => &mut signature,
            "--sha256" => &mut approved_sha256,
            "--archive" => &mut archive,
            "--version" => &mut version,
            "--platform" => &mut platform,
            "--arch" => &mut arch,
            "--public-key" => &mut public_key,
            "-h" | "--help" => {
                println!("{VERIFY_RELEASE_USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("unknown option `{other}`\n{VERIFY_RELEASE_USAGE}"),
        };
        index += 1;
        *slot = Some(
            args.get(index)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("{} needs a value", args[index - 1]))?,
        );
        index += 1;
    }
    let required = |value: Option<String>, name: &str| {
        value.ok_or_else(|| anyhow::anyhow!("{name} is required\n{VERIFY_RELEASE_USAGE}"))
    };
    let manifest = required(manifest, "--manifest")?;
    let signature = required(signature, "--signature")?;
    let approved_sha256 = required(approved_sha256, "--sha256")?;
    let archive = required(archive, "--archive")?;
    let version = required(version, "--version")?;
    let platform = required(platform, "--platform")?;
    let arch = required(arch, "--arch")?;
    let public_key = required(public_key, "--public-key")?;

    // Validate the small signed inputs and the independently approved digest
    // before opening or reading the archive.
    let key = String::from_utf8(read_small(&public_key, "public key")?)
        .with_context(|| format!("{public_key} is not UTF-8"))?
        .trim()
        .lines()
        .last()
        .map(str::to_owned)
        .with_context(|| format!("{public_key} has no public key"))?;
    let manifest = read_small(&manifest, "manifest")?;
    let signature = String::from_utf8(read_small(&signature, "signature")?)
        .with_context(|| format!("{signature} is not UTF-8"))?;
    let verified = patterm_server::updates::verify_signed_manifest(
        &key,
        &manifest,
        &signature,
        &version,
        &approved_sha256,
        &platform,
        &arch,
    )
    .map_err(anyhow::Error::msg)?;

    let path = std::path::PathBuf::from(&archive);
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .with_context(|| format!("{archive} has no file name"))?;
    if name != verified.file {
        anyhow::bail!(
            "The archive {name} is not the signed {}-{} package {}",
            verified.platform,
            verified.arch,
            verified.file
        );
    }
    let digest = hash_regular_file(&path)?;
    if digest != verified.sha256 {
        anyhow::bail!("The archive's SHA-256 does not match the approved release digest");
    }
    println!(
        "verified Patterm {} {}-{} {} sha256={}",
        verified.version, verified.platform, verified.arch, verified.file, verified.sha256
    );
    Ok(())
}

/// Opens one pathname with no symlink following and no blocking on a FIFO,
/// then checks the opened descriptor itself.
fn open_regular(
    path: &std::path::Path,
    label: &str,
) -> anyhow::Result<(std::fs::File, std::fs::Metadata)> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    if !metadata.is_file() {
        anyhow::bail!("{label} {} is not a regular file", path.display());
    }
    Ok((file, metadata))
}

/// Reads a small input through the same opened descriptor that was fstat'ed,
/// with a hard read bound even if the file grows after the stat.
fn read_small(path: &str, label: &str) -> anyhow::Result<Vec<u8>> {
    let (mut file, metadata) = open_regular(std::path::Path::new(path), label)?;
    if metadata.len() > VERIFY_SMALL_FILE_LIMIT {
        anyhow::bail!("{label} {path} is larger than {VERIFY_SMALL_FILE_LIMIT} bytes");
    }
    read_bounded(&mut file, VERIFY_SMALL_FILE_LIMIT, label, path)
}

fn read_bounded(
    reader: &mut impl std::io::Read,
    limit: u64,
    label: &str,
    path: &str,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {path}"))?;
    if bytes.len() as u64 > limit {
        anyhow::bail!("{label} {path} is larger than {limit} bytes");
    }
    Ok(bytes)
}

/// Hashes one already-opened regular file without holding the archive in
/// memory. The future installer should copy the same descriptor into a
/// private 0600 stage while hashing, then hand that stage to the installer.
fn hash_regular_file(path: &std::path::Path) -> anyhow::Result<String> {
    use sha2::{Digest as _, Sha256};
    use std::io::Read as _;
    let (mut file, metadata) = open_regular(path, "the archive")?;
    if metadata.len() > VERIFY_ARCHIVE_LIMIT {
        anyhow::bail!(
            "the archive {} is larger than {VERIFY_ARCHIVE_LIMIT} bytes",
            path.display()
        );
    }
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > VERIFY_ARCHIVE_LIMIT {
            anyhow::bail!(
                "the archive {} is larger than {VERIFY_ARCHIVE_LIMIT} bytes",
                path.display()
            );
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Everything before serving: the lock, then the files it guards, then the
/// database, backed up before any migration runs.
///
/// To serve, the Remote access setting is planned once the lock is held,
/// since the installer writes it under the lock.
async fn start(serving: bool) -> anyhow::Result<(ServerConfig, RuntimeLock, App, Option<Plan>)> {
    let mut config = ServerConfig::from_process()?;
    // The service installer writes server-access.json under this lock.
    let lock = RuntimeLock::acquire(&config.data_dir).await?;
    let access = ServerAccess::load(&config.data_dir)?;
    let plan = if serving {
        let plan = remote::plan(
            access.remote_access().as_ref(),
            access.password_set(),
            &config,
            &Tailscale::default(),
            &remote::machine_addresses(),
        )
        .await;
        config.apply(&plan);
        Some(plan)
    } else {
        None
    };
    backup::before_migrations(&config.data_dir).await?;
    init_logging().map_err(|error| anyhow::anyhow!("the logger could not start: {error}"))?;
    let overrides = AppOverrides {
        remote_status: plan
            .as_ref()
            .map(|plan| RemoteStatus::new(plan.mode, plan.origin.clone(), plan.warnings.clone())),
        ..Default::default()
    };
    let app = AppState::build(config.clone(), access, overrides)
        .await
        .context("opening app.db failed")?;
    let ran = app
        .db
        .migrate()
        .await
        .context("migrating app.db failed")?;
    if ran > 0 {
        tracing::info!(migrations = ran, "migrated app.db");
    }
    Ok((config, lock, app, plan))
}

async fn serve() -> anyhow::Result<u8> {
    let (config, lock, app, plan) = start(true).await?;
    for warning in plan.iter().flat_map(|plan| &plan.warnings) {
        tracing::warn!("{warning}");
    }
    projects::ensure_personal_project(&app.db, &config.data_dir)
        .await
        .context("the Personal project could not be set up")?;
    let pruned = patterm_server::notifications::prune(&app.db)
        .await
        .context("old notifications could not be pruned")?;
    if pruned > 0 {
        tracing::info!(notifications = pruned, "pruned old notifications");
    }
    let rebuilt = search::ensure_index(&app.db)
        .await
        .context("the search index could not be built")?;
    if rebuilt {
        tracing::info!("rebuilt the app search index");
    }
    // Tool listings read the figures switch without the database.
    patterm_server::figures::enabled(&app.db)
        .await
        .context("the figures setting could not be read")?;
    let figures_app = app.clone();
    tokio::spawn(async move { figures_app.figures.videos.prune().await });
    start_terminals(&app).await?;
    let history = app
        .history
        .start(&app, &config.data_dir, &config.history_home, true)
        .await
        .context("conversation history could not open")?;
    let usage = tokio::spawn(patterm_server::usage::run(app.clone()));
    app.telemetry.set_channels(api_channels());
    let telemetry_app = app.clone();
    let telemetry_loop = tokio::spawn(async move {
        telemetry_app.telemetry.run(&telemetry_app).await;
    });
    app.mcp_tools
        .refresh_availability(&app.db)
        .await
        .context("tool availability could not be read")?;
    let mcp_path = config.mcp_socket();
    let mcp_socket = McpSocket::start(&mcp_path, app.clone())
        .with_context(|| format!("listening on {} failed", mcp_path.display()))?;
    // External MCP servers: the token coordinator, sign-in, the hub and the
    // HTTP proxy, which the helpers and Settings use.
    app.external
        .start(&app)
        .await
        .context("external MCP servers could not start")?;
    let held = app
        .harnesses
        .reconnect(&app.supervisor)
        .await
        .context("reconnecting to the harness hosts failed")?;
    if let Some(frames) = app.harnesses.take_frames() {
        tokio::spawn(Agents::run(app.clone(), frames));
    }
    app.agents
        .reconcile(&app, held)
        .await
        .context("reconciling agents failed")?;
    // Hibernated agents are known only once reconciled.
    tokio::spawn(patterm_server::agents::hibernation::run(app.clone()));
    // Turns running before this start count from their last change.
    patterm_server::notifications::activity::resume_turns(&app.db)
        .await
        .context("reconciling agents failed")?;
    app.auto_summaries
        .start(&app)
        .await
        .context("automatic summaries could not start")?;
    // Routines and bots start once agents are reconciled and the installed
    // CLIs are found, so runs see which agents survived, overdue ones can
    // launch theirs, and bots that are still running are kept.
    tokio::spawn(Routines::run(app.clone()));
    let ready_app = app.clone();
    patterm_server::harnesses::start(&app, move || {
        ready_app.routines.ready();
        ready_app.bots.ready(&ready_app);
        patterm_server::bots::relay::Relay::start(&ready_app);
        patterm_server::bots::discord::Discord::start(&ready_app);
    });
    let secret_proxy = Proxy::start(app.clone(), &config.data_dir)
        .await
        .context("the secrets proxy could not start")?;
    tokio::spawn(secrets::sweep(app.clone()));
    // Paired hosts: relay their owner's requests through these routes, dial
    // outbound peers and send messages still waiting.
    let routes = app.clone().into_router();
    relay::start(&app.peers, app.sockets.clone(), routes.clone());
    app.peers
        .start(&app)
        .await
        .context("the paired host links could not start")?;

    let router = routes.layer(tower_http::compression::CompressionLayer::new());
    let (stop, _) = tokio::sync::watch::channel(false);
    let mut servers = Vec::new();
    for address in &config.listen {
        let address = SocketAddr::new(*address, config.port);
        let listener = CheckedListener::bind(address)
            .await
            .with_context(|| format!("listening on {address} failed"))?;
        let mut stopped = stop.subscribe();
        let service = router
            .clone()
            .into_make_service_with_connect_info::<SocketAddr>();
        servers.push(tokio::spawn(async move {
            // Through `tap_io`, axum knows the peer address of a custom listener.
            axum::serve(listener.tap_io(|_| ()), service)
                .with_graceful_shutdown(async move {
                    // An error means the sender is gone, which also means stop.
                    let _ = stopped.wait_for(|stop| *stop).await;
                })
                .await
        }));
    }
    tracing::info!(
        listen = ?config.listen,
        port = config.port,
        origin = %config.public_origin,
        owner_login = config.owner_login.is_some(),
        data = %config.data_dir.display(),
        "Patterm is listening"
    );
    if let Some(plan) = &plan
        && let Some(warning) = remote::apply_route(plan, config.port, &app.tailscale).await
    {
        app.remote_status.warn(warning);
    }

    let code = tokio::select! {
        () = app.lifecycle.restart_requested() => RESTART_EXIT_CODE,
        () = app.lifecycle.quit_requested() => 0,
        () = app.terminals.lost() => {
            tracing::error!("a terminal host connection ended; restarting to reconnect");
            RESTART_EXIT_CODE
        }
        () = app.harnesses.lost() => {
            tracing::error!("a harness host connection ended; restarting to reconnect");
            RESTART_EXIT_CODE
        }
        signal = stop_signal() => {
            signal?;
            0
        }
    };

    // Close model-install admission as soon as shutdown begins, before the
    // routine and bot launches resolve or drain. A request that already
    // resolved history is refused by the installer slot; history.stop still
    // cancels and settles later.
    history.close_install();

    // Stop in the reverse of starting: sockets and listeners, the database,
    // then the lock. Upgraded sockets outlive axum's graceful shutdown, so
    // they're dropped first.
    // No routine run starts from here, and launches under way finish while
    // the MCP socket and secrets they're given still work. A stuck harness
    // could hold one, so the wait is bounded.
    app.routines.shut_down();
    app.bots.shut_down();
    app.discord.shut_down();
    let drained = tokio::join!(
        tokio::time::timeout(DRAIN, app.routines.drain()),
        tokio::time::timeout(DRAIN, app.bots.drain()),
    );
    if drained.0.is_err() {
        tracing::warn!("routine launches were still under way at shutdown");
    }
    if drained.1.is_err() {
        tracing::warn!("bot launches were still under way at shutdown");
    }
    // The stopping flag is published after the launches drain, as before;
    // install admission already closed above.
    app.lifecycle.begin_stopping();
    mcp_socket.stop();
    // Other hosts reconnect when this one returns.
    app.peers.stop();
    // Commands holding secrets end with the server.
    app.secrets.runner.stop(|_| false);
    secret_proxy.stop().await;
    app.external.stop().await;
    app.updates.stop();
    if tokio::time::timeout(DRAIN, app.browsers.stop_all())
        .await
        .is_err()
    {
        tracing::warn!("agent browsers did not stop in time");
    }
    app.auto_summaries.stop().await;
    history.stop().await;
    usage.abort();
    stop.send_replace(true);
    let drained = tokio::time::timeout(DRAIN, async {
        app.sockets.stop().await;
        for server in servers {
            match server.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "a listener failed while stopping"),
                Err(error) => tracing::warn!(%error, "a listener task failed"),
            }
        }
    })
    .await;
    if drained.is_err() {
        tracing::warn!("requests were still running after {DRAIN:?}; stopping anyway");
    }
    // What was counted before the stop is sent, within the send's timeout.
    app.telemetry.stop(&app).await;
    if let Err(error) = telemetry_loop.await {
        tracing::debug!(%error, "the telemetry task failed");
    }
    history.close().await;
    app.db.close().await;
    lock.release().await;
    tracing::info!(exit = code, "Patterm stopped");
    Ok(code)
}

/// Connects to the terminal hosts, starting this build's if needed, and
/// settles the process rows with what they still run.
async fn start_terminals(app: &App) -> anyhow::Result<()> {
    let (inventory, host_frames) = app
        .terminals
        .start(&app.supervisor)
        .await
        .context("starting the terminal hosts failed")?;
    terminals::socket::release_on_leave(app);
    let ended = processes::reconcile(&app.db, &inventory)
        .await
        .context("reconciling processes failed")?;
    patterm_server::context::todos::reconcile_leases(&app.db)
        .await
        .context("reconciling processes failed")?;
    if ended > 0 {
        tracing::info!(
            processes = ended,
            "processes ended while the server was down"
        );
    }
    tokio::spawn(frames::consume(app.clone(), host_frames));
    let recovered = patterm_server::bots::inbox::recover(&app.db)
        .await
        .context("reconciling processes failed")?;
    if recovered.released > 0 || recovered.uncertain > 0 {
        tracing::info!(
            released = recovered.released,
            uncertain = recovered.uncertain,
            "recovered interrupted Focus claims"
        );
    }
    // Timers start once processes are reconciled, so restored watchers see
    // them as they are, and overdue ones fire now.
    app.timers
        .restore(&app.db)
        .await
        .context("reconciling processes failed")?;
    // A bot's overdue timer waits for the session that adopts it.
    app.bots
        .hold_at_start(app)
        .await
        .context("reconciling processes failed")?;
    app.timers.activate();
    tokio::spawn(Timers::run(app.clone()));
    // A project wake that fell due while the server was down happens now,
    // after reconciliation, as routines do.
    tokio::spawn(ProjectSnoozes::run(app.clone()));
    // Before any activity event, as agents reconnect after this.
    app.compaction
        .start(app)
        .await
        .context("reconciling processes failed")?;
    app.browsers
        .reap(app)
        .await
        .context("reconciling processes failed")?;
    browser::preview::clear(&app.browsers).await;
    let browsers_app = app.clone();
    tokio::spawn(async move { browsers_app.browsers.run(&browsers_app).await });
    app.updates
        .confirm_pending(&app.db)
        .await
        .context("reconciling processes failed")?;
    let updates_app = app.clone();
    tokio::spawn(async move { updates_app.updates.run(&updates_app).await });
    Ok(())
}

fn api_channels() -> Vec<String> {
    [
        "POST /api/access/password",
        "GET /api/access/remote",
        "POST /api/access/remote",
        "POST /api/agents",
        "GET /api/agents/{process}/conversation",
        "GET /api/agents/{process}/delivery",
        "GET /api/agents/{process}/files",
        "GET /api/agents/{process}/older",
        "GET /api/agents/{process}/tasks/{task}/output",
        "GET /api/bots/state",
        "POST /api/bots/voice/start",
        "POST /api/bots/voice/stop",
        "GET /api/bots/{bot}/discord",
        "PUT /api/bots/{bot}/discord/token",
        "PUT /api/bots/{bot}/focus",
        "POST /api/bots/{bot}/start",
        "GET /api/bots/{bot}/state",
        "GET /api/browser/{process_id}/frame",
        "GET /api/browser/{process_id}/state",
        "GET /api/commands",
        "POST /api/commands/run",
        "GET /api/directories",
        "GET /api/events",
        "GET /api/figure-templates/page",
        "GET /api/figure-video/{sha256}",
        "GET /api/figures/{sha256}",
        "GET /api/harnesses",
        "POST /api/harnesses/discover",
        "GET /api/harnesses/models",
        "POST /api/harnesses/models/refresh",
        "POST /api/harnesses/opencode/restart",
        "GET /api/history/conversations/{conversation}",
        "POST /api/history/resume",
        "GET /api/hosts",
        "PUT /api/hosts/name",
        "POST /api/hosts/pair",
        "POST /api/hosts/pairing-code",
        "DELETE /api/hosts/pairing-code",
        "DELETE /api/hosts/peers/{host}",
        "DELETE /api/hosts/peers/{host}/links/{project}",
        "POST /api/hosts/peers/{host}/links",
        "GET /api/hosts/peers/{host}/projects",
        "PUT /api/hosts/peers/{host}/show-agents",
        "POST /api/login",
        "POST /api/logout",
        "GET /api/mcp-servers",
        "POST /api/mcp-servers",
        "POST /api/mcp-servers/import",
        "DELETE /api/mcp-servers/{server}",
        "POST /api/mcp-servers/{server}/sign-in",
        "DELETE /api/mcp-servers/{server}/sign-in",
        "POST /api/mcp-servers/{server}/sign-out",
        "POST /api/mcp-servers/{server}/test",
        "GET /api/mcp-servers/{server}/tools",
        "PUT /api/mcp-servers/{server}/tools",
        "POST /api/mcp-sign-in/complete",
        "POST /api/mcp-sign-in/paste",
        "GET /api/notifications",
        "POST /api/notifications/read",
        "POST /api/notifications/resolve",
        "GET /api/notifications/state",
        "POST /api/notifications/test",
        "GET /api/peer/link",
        "POST /api/peer/pair",
        "POST /api/processes",
        "PUT /api/processes/{process}",
        "POST /api/processes/{process}/close",
        "POST /api/processes/{process}/close-request",
        "PUT /api/processes/{process}/name",
        "POST /api/processes/{process}/restart",
        "GET /api/processes/{process}/secrets",
        "POST /api/processes/{process}/snooze",
        "DELETE /api/processes/{process}/snooze",
        "DELETE /api/processes/{process}/snooze/reminder",
        "PUT /api/processes/{process}/status-label",
        "POST /api/processes/{process}/stop",
        "GET /api/projects",
        "POST /api/projects",
        "DELETE /api/projects/{project}",
        "POST /api/projects/{project}/context/{operation}",
        "GET /api/projects/{project}/history",
        "GET /api/projects/{project}/history/families",
        "GET /api/projects/{project}/history/search",
        "PUT /api/projects/{project}/logo",
        "GET /api/projects/{project}/logo-candidates",
        "GET /api/projects/{project}/media",
        "GET /api/projects/{project}/media/{sha256}",
        "PUT /api/projects/{project}/name",
        "PUT /api/projects/{project}/snooze",
        "DELETE /api/projects/{project}/snooze",
        "GET /api/projects/{project}/worktrees",
        "POST /api/projects/{project}/worktrees",
        "POST /api/projects/{project}/worktrees/link",
        "GET /api/push/key",
        "GET /api/push/subscriptions",
        "POST /api/push/subscriptions",
        "DELETE /api/push/subscriptions",
        "GET /api/routine-runs",
        "GET /api/routine-runs/{run}",
        "GET /api/routines",
        "POST /api/routines",
        "PUT /api/routines/{routine}",
        "DELETE /api/routines/{routine}",
        "POST /api/routines/{routine}/run",
        "GET /api/routines/{routine}/runs",
        "GET /api/search",
        "GET /api/session",
        "GET /api/settings/appearance",
        "PUT /api/settings/appearance",
        "GET /api/settings/auto-summaries",
        "PUT /api/settings/auto-summaries",
        "POST /api/settings/auto-summaries/control",
        "POST /api/settings/auto-summaries/test",
        "GET /api/settings/bots",
        "PUT /api/settings/bots",
        "GET /api/settings/figure-templates",
        "GET /api/settings/figures",
        "PUT /api/settings/figures",
        "GET /api/settings/harness-presets",
        "PUT /api/settings/harness-presets",
        "GET /api/settings/idle-compaction",
        "PUT /api/settings/idle-compaction",
        "GET /api/settings/layout",
        "PUT /api/settings/layout",
        "GET /api/settings/notifications",
        "PUT /api/settings/notifications",
        "GET /api/settings/onboarding",
        "PUT /api/settings/onboarding",
        "GET /api/settings/semantic-search",
        "PUT /api/settings/semantic-search",
        "POST /api/settings/semantic-search/cancel",
        "POST /api/settings/semantic-search/install",
        "POST /api/settings/semantic-search/rebuild",
        "POST /api/settings/semantic-search/remove",
        "GET /api/settings/sidebar",
        "PUT /api/settings/sidebar",
        "GET /api/settings/status-labels",
        "POST /api/settings/status-labels",
        "DELETE /api/settings/status-labels/{label}",
        "GET /api/settings/tab-layouts/{scope}",
        "PUT /api/settings/tab-layouts/{scope}",
        "GET /api/settings/telemetry",
        "PUT /api/settings/telemetry",
        "GET /api/settings/updates",
        "PUT /api/settings/updates",
        "GET /api/settings/usage-plans",
        "PUT /api/settings/usage-plans",
        "POST /api/telemetry/feedback",
        "POST /api/telemetry/record",
        "POST /api/timers",
        "POST /api/updates/apply",
        "POST /api/updates/check",
        "POST /api/upload",
        "GET /api/usage",
        "GET /api/workbench",
        "GET /api/workbench/record",
        "DELETE /api/worktrees/{worktree}",
        "GET /api/worktrees/{worktree}/diff",
        "GET /api/worktrees/{worktree}/diff/file",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

async fn stop_signal() -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        _ = terminate.recv() => {}
    }
    Ok(())
}

async fn migrate() -> anyhow::Result<()> {
    let (_config, lock, app, _) = start(false).await?;
    app.db.close().await;
    lock.release().await;
    println!("app.db is up to date");
    Ok(())
}

async fn migration_status() -> anyhow::Result<()> {
    let config = ServerConfig::from_process()?;
    let file = config.app_database();
    match database::migration_state(&file).await? {
        None => println!("{} doesn't exist yet", file.display()),
        Some(state) => {
            for name in &state.applied {
                println!("ran      {name}");
            }
            for name in &state.pending {
                println!("pending  {name}");
            }
        }
    }
    Ok(())
}

const IMPORT_USAGE: &str = "usage: patterm-server import SOURCE TARGET [--reserve-gib N] [--rehearsal] [--secrets-key FILE]\n\
     \x20      patterm-server import SOURCE TARGET --cutover --ts-stopped [--swap]  (the live data directory, M8 runbook)";

/// `import`: imports a stopped TypeScript data directory into TARGET, which
/// must not exist for a fresh import. With `--swap`, the live directory is
/// atomically exchanged with the verified output.
async fn import(args: Vec<String>) -> anyhow::Result<()> {
    let mut paths = Vec::new();
    let mut options = patterm_server::import::Options {
        source: Default::default(),
        target: Default::default(),
        live: ServerConfig::data_dir_from_process()?,
        // 8 GiB, PLAN M8's operating reserve.
        reserve_bytes: 8 << 30,
        rehearsal: false,
        cutover: false,
        ts_stopped: false,
        swap: false,
        secrets_key: None,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rehearsal" => options.rehearsal = true,
            "--cutover" => options.cutover = true,
            "--ts-stopped" => options.ts_stopped = true,
            "--swap" => options.swap = true,
            "--secrets-key" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--secrets-key takes a file\n{IMPORT_USAGE}"))?;
                options.secrets_key = Some(std::path::PathBuf::from(path));
            }
            "--reserve-gib" => {
                let gib: u64 = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .ok_or_else(|| {
                        anyhow::anyhow!("--reserve-gib takes a number\n{IMPORT_USAGE}")
                    })?;
                options.reserve_bytes = gib << 30;
            }
            flag if flag.starts_with("--") => {
                anyhow::bail!("unknown option {flag}\n{IMPORT_USAGE}")
            }
            _ => paths.push(std::path::PathBuf::from(arg)),
        }
    }
    let [source, target] = <[std::path::PathBuf; 2]>::try_from(paths)
        .map_err(|_| anyhow::anyhow!("{IMPORT_USAGE}"))?;
    options.source = source;
    options.target = target;
    let report = patterm_server::import::run(options).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bounded_reads_refuse_one_byte_over_the_limit() {
        let mut exact = Cursor::new(vec![0u8; 16]);
        assert_eq!(
            read_bounded(&mut exact, 16, "input", "<memory>")
                .expect("the exact limit is accepted")
                .len(),
            16
        );
        let mut over = Cursor::new(vec![0u8; 17]);
        assert_eq!(
            read_bounded(&mut over, 16, "input", "<memory>")
                .expect_err("growth past the limit is refused")
                .to_string(),
            "input <memory> is larger than 16 bytes"
        );
    }
}
