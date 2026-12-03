//! M0.8 spike binary.
//!   m08 setup                 write scratch/data/server-access.json (password "correct horse")
//!   m08 serve                 Patterm-style serve: lock, services, 2 uid-checked listeners, exit 75 on restart
//!   m08 framework <args>      Laravel's own Application::run (e.g. `framework route:list`)
//!   m08 lockcheck             runtime.lock.db protocol, cross-process against Node
//!   m08 dbcheck               FTS5, triggers, pragmas, VACUUM INTO, pools
//!   m08 bench <history.db>    representative history queries: Laravel/SQLx vs native SQLx vs rusqlite
//!   m08 wsprobe               WebSocket client checks against a running `serve`
mod bench;
mod dbcheck;
mod peer;
mod probe;

use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let command = args.get(1).map(String::as_str).unwrap_or("serve");
    match command {
        "framework" => {
            // Laravel's own entry: commands (route:list, migrate, ...) and its single-listener serve.
            unsafe { std::env::set_var("APP_ENV", "local") };
            let app = app::configure().create();
            // Application::run reads argv itself; strip our "framework" word by re-exec-free trick:
            let _ = args;
            app.run()
        }
        "setup" => {
            let dir = app::data_dir();
            std::fs::create_dir_all(&dir).unwrap();
            let stored = app::access::Stored {
                version: 1,
                password: Some(app::access::hash_password("correct horse")),
                secret: {
                    use base64::Engine as _;
                    use rand::RngCore;
                    let mut b = [0u8; 32];
                    rand::thread_rng().fill_bytes(&mut b);
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
                },
            };
            std::fs::write(dir.join("server-access.json"), serde_json::to_string_pretty(&stored).unwrap()).unwrap();
            println!("wrote {}", dir.join("server-access.json").display());
            ExitCode::SUCCESS
        }
        other => {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let code = rt.block_on(async {
                match other {
                    "serve" => serve().await,
                    "lockcheck" => dbcheck::lockcheck().await,
                    "dbcheck" => dbcheck::dbcheck().await,
                    "bench" => bench::bench(args.get(2).cloned().expect("history.db path")).await,
                    "wsprobe" => probe::wsprobe().await,
                    "verify" => {
                        // verify a hash produced by Node: m08 verify <encoded> <password>
                        let ok = app::access::verify_password(&args[3], &args[2]);
                        println!("verify={ok}");
                        if ok { 0 } else { 1 }
                    }
                    _ => {
                        eprintln!("unknown command");
                        2
                    }
                }
            });
            rt.shutdown_timeout(std::time::Duration::from_secs(1));
            ExitCode::from(code)
        }
    }
}

/// Long-lived services started in order and stopped in reverse.
struct Services {
    running: Vec<(&'static str, Box<dyn FnOnce() -> futures_util::future::BoxFuture<'static, ()> + Send>)>,
    started: Instant,
}

impl Services {
    fn log(&self, what: &str) {
        eprintln!("[{:>6} ms] {what}", self.started.elapsed().as_millis());
    }
    fn add(&mut self, name: &'static str, stop: impl FnOnce() -> futures_util::future::BoxFuture<'static, ()> + Send + 'static) {
        self.log(&format!("started {name}"));
        self.running.push((name, Box::new(stop)));
    }
    async fn stop_all(mut self) {
        while let Some((name, stop)) = self.running.pop() {
            stop().await;
            self.log(&format!("stopped {name}"));
        }
    }
}

async fn serve() -> u8 {
    use futures_util::FutureExt;
    let dir = app::data_dir();
    let mut services = Services { running: Vec::new(), started: Instant::now() };

    // 1. Runtime lock before any database or worker.
    let lock = match dbcheck::acquire_lock(&dir).await {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("runtime lock unavailable: {e}");
            return 1;
        }
    };
    services.add("runtime-lock", move || async move { drop(lock) }.boxed());

    // 2. The Laravel application (config, container, DB manager; pools open lazily).
    let application = app::configure().create();
    if let Err(e) = application.boot().await {
        eprintln!("boot failed: {e:#}");
        return 1;
    }
    let guard = application.resolve::<app::Guard>().await;

    // 3. Services Patterm starts at boot.
    let sock_path = dir.join("mcp.sock");
    let _ = std::fs::remove_file(&sock_path);
    let mcp = tokio::net::UnixListener::bind(&sock_path).unwrap();
    let mcp_task = tokio::spawn(async move {
        loop {
            if let Ok((mut s, _)) = mcp.accept().await {
                use tokio::io::AsyncWriteExt;
                let _ = s.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"hello\"}\n").await;
            }
        }
    });
    services.add("mcp-socket", move || async move { mcp_task.abort(); let _ = mcp_task.await; }.boxed());

    let (timer_stop, mut timer_rx) = tokio::sync::oneshot::channel::<()>();
    let timers = tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
        loop {
            tokio::select! { _ = tick.tick() => {}, _ = &mut timer_rx => { eprintln!("  timers: persisting deadlines"); break; } }
        }
    });
    services.add("timers", move || async move { let _ = timer_stop.send(()); let _ = timers.await; }.boxed());
    services.add("host-clients", || async { tokio::time::sleep(std::time::Duration::from_millis(50)).await; eprintln!("  host-clients: detached, hosts keep running") }.boxed());

    // 4. HTTP: Laravel's router served by our own axum::serve on two listeners, each with a
    //    per-connection uid check. Graceful shutdown on SIGTERM/SIGINT (exit 0) or /api/restart (exit 75).
    let router = application.clone().into_router();
    let (stop_tx, _) = tokio::sync::broadcast::channel::<()>(1);
    let mut servers = Vec::new();
    let expected_uid = std::env::var("M08_EXPECT_UID").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| unsafe { libc::getuid() });
    for addr in ["127.0.0.1:47180", "127.0.0.2:47181"] {
        let listener = peer::CheckedListener::bind(addr, expected_uid).await.unwrap();
        let rejected = listener.rejected.clone();
        let mut stop = stop_tx.subscribe();
        let make = router.clone().into_make_service_with_connect_info::<std::net::SocketAddr>();
        servers.push(tokio::spawn(async move {
            use laravel::axum::serve::ListenerExt as _;
            let r = laravel::axum::serve(listener.tap_io(|_| ()), make).with_graceful_shutdown(async move { let _ = stop.recv().await; }).await;
            (r, rejected)
        }));
        services.log(&format!("listening on {addr}"));
    }

    let restart = async { guard.restart.notified().await };
    let code = tokio::select! {
        _ = restart => { services.log("restart requested"); 75 }
        _ = tokio::signal::ctrl_c() => { services.log("SIGINT"); 0 }
        _ = sigterm() => { services.log("SIGTERM"); 0 }
    };
    let _ = stop_tx.send(());
    // Bounded drain (WebSockets are long-lived; Patterm closes them itself).
    for s in servers {
        match tokio::time::timeout(std::time::Duration::from_secs(3), s).await {
            Ok(Ok((_, rejected))) => services.log(&format!("listener drained; uid-rejected connections: {}", rejected.load(std::sync::atomic::Ordering::Relaxed))),
            _ => services.log("listener drain timed out"),
        }
    }
    eprintln!("  slow-consumer disconnects: {}", guard.slow_disconnects.load(std::sync::atomic::Ordering::Relaxed));
    // Close Laravel's pools before the lock goes.
    let manager = application.resolve::<laravel::db::DatabaseManager>().await;
    manager.shutdown().await;
    services.log("database pools closed");
    services.stop_all().await;
    eprintln!("exit {code}");
    code
}

async fn sigterm() {
    let mut s = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    s.recv().await;
}
