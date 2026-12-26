//! What runs this process and how it's told to stop: systemd on Linux,
//! launchd on macOS, `patterm-service` on Windows.

use std::io;

/// Set when a supervisor runs the server.
pub const SERVICE_VARIABLE: &str = if SYSTEMD {
    "INVOCATION_ID"
} else {
    "PATTERM_SERVICE"
};

/// Whether systemd runs services here.
pub const SYSTEMD: bool = cfg!(not(any(windows, target_os = "macos")));

/// Variables that describe the server's own unit. A child inheriting them
/// would take them for its own.
pub const UNIT_VARIABLES: [&str; 9] = [
    SERVICE_VARIABLE,
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "MANAGERPID",
    "NOTIFY_SOCKET",
    "SYSTEMD_EXEC_PID",
    "XPC_SERVICE_NAME",
];

/// The unit this process was started as, which it has to
/// [`join`](Self::join). systemd has already done that on Linux.
#[derive(Debug)]
pub struct Assigned {
    #[cfg(any(windows, target_os = "macos"))]
    unit: Option<String>,
}

/// Reads the unit from the environment, so call it before replacing that.
pub fn assigned() -> Assigned {
    Assigned {
        #[cfg(any(windows, target_os = "macos"))]
        unit: std::env::var(crate::host::UNIT_VARIABLE).ok(),
    }
}

/// Keep this until the process is done: what its unit started and left
/// running ends with it.
#[derive(Debug)]
#[must_use]
pub struct Joined {
    #[cfg(target_os = "macos")]
    _membership: Option<crate::host::Membership>,
}

impl Assigned {
    /// Puts this process, and all it starts from now on, in its unit.
    /// Stopping the unit is then like SIGTERM: [`stop_requested`] resolves,
    /// and a process not waiting on that ends at once.
    pub fn join(self) -> io::Result<Joined> {
        #[cfg(windows)]
        if let Some(name) = self.unit {
            let membership = crate::host::Unit::new(name).join()?;
            // The thread holds the membership for the life of the process.
            std::thread::spawn(move || {
                let asked = membership.wait().is_ok();
                if asked && !unit_stop::WAITED_FOR.load(std::sync::atomic::Ordering::SeqCst) {
                    std::process::exit(0);
                }
                if asked {
                    unit_stop::ASKED.notify_one();
                }
                loop {
                    std::thread::park();
                }
            });
        }
        Ok(Joined {
            #[cfg(target_os = "macos")]
            _membership: self
                .unit
                .map(|name| crate::host::Unit::new(name).join())
                .transpose()?,
        })
    }
}

#[cfg(windows)]
mod unit_stop {
    use std::sync::atomic::AtomicBool;

    use tokio::sync::Notify;

    pub static WAITED_FOR: AtomicBool = AtomicBool::new(false);
    pub static ASKED: Notify = Notify::const_new();
}

/// Waits until this process is asked to stop: SIGTERM or Ctrl+C. On
/// Windows, which has no SIGTERM, its [unit](Assigned::join) being stopped,
/// the service closing its stdin, a closed console, sign-out or shutdown.
pub async fn stop_requested() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        unit_stop::WAITED_FOR.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut interrupt = windows::ctrl_c()?;
        let mut pause = windows::ctrl_break()?;
        let mut close = windows::ctrl_close()?;
        let mut logoff = windows::ctrl_logoff()?;
        let mut shutdown = windows::ctrl_shutdown()?;
        tokio::select! {
            () = unit_stop::ASKED.notified() => {}
            result = service_stop() => result?,
            _ = interrupt.recv() => {}
            _ = pause.recv() => {}
            _ = close.recv() => {}
            _ = logoff.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
    Ok(())
}

/// Resolves when the service closes this process's stdin, and never without
/// a service.
#[cfg(windows)]
async fn service_stop() -> io::Result<()> {
    if std::env::var_os(SERVICE_VARIABLE).is_none() {
        return std::future::pending().await;
    }
    // Its own thread: a runtime waits for its blocking reads when it shuts
    // down, and this one may never end.
    let (closed, wait) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = closed.send(io::copy(&mut io::stdin(), &mut io::sink()));
    });
    wait.await.map_err(io::Error::other)?.map(drop)
}
