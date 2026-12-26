//! The service is a launchd agent, which starts the server again when it fails
//! or asks for a restart. This becomes the server, as launchd can't read
//! `patterm.env` itself.

use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitCode, Stdio};

use anyhow::Context as _;
use patterm_platform::supervision::SERVICE_VARIABLE;

use crate::install::{Install, open_log};

/// Registers the service through `current`, so an update needn't.
pub fn start(install: &Install) -> std::io::Result<()> {
    let current = install.home.join("current");
    let mut command = Command::new(current.join("target/release/patterm-service"));
    command.arg("run").current_dir(current);
    install.unit().start_and_keep(&mut command)
}

pub fn serve(install: &Install) -> anyhow::Result<ExitCode> {
    let settings = install.settings()?;
    let log = open_log(&settings)?;
    let server = install.service.with_file_name("patterm-server");
    let mut command = Command::new(&server);
    // launchd sets no locale, and without one programs print only ASCII.
    if ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        command.env("LC_CTYPE", "UTF-8");
    }
    let error = command
        .current_dir(&install.root)
        .envs(settings)
        .env(SERVICE_VARIABLE, "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .exec();
    Err(error).with_context(|| format!("starting {}", server.display()))
}
