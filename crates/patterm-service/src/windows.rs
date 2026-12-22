//! The service itself.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail, ensure};
use patterm_platform::host::{ChildJob, Unit, spawn_in_job};
use patterm_platform::supervision::SERVICE_VARIABLE;

use crate::settings;

const USAGE: &str = "usage: patterm-service run|start|stop|status\n       patterm-service job --unit NAME --log FILE --result FILE -- PROGRAM [ARGUMENT...]";

/// As `TimeoutStopSec` and `RestartSec` in deploy/patterm-server.service.
const STOP_GRACE: Duration = Duration::from_secs(25);
const RESTART_DELAY: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);
/// What `systemctl is-active` gives for a service that isn't running.
const INACTIVE: u8 = 3;
/// A log past this is moved aside when the server next starts.
const MAX_LOG: u64 = 16 * 1024 * 1024;

pub fn main() -> ExitCode {
    patterm_platform::process::private_by_default();
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(error) => {
            // Reaches a caller that captures it, such as the installer.
            let _ = writeln!(std::io::stderr(), "patterm-service: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> anyhow::Result<ExitCode> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["run"] => serve(&Install::find()?),
        ["start"] => {
            let install = Install::find()?;
            let unit = install.unit();
            if !unit.is_active()? {
                // Reported here: the service itself has nobody to tell.
                install.settings()?;
                let mut command = Command::new(&install.service);
                command
                    .arg("run")
                    .current_dir(&install.root)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                unit.start(&mut command)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        ["stop"] => {
            // A little longer than the service gives the server.
            let grace = STOP_GRACE + Duration::from_secs(5);
            Install::find()?.unit().stop(grace)?;
            Ok(ExitCode::SUCCESS)
        }
        ["status"] => Ok(if Install::find()?.unit().is_active()? {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(INACTIVE)
        }),
        [
            "job",
            "--unit",
            unit,
            "--log",
            log,
            "--result",
            result,
            "--",
            program,
            ref rest @ ..,
        ] => job(unit, Path::new(log), Path::new(result), program, rest),
        _ => bail!("{USAGE}"),
    }
}

/// `<home>\versions\<version>\target\release\patterm-service.exe` and what
/// goes with it.
struct Install {
    home: PathBuf,
    root: PathBuf,
    service: PathBuf,
}

impl Install {
    /// This program's own install, by its real path: `current` may name
    /// another version by the time an agent uses a path below it.
    fn find() -> anyhow::Result<Self> {
        let service = patterm_platform::fs::canonicalize(std::env::current_exe()?)?;
        let root = service
            .ancestors()
            .nth(3)
            .context("patterm-service isn't in <root>\\target\\<profile>")?
            .to_owned();
        let home = root
            .parent()
            .filter(|versions| versions.file_name().is_some_and(|name| name == "versions"))
            .and_then(Path::parent)
            .context("patterm-service runs only from a release install")?
            .to_owned();
        Ok(Self {
            home,
            root,
            service,
        })
    }

    /// One service per install directory. Unit names are shared by every user
    /// of the machine, so the directory is part of it.
    fn unit(&self) -> Unit {
        let home = patterm_platform::path::key(&self.home.to_string_lossy());
        // FNV-1a: the name must stay the same between versions of Patterm.
        let hash = home.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        Unit::new(format!("patterm-{hash:016x}.service"))
    }

    fn settings(&self) -> anyhow::Result<Vec<(String, String)>> {
        let file = self.home.join("patterm.env");
        std::fs::read_to_string(&file)
            .map(|text| settings::parse(&text))
            .with_context(|| format!("reading {}", file.display()))
    }

    fn server(&self, settings: &[(String, String)], log: &File) -> std::io::Result<Server> {
        let mut command = Command::new(self.service.with_file_name("patterm-server.exe"));
        command
            .current_dir(&self.root)
            .envs(settings.iter().map(|(name, value)| (name, value)))
            .env(SERVICE_VARIABLE, "1")
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?);
        let (child, job) = spawn_in_job(&mut command)?;
        Ok(Server { child, _job: job })
    }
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

fn serve(install: &Install) -> anyhow::Result<ExitCode> {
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
        let outcome = match install.server(&settings, &log) {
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

/// `<data>\logs\server.log`: what the journal holds on Linux.
fn open_log(settings: &[(String, String)]) -> anyhow::Result<File> {
    let data = settings
        .iter()
        .find(|(name, _)| name == "PATTERM_DATA_DIR")
        .map(|(_, value)| PathBuf::from(value))
        .context("patterm.env has no PATTERM_DATA_DIR")?;
    let directory = data.join("logs");
    patterm_platform::fs::create_private_dir(&data)?;
    patterm_platform::fs::create_private_dir(&directory)?;
    let path = directory.join("server.log");
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > MAX_LOG) {
        let _ = std::fs::rename(&path, directory.join("server.previous.log"));
    }
    Ok(OpenOptions::new().create(true).append(true).open(path)?)
}

/// Runs a program as its own unit and records how it ended, so the server can
/// follow an installer that restarts it.
fn job(
    unit: &str,
    log: &Path,
    result: &Path,
    program: &str,
    args: &[&str],
) -> anyhow::Result<ExitCode> {
    let _unit = Unit::new(unit).join_and_let_children_leave()?;
    let output = OpenOptions::new().create(true).append(true).open(log)?;
    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .status();
    let code = match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            std::fs::write(result, format!("{error}"))?;
            return Err(error).with_context(|| format!("starting {program}"));
        }
    };
    std::fs::write(result, code.to_string())?;
    ensure!(code == 0, "{program} ended with {code}");
    Ok(ExitCode::SUCCESS)
}
