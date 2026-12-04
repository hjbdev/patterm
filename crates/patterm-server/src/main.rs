//! `patterm-server`: serves Patterm until stopped.
//!
//! - `patterm-server` serves.
//! - `patterm-server migrate` backs up `app.db` and runs its pending migrations.
//! - `patterm-server migrate:status` lists what has run and what is pending.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use axum::serve::ListenerExt as _;
use laravel::Application;
use laravel::foundation::LogGuard;
use patterm_server::access::ServerAccess;
use patterm_server::config::ServerConfig;
use patterm_server::history::HistoryService;
use patterm_server::hosts::Supervisor;
use patterm_server::lifecycle::Lifecycle;
use patterm_server::mcp::{self, McpSocket, Tools};
use patterm_server::peer::CheckedListener;
use patterm_server::runtime_lock::RuntimeLock;
use patterm_server::socket::Sockets;

use patterm_server::terminals::{self, Terminals, frames};
use patterm_server::timers::Timers;
use patterm_server::{backup, configure, database, processes, projects, search};

/// EX_TEMPFAIL: systemd's `Restart=on-failure` starts the service again.
const RESTART_EXIT_CODE: u8 = 75;
/// How long requests in flight get to finish once the server stops.
const DRAIN: Duration = Duration::from_secs(10);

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
    let command = std::env::args().nth(1);
    let result = runtime.block_on(async {
        match command.as_deref() {
            None | Some("serve") => serve().await,
            Some("migrate") => migrate().await.map(|()| 0),
            Some("migrate:status") => migration_status().await.map(|()| 0),
            Some("import:history") => import_history(std::env::args().skip(2).collect())
                .await
                .map(|()| 0),
            Some(other) => Err(anyhow::anyhow!(
                "unknown command `{other}`; use serve, migrate, migrate:status or import:history"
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

const IMPORT_USAGE: &str =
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
                .ok_or_else(|| anyhow::anyhow!("{name} needs a value\n{IMPORT_USAGE}"))
        };
        match arg.as_str() {
            "--bucket" => {
                let bucket: u64 = value("--bucket")?.parse().context(IMPORT_USAGE)?;
                anyhow::ensure!(bucket < 20, "{IMPORT_USAGE}");
                selection = patterm_history::Selection::Bucket(bucket);
            }
            "--reserve-gib" => {
                reserve_gib = value("--reserve-gib")?.parse().context(IMPORT_USAGE)?;
            }
            flag if flag.starts_with("--") => {
                anyhow::bail!("unknown option {flag}\n{IMPORT_USAGE}")
            }
            path => paths.push(std::path::PathBuf::from(path)),
        }
    }
    let [source, target] = <[_; 2]>::try_from(paths).map_err(|_| anyhow::anyhow!(IMPORT_USAGE))?;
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

/// Everything before serving: the lock, then the files it guards, then the
/// database, backed up before any migration runs.
async fn start() -> anyhow::Result<(ServerConfig, RuntimeLock, Application, LogGuard)> {
    let config = ServerConfig::from_process()?;
    // The service installer writes server-access.json under this lock.
    let lock = RuntimeLock::acquire(&config.data_dir).await?;
    let access = ServerAccess::load(&config.data_dir)?;
    let migrations = database::migrations();
    backup::before_migrations(&config.data_dir, &migrations).await?;
    let application = configure(config.clone(), access).create();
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
    Ok((config, lock, application, logging))
}

async fn serve() -> anyhow::Result<u8> {
    let (config, lock, application, _logging) = start().await?;
    application
        .scope(async || projects::ensure_personal_project(&config.data_dir).await)
        .await
        .map_err(failed("the Personal project could not be set up"))?;
    let rebuilt = application
        .scope(async || search::ensure_index().await)
        .await
        .map_err(failed("the search index could not be built"))?;
    if rebuilt {
        tracing::info!("rebuilt the app search index");
    }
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
    let mcp_path = config.data_dir.join("mcp.sock");
    let mcp_socket = application
        .scope(async || Ok::<_, laravel::Error>(McpSocket::start(&mcp_path, Tools::clone(&tools))))
        .await
        .map_err(failed("the MCP socket could not start"))?
        .with_context(|| format!("listening on {} failed", mcp_path.display()))?;

    let router = application
        .clone()
        .into_router()
        .layer(tower_http::compression::CompressionLayer::new());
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

    let code = tokio::select! {
        () = lifecycle.restart_requested() => RESTART_EXIT_CODE,
        () = lifecycle.quit_requested() => 0,
        () = terminals.lost() => {
            tracing::error!("a terminal host connection ended; restarting to reconnect");
            RESTART_EXIT_CODE
        }
        signal = stop_signal() => {
            signal?;
            0
        }
    };

    // Stop in the reverse of starting: sockets and listeners, the database,
    // then the lock. Upgraded sockets outlive axum's graceful shutdown, so
    // they're dropped first.
    lifecycle.begin_stopping();
    mcp_socket.stop();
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
    terminals::socket::release_on_leave(terminals.clone(), sockets);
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
            // Timers start once processes are reconciled, so restored
            // watchers see them as they are, and overdue ones fire now.
            let timers = laravel::resolve::<Timers>().await?;
            timers.restore().await?;
            timers.activate();
            laravel::task::spawn(Timers::run(timers));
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
    let (_config, lock, application, _logging) = start().await?;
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
