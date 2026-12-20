//! The commands, which are the same on every platform.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use patterm_platform::host::Unit;

use crate::install::Install;
use crate::platform;

const USAGE: &str = "usage: patterm-service run|start|stop|status\n       patterm-service job --unit NAME --log FILE --result FILE -- PROGRAM [ARGUMENT...]";

/// As `TimeoutStopSec` in deploy/patterm-server.service.
pub const STOP_GRACE: Duration = Duration::from_secs(25);
/// What `systemctl is-active` gives for a service that isn't running.
const INACTIVE: u8 = 3;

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
        ["run"] => platform::serve(&Install::find()?),
        ["start"] => {
            let install = Install::find()?;
            if !install.unit().is_active()? {
                // Reported here: the service itself has nobody to tell.
                install.settings()?;
                platform::start(&install)?;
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
    let output = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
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
