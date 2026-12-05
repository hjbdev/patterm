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
use laravel::Application;
use laravel::foundation::LogGuard;
use patterm_server::access::ServerAccess;
use patterm_server::agents::Agents;
use patterm_server::config::ServerConfig;
use patterm_server::harness::Harnesses;
use patterm_server::harnesses::models::ModelCatalog;
use patterm_server::history::HistoryService;
use patterm_server::hosts::Supervisor;
use patterm_server::lifecycle::Lifecycle;
use patterm_server::mcp::external::service::External;
use patterm_server::mcp::{self, McpSocket, Tools};
use patterm_server::peer::CheckedListener;
use patterm_server::remote::{self, Plan, RemoteStatus, Tailscale};
use patterm_server::runtime_lock::RuntimeLock;
use patterm_server::secrets::{self, Secrets, proxy::Proxy};
use patterm_server::socket::Sockets;

use patterm_server::bots::Bots;
use patterm_server::browser::Browsers;
use patterm_server::pairing::Peers;
use patterm_server::routines::Routines;
use patterm_server::terminals::{self, Terminals, frames};
use patterm_server::timers::Timers;
use patterm_server::updates::Updates;
use patterm_server::{backup, configure, database, processes, projects, search};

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
async fn start(
    serving: bool,
) -> anyhow::Result<(
    ServerConfig,
    RuntimeLock,
    Application,
    LogGuard,
    Option<Plan>,
)> {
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
    let migrations = database::migrations();
    backup::before_migrations(&config.data_dir, &migrations).await?;
    let mut builder = configure(config.clone(), access);
    if let Some(plan) = &plan {
        let status = RemoteStatus::new(plan.mode, plan.origin.clone(), plan.warnings.clone());
        builder = builder.with_services(move |app| {
            app.instance(status);
        });
    }
    let application = builder.create();
    let logging = application
        .init_logging()
        .context("Laravel's logger could not start")?;
    application
        .boot()
        .await
        .map_err(failed("Laravel could not boot"))?;
    let ran = application
        .scope(async || database::migrate(&migrations).await)
        .await
        .map_err(failed("migrating app.db failed"))?;
    if ran > 0 {
        tracing::info!(migrations = ran, "migrated app.db");
    }
    Ok((config, lock, application, logging, plan))
}

async fn serve() -> anyhow::Result<u8> {
    let (config, lock, application, _logging, plan) = start(true).await?;
    for warning in plan.iter().flat_map(|plan| &plan.warnings) {
        tracing::warn!("{warning}");
    }
    application
        .scope(async || projects::ensure_personal_project(&config.data_dir).await)
        .await
        .map_err(failed("the Personal project could not be set up"))?;
    let pruned = application
        .scope(async || patterm_server::notifications::prune().await)
        .await
        .map_err(failed("old notifications could not be pruned"))?;
    if pruned > 0 {
        tracing::info!(notifications = pruned, "pruned old notifications");
    }
    let rebuilt = application
        .scope(async || search::ensure_index().await)
        .await
        .map_err(failed("the search index could not be built"))?;
    if rebuilt {
        tracing::info!("rebuilt the app search index");
    }
    // Tool listings read the figures switch without the database.
    application
        .scope(async || patterm_server::figures::enabled().await)
        .await
        .map_err(failed("the figures setting could not be read"))?;
    let figures = application
        .resolve::<patterm_server::figures::Figures>()
        .await;
    tokio::spawn(async move { figures.videos.prune().await });
    let lifecycle = application.resolve::<Lifecycle>().await;
    let sockets = application.resolve::<Sockets>().await;
    let terminals = application.resolve::<Terminals>().await;
    start_terminals(&application, &terminals, &sockets).await?;
    let history = application.resolve::<HistoryService>().await;
    let history = application
        .scope(async || {
            history
                .start(&config.data_dir, &config.history_home, true)
                .await
        })
        .await
        .map_err(failed("conversation history could not open"))?;
    let usage = application
        .scope(async || Ok::<_, laravel::Error>(laravel::task::spawn(patterm_server::usage::run())))
        .await
        .map_err(failed("usage could not start"))?;
    let telemetry = application
        .resolve::<patterm_server::telemetry::Telemetry>()
        .await;
    telemetry.set_channels(
        application
            .routes()
            .iter()
            .filter(|route| route.uri.starts_with("/api/"))
            .flat_map(|route| {
                route
                    .methods
                    .iter()
                    .filter(|method| *method != "HEAD")
                    .map(|method| format!("{method} {}", route.uri))
            })
            .collect(),
    );
    let telemetry_loop = application
        .scope(async || {
            let telemetry = laravel::resolve::<patterm_server::telemetry::Telemetry>().await?;
            Ok::<_, laravel::Error>(laravel::task::spawn(async move { telemetry.run().await }))
        })
        .await
        .map_err(failed("telemetry could not start"))?;
    let tools = application.resolve::<mcp::Tools>().await;
    application
        .scope(async || tools.refresh_availability().await)
        .await
        .map_err(failed("tool availability could not be read"))?;
    let mcp_path = config.mcp_socket();
    let mcp_socket = application
        .scope(async || Ok::<_, laravel::Error>(McpSocket::start(&mcp_path, Tools::clone(&tools))))
        .await
        .map_err(failed("the MCP socket could not start"))?
        .with_context(|| format!("listening on {} failed", mcp_path.display()))?;
    // External MCP servers: the token coordinator, sign-in, the hub and the
    // HTTP proxy, which the helpers and Settings use.
    let external = application.resolve::<External>().await;
    application
        .scope(async || {
            external
                .start(&config.data_dir, &config.public_origin)
                .await
        })
        .await
        .map_err(failed("external MCP servers could not start"))?;
    let harnesses = application.resolve::<Harnesses>().await;
    let supervisor = application.resolve::<Supervisor>().await;
    let held = harnesses
        .reconnect(&supervisor)
        .await
        .context("reconnecting to the harness hosts failed")?;
    let agents: std::sync::Arc<Agents> = application.resolve::<Agents>().await.into();
    let frames = harnesses.take_frames();
    application
        .scope(async || {
            if let Some(frames) = frames {
                laravel::task::spawn(std::sync::Arc::clone(&agents).run(frames));
            }
            agents.reconcile(held).await?;
            // Hibernated agents are known only once reconciled.
            laravel::task::spawn(patterm_server::agents::hibernation::run(
                std::sync::Arc::clone(&agents),
            ));
            // Turns running before this start count from their last change.
            patterm_server::notifications::activity::resume_turns().await?;
            Ok::<_, laravel::Error>(())
        })
        .await
        .map_err(failed("reconciling agents failed"))?;
    let summaries: std::sync::Arc<patterm_server::auto_summaries::AutoSummaries> = application
        .resolve::<patterm_server::auto_summaries::AutoSummaries>()
        .await
        .into();
    application
        .scope(async move || summaries.start().await)
        .await
        .map_err(failed("automatic summaries could not start"))?;
    let catalog = application.resolve::<ModelCatalog>().await;
    application
        .scope(async || {
            // Routines and bots start once agents are reconciled and the
            // installed CLIs are found, so runs see which agents survived,
            // overdue ones can launch theirs, and bots that are still
            // running are kept.
            let routines = laravel::resolve::<Routines>().await?;
            let bots = laravel::resolve::<Bots>().await?;
            laravel::task::spawn(Routines::run(laravel::container::Inject::clone(&routines)));
            patterm_server::harnesses::start(catalog, move || {
                routines.ready();
                bots.ready();
                patterm_server::bots::relay::Relay::start();
                patterm_server::bots::discord::Discord::start();
            });
            Ok::<_, laravel::Error>(())
        })
        .await
        .map_err(failed("harness discovery could not start"))?;
    let secrets = application.resolve::<Secrets>().await;
    let secret_proxy = application
        .scope(async || {
            let proxy = Proxy::start(&config.data_dir, secrets.clone()).await;
            laravel::task::spawn(secrets::sweep(secrets.clone()));
            Ok::<_, laravel::Error>(proxy)
        })
        .await
        .map_err(failed("the secrets proxy could not start"))?
        .context("the secrets proxy could not start")?;
    // Paired hosts: relay their owner's requests through these routes, dial
    // outbound peers and send messages still waiting.
    let routes = application.clone().into_router();
    let peers = application.resolve::<Peers>().await;
    patterm_server::relay::start(&peers, Sockets::clone(&sockets), routes.clone());
    application
        .scope(async || peers.start().await)
        .await
        .map_err(failed("the paired host links could not start"))?;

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
    if let Some(plan) = &plan {
        let tailscale = application.resolve::<Tailscale>().await;
        if let Some(warning) = remote::apply_route(plan, config.port, &tailscale).await {
            application.resolve::<RemoteStatus>().await.warn(warning);
        }
    }

    let code = tokio::select! {
        () = lifecycle.restart_requested() => RESTART_EXIT_CODE,
        () = lifecycle.quit_requested() => 0,
        () = terminals.lost() => {
            tracing::error!("a terminal host connection ended; restarting to reconnect");
            RESTART_EXIT_CODE
        }
        () = harnesses.lost() => {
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
    let routines = application.resolve::<Routines>().await;
    let bots = application.resolve::<Bots>().await;
    routines.shut_down();
    bots.shut_down();
    application
        .resolve::<patterm_server::bots::discord::Discord>()
        .await
        .shut_down();
    let drained = tokio::join!(
        tokio::time::timeout(DRAIN, routines.drain()),
        tokio::time::timeout(DRAIN, bots.drain()),
    );
    if drained.0.is_err() {
        tracing::warn!("routine launches were still under way at shutdown");
    }
    if drained.1.is_err() {
        tracing::warn!("bot launches were still under way at shutdown");
    }
    // The stopping flag is published after the launches drain, as before;
    // install admission already closed above.
    lifecycle.begin_stopping();
    mcp_socket.stop();
    // Other hosts reconnect when this one returns.
    application.scope(async || peers.stop()).await;
    // Commands holding secrets end with the server.
    secrets.runner.stop(|_| false);
    secret_proxy.stop().await;
    external.stop().await;
    application.resolve::<Updates>().await.stop();
    let browsers = application.resolve::<Browsers>().await;
    let stopped = application.scope(async || browsers.stop_all().await);
    if tokio::time::timeout(DRAIN, stopped).await.is_err() {
        tracing::warn!("agent browsers did not stop in time");
    }
    application
        .resolve::<patterm_server::auto_summaries::AutoSummaries>()
        .await
        .stop()
        .await;
    history.stop().await;
    usage.abort();
    stop.send_replace(true);
    let drained = tokio::time::timeout(DRAIN, async {
        sockets.stop().await;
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
    let sent = application
        .scope(async || {
            telemetry.stop().await;
            Ok::<_, laravel::Error>(())
        })
        .await;
    if let Err(error) = sent {
        tracing::debug!(%error, "telemetry did not stop cleanly");
    }
    if let Err(error) = telemetry_loop.await {
        tracing::debug!(%error, "the telemetry task failed");
    }
    history.close().await;
    application
        .resolve::<laravel::db::DatabaseManager>()
        .await
        .shutdown()
        .await;
    lock.release().await;
    tracing::info!(exit = code, "Patterm stopped");
    Ok(code)
}

/// Connects to the terminal hosts, starting this build's if needed, and
/// settles the process rows with what they still run.
async fn start_terminals(
    application: &Application,
    terminals: &laravel::container::Inject<Terminals>,
    sockets: &Sockets,
) -> anyhow::Result<()> {
    let supervisor = application.resolve::<Supervisor>().await;
    let (inventory, host_frames) = terminals
        .start(&supervisor)
        .await
        .context("starting the terminal hosts failed")?;
    let peers = application.resolve::<Peers>().await;
    terminals::socket::release_on_leave(terminals.clone(), sockets, Peers::clone(&peers));
    let terminals = terminals.clone();
    let sockets = sockets.clone();
    application
        .scope(async || {
            let ended = processes::reconcile(&inventory).await?;
            patterm_server::context::todos::reconcile_leases().await?;
            if ended > 0 {
                tracing::info!(
                    processes = ended,
                    "processes ended while the server was down"
                );
            }
            laravel::task::spawn(frames::consume(terminals, sockets, host_frames));
            let recovered = patterm_server::bots::inbox::recover().await?;
            if recovered.released > 0 || recovered.uncertain > 0 {
                tracing::info!(
                    released = recovered.released,
                    uncertain = recovered.uncertain,
                    "recovered interrupted Focus claims"
                );
            }
            // Timers start once processes are reconciled, so restored
            // watchers see them as they are, and overdue ones fire now.
            let timers = laravel::resolve::<Timers>().await?;
            timers.restore().await?;
            // A bot's overdue timer waits for the session that adopts it.
            laravel::resolve::<Bots>()
                .await?
                .hold_at_start(&timers)
                .await?;
            timers.activate();
            laravel::task::spawn(Timers::run(timers));
            // A project wake that fell due while the server was down happens
            // now, after reconciliation, as routines do.
            let snoozes = laravel::resolve::<patterm_server::snooze::ProjectSnoozes>().await?;
            laravel::task::spawn(patterm_server::snooze::ProjectSnoozes::run(snoozes));
            // Before any activity event, as agents reconnect after this.
            laravel::resolve::<patterm_server::agents::compaction::IdleCompaction>()
                .await?
                .start()
                .await?;
            let browsers = laravel::resolve::<Browsers>().await?;
            browsers.reap().await?;
            patterm_server::browser::preview::clear(&browsers).await;
            laravel::task::spawn(async move { browsers.run().await });
            let updates = laravel::resolve::<Updates>().await?;
            updates.confirm_pending().await?;
            laravel::task::spawn(async move { updates.run().await });
            Ok::<_, laravel::Error>(())
        })
        .await
        .map_err(failed("reconciling processes failed"))
}

/// Laravel's errors aren't `std::error::Error`, so they convert by message.
fn failed(context: &'static str) -> impl FnOnce(laravel::Error) -> anyhow::Error {
    move |error| anyhow::anyhow!("{context}: {error:#}")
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
    let (_config, lock, application, _logging, _) = start(false).await?;
    application
        .resolve::<laravel::db::DatabaseManager>()
        .await
        .shutdown()
        .await;
    lock.release().await;
    println!("app.db is up to date");
    Ok(())
}

async fn migration_status() -> anyhow::Result<()> {
    let config = ServerConfig::from_process()?;
    let migrations = database::migrations();
    let file = config.app_database();
    match database::migration_state(&file, &migrations).await? {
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
