//! The unit each host runs as: a transient systemd user unit on Linux, a
//! launchd job on macOS, a named job object on Windows. It outlives the
//! server, and stopping it ends everything it started.

#[cfg(any(windows, target_os = "macos"))]
pub use platform::{clear, is_active, start, stop_all};
#[cfg(not(any(windows, target_os = "macos")))]
pub use systemd::{clear, is_active, start, stop_all};

#[cfg(not(any(windows, target_os = "macos")))]
mod systemd {
    use std::path::Path;
    use std::process::Output;
    use std::time::Duration;

    use tokio::process::Command;

    use super::super::{Generation, HostError, Supervisor};

    const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(35);

    pub async fn start(
        unit: &str,
        generation: &Generation,
        environment: &Path,
    ) -> Result<(), HostError> {
        systemctl(
            "systemd-run",
            &[
                "--user".into(),
                "--quiet".into(),
                "--collect".into(),
                format!("--unit={unit}"),
                "--service-type=exec".into(),
                "--property=KillMode=control-group".into(),
                "--property=TimeoutStopSec=25".into(),
                "--property=UMask=0077".into(),
                // The host stays up when the kernel kills one of its children.
                "--property=OOMPolicy=continue".into(),
                format!("--working-directory={}", generation.dir.display()),
                format!("--setenv=PATTERM_HOST_ENV_FILE={}", environment.display()),
                "--".into(),
                generation.binary().display().to_string(),
                generation.role.as_str().into(),
                "--socket".into(),
                generation.socket().display().to_string(),
                "--host-id".into(),
                generation.id.clone(),
            ],
        )
        .await
        .map(drop)
    }

    pub async fn is_active(unit: &str) -> Result<bool, HostError> {
        let output = command("systemctl", &["--user", "is-active", "--quiet", unit]).await?;
        // 3 is inactive or failed, 4 is no such unit.
        match output.status.code() {
            Some(0) => Ok(true),
            Some(3 | 4) => Ok(false),
            _ => Err(failure("systemctl is-active", &output)),
        }
    }

    /// systemd has already ended all of a unit that stopped.
    pub async fn clear(_unit: &str) -> Result<(), HostError> {
        Ok(())
    }

    pub async fn stop_all(supervisor: &Supervisor) -> Result<(), HostError> {
        let pattern = format!("patterm-host-{}-*.service", supervisor.scope);
        systemctl("systemctl", &["--user".into(), "stop".into(), pattern])
            .await
            .map(drop)
    }

    async fn command(program: &str, args: &[&str]) -> Result<Output, HostError> {
        let output = tokio::time::timeout(
            SYSTEMCTL_TIMEOUT,
            Command::new(program).args(args).kill_on_drop(true).output(),
        )
        .await
        .map_err(|_| HostError::Setup(format!("{program} didn't finish in time")))?;
        Ok(output?)
    }

    async fn systemctl(program: &str, args: &[String]) -> Result<Output, HostError> {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = command(program, &args).await?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(failure(program, &output))
        }
    }

    fn failure(program: &str, output: &Output) -> HostError {
        let stderr = String::from_utf8_lossy(&output.stderr);
        HostError::Setup(format!(
            "{program} failed ({}): {}; check the systemd user journal",
            output.status,
            stderr.trim()
        ))
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    use patterm_platform::host::{UNIT_VARIABLE, Unit};

    use super::super::{Generation, HostError, Role, Supervisor};

    /// How long a host gets to stop by itself.
    const GRACE: Duration = Duration::from_secs(25);

    pub async fn start(
        unit: &str,
        generation: &Generation,
        environment: &Path,
    ) -> Result<(), HostError> {
        let name = unit.to_owned();
        let generation = generation.clone();
        let environment = environment.to_owned();
        blocking(move || {
            // What the journal holds on Linux: the host's own messages.
            let log = generation.dir.join("host.log");
            std::fs::File::create(&log)?;
            // The terminal role takes a Windows pipe's own name.
            let socket = match generation.role {
                Role::Terminal => patterm_platform::ipc::endpoint(&generation.socket())?,
                Role::Harness => generation.socket(),
            };
            let mut command = Command::new(generation.binary());
            command
                .arg(generation.role.as_str())
                .arg("--socket")
                .arg(socket)
                .args(["--host-id", &generation.id])
                .current_dir(&generation.dir)
                .env("PATTERM_HOST_ENV_FILE", environment)
                .env(UNIT_VARIABLE, &name);
            Unit::new(&name)
                .start(&mut command, Some(&log))
                .map_err(|error| failure(&error, &log))
        })
        .await
    }

    pub async fn is_active(unit: &str) -> Result<bool, HostError> {
        Ok(Unit::new(unit).is_active()?)
    }

    /// Ends what a unit that crashed left running.
    pub async fn clear(unit: &str) -> Result<(), HostError> {
        let unit = Unit::new(unit);
        blocking(move || Ok(unit.stop(GRACE)?)).await
    }

    pub async fn stop_all(supervisor: &Supervisor) -> Result<(), HostError> {
        let mut stops = tokio::task::JoinSet::new();
        for role in [Role::Terminal, Role::Harness] {
            for generation in supervisor.registered(role).await? {
                let unit = Unit::new(supervisor.unit(&generation));
                stops.spawn(blocking(move || Ok(unit.stop(GRACE)?)));
            }
        }
        let mut result = Ok(());
        while let Some(stopped) = stops.join_next().await {
            let stopped = stopped.unwrap_or_else(|error| Err(setup(error)));
            if stopped.is_err() {
                result = stopped;
            }
        }
        result
    }

    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
    ) -> Result<T, HostError> {
        tokio::task::spawn_blocking(work)
            .await
            .unwrap_or_else(|error| Err(setup(error)))
    }

    fn setup(error: impl std::fmt::Display) -> HostError {
        HostError::Setup(error.to_string())
    }

    fn failure(error: &std::io::Error, log: &Path) -> HostError {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        HostError::Setup(format!(
            "patterm-host failed to start ({error}): {}; see {}",
            text.trim(),
            log.display()
        ))
    }
}
