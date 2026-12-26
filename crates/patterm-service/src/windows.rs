//! Runs the server and watches it. Windows starts this at sign-in.

use std::fs::File;
use std::io::Write as _;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use patterm_platform::host::{ChildJob, spawn_in_job};
use patterm_platform::supervision::SERVICE_VARIABLE;

use crate::cli::STOP_GRACE;
use crate::install::{Install, open_log};

/// As `RestartSec` in deploy/patterm-server.service.
const RESTART_DELAY: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);

pub fn start(install: &Install) -> std::io::Result<()> {
    let mut command = Command::new(&install.service);
    command.arg("run").current_dir(&install.root);
    install.unit().start(&mut command, None)
}

fn start_server(
    install: &Install,
    settings: &[(String, String)],
    log: &File,
) -> std::io::Result<Server> {
    let mut command = Command::new(install.service.with_file_name("patterm-server.exe"));
    command
        .current_dir(&install.root)
        .envs(settings.iter().map(|(name, value)| (name, value)))
        .env(SERVICE_VARIABLE, "1")
        .stdin(Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?);
    let (child, job) = spawn_in_job(&mut command)?;
    Ok(Server { child, _job: job })
}

/// The running server. Dropping it ends everything it started except hosts.
struct Server {
    child: Child,
    _job: ChildJob,
}

impl Server {
    /// Closing its stdin asks the server to stop.
    fn stop(mut self) -> std::io::Result<()> {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + STOP_GRACE;
        while self.child.try_wait()?.is_none() && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        Ok(())
    }
}

pub fn serve(install: &Install) -> anyhow::Result<ExitCode> {
    let unit = install.unit().join_and_let_children_leave()?;
    let (asked, stop) = channel();
    std::thread::spawn(move || {
        // The unit must outlive this thread, which the process's end stops.
        let _ = unit.wait();
        let _ = asked.send(());
        loop {
            std::thread::park();
        }
    });
    loop {
        // Read again each time, so an edit applies at the next restart.
        let settings = install.settings()?;
        let mut log = open_log(&settings)?;
        let outcome = match start_server(install, &settings, &log) {
            Ok(server) => match watch(server, &stop)? {
                None => return Ok(ExitCode::SUCCESS),
                Some(status) if status.success() => return Ok(ExitCode::SUCCESS),
                Some(status) => format!("the server ended with {status}"),
            },
            Err(error) => format!("the server couldn't start: {error}"),
        };
        let _ = writeln!(log, "patterm-service: {outcome}; starting it again");
        if stop.recv_timeout(RESTART_DELAY) != Err(RecvTimeoutError::Timeout) {
            return Ok(ExitCode::SUCCESS);
        }
    }
}

/// The server's exit, or `None` once the service was asked to stop and has
/// stopped it.
fn watch(mut server: Server, stop: &Receiver<()>) -> std::io::Result<Option<ExitStatus>> {
    loop {
        if stop.recv_timeout(POLL) != Err(RecvTimeoutError::Timeout) {
            server.stop()?;
            return Ok(None);
        }
        if let Some(status) = server.child.try_wait()? {
            return Ok(Some(status));
        }
    }
}
