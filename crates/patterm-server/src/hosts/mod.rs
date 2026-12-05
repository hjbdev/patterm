//! `patterm-host` processes: one per role and build generation, each a
//! transient systemd user unit, so restarting the server never stops a PTY or
//! an agent.
//!
//! A generation is the build ID of the `patterm-host` binary beside the
//! server: the first 12 hex digits of its SHA-256. Its directory,
//! `<data>/hosts/<role>/<id>/`, holds a private copy of that binary (so a
//! rebuild never changes a running generation) and the control socket. Unit
//! names carry a hash of the data directory, so a server on a scratch
//! directory never touches another server's hosts.
//!
//! What a role does with older generations is the role's business: terminal
//! hosts keep theirs until Quit, because background jobs can outlive every
//! PTY in them; harness hosts drain, exiting once their last session stops.

mod connection;

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::process::Command;
use tokio::sync::mpsc;

pub use connection::{Frame, HostConnection};
use crate::error::AppError;

const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(35);
/// A Unix socket path is at most 108 bytes, with its terminating NUL.
const MAX_SOCKET_PATH: usize = 103;
/// Variables systemd sets for the server's own unit. A terminal inheriting
/// them would think its output goes to the server's journal.
const UNIT_VARIABLES: [&str; 8] = [
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "MANAGERPID",
    "NOTIFY_SOCKET",
    "SYSTEMD_EXEC_PID",
];

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("host I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("host request could not be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("{0}")]
    Refused(String),
    /// A `harness.start` refusal with a stable reason, for a launch the
    /// caller can retry another way.
    #[error("{message}")]
    StartRefused { message: String, reason: String },
    #[error("the host didn't answer {0} in time")]
    Timeout(String),
    #[error("the host connection was lost; the command was not retried")]
    ConnectionLost,
    #[error("host protocol error: {0}")]
    Protocol(String),
    /// Installing, checking or starting a host: its binary, directories and
    /// systemd units.
    #[error("{0}")]
    Setup(String),
}

impl HostError {
    /// As an API error: a host's refusal is the request's fault; anything
    /// else means the host is unavailable.
    pub fn into_http(self) -> AppError {
        let status = match self {
            Self::Refused(_) | Self::StartRefused { .. } => StatusCode::CONFLICT,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        AppError::http(status, self.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Terminal,
    Harness,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Harness => "harness",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    pub role: Role,
    pub id: String,
    pub dir: PathBuf,
}

impl Generation {
    pub fn socket(&self) -> PathBuf {
        self.dir.join("control.sock")
    }

    fn binary(&self) -> PathBuf {
        self.dir.join("patterm-host")
    }
}

#[derive(Debug, Deserialize)]
struct Handshake {
    protocol_version: u32,
    role: String,
    host_id: String,
}

/// Starts, finds and stops this data directory's hosts.
#[derive(Debug)]
pub struct Supervisor {
    root: PathBuf,
    binary: PathBuf,
    /// Distinguishes this data directory's units from any other server's.
    scope: String,
}

impl Supervisor {
    pub fn new(data_dir: &Path, binary: PathBuf) -> Self {
        let digest = Sha256::digest(data_dir.as_os_str().as_encoded_bytes());
        Self {
            root: data_dir.join("hosts"),
            binary,
            scope: hex(&digest[..4]),
        }
    }

    /// The generation of the `patterm-host` binary this server ships with,
    /// installed into its private directory.
    pub async fn current(&self, role: Role) -> Result<Generation, HostError> {
        let binary = tokio::fs::read(&self.binary).await.map_err(|error| {
            HostError::Setup(format!(
                "patterm-host is missing at {}: {error}",
                self.binary.display()
            ))
        })?;
        let generation = self.generation(role, hex(&Sha256::digest(&binary)[..6]));
        if generation.socket().as_os_str().len() > MAX_SOCKET_PATH {
            return Err(HostError::Setup(
                "the data directory's path is too long for host sockets".to_owned(),
            ));
        }
        for directory in [&self.root, &self.root.join(role.as_str()), &generation.dir] {
            private_directory(directory).await?;
        }
        match tokio::fs::read(generation.binary()).await {
            Ok(installed) if installed == binary => {}
            Ok(_) => {
                return Err(HostError::Setup(format!(
                    "{} doesn't match its generation",
                    generation.binary().display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let temporary = generation
                    .dir
                    .join(format!("patterm-host.{}.tmp", std::process::id()));
                write_new(&temporary, &binary, 0o700).await?;
                tokio::fs::rename(&temporary, generation.binary()).await?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(generation)
    }

    /// Every generation of `role` with a directory, running or not.
    pub async fn registered(&self, role: Role) -> Result<Vec<Generation>, HostError> {
        let mut generations = Vec::new();
        let mut entries = match tokio::fs::read_dir(self.root.join(role.as_str())).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(generations),
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().await?.is_dir() && is_generation_id(&name) {
                generations.push(self.generation(role, name));
            }
        }
        Ok(generations)
    }

    /// Starts the generation's unit unless it is already running. Its
    /// processes get `environment`, passed through a private file.
    pub async fn start(
        &self,
        generation: &Generation,
        environment: &HashMap<String, String>,
    ) -> Result<(), HostError> {
        if self.is_active(generation).await? {
            return Ok(());
        }
        let file = generation.dir.join("environment.json");
        let _ = tokio::fs::remove_file(&file).await;
        write_new(&file, &serde_json::to_vec(environment)?, 0o600).await?;
        let started = systemctl(
            "systemd-run",
            &[
                "--user".into(),
                "--quiet".into(),
                "--collect".into(),
                format!("--unit={}", self.unit(generation)),
                "--service-type=exec".into(),
                "--property=KillMode=control-group".into(),
                "--property=TimeoutStopSec=25".into(),
                "--property=UMask=0077".into(),
                // The host stays up when the kernel kills one of its children.
                "--property=OOMPolicy=continue".into(),
                format!("--working-directory={}", generation.dir.display()),
                format!("--setenv=PATTERM_HOST_ENV_FILE={}", file.display()),
                "--".into(),
                generation.binary().display().to_string(),
                generation.role.as_str().into(),
                "--socket".into(),
                generation.socket().display().to_string(),
                "--host-id".into(),
                generation.id.clone(),
            ],
        )
        .await;
        if started.is_err() {
            let _ = tokio::fs::remove_file(&file).await;
        }
        started.map(drop)
    }

    pub async fn is_active(&self, generation: &Generation) -> Result<bool, HostError> {
        let output = command(
            "systemctl",
            &["--user", "is-active", "--quiet", &self.unit(generation)],
        )
        .await?;
        // 3 is inactive or failed, 4 is no such unit.
        match output.status.code() {
            Some(0) => Ok(true),
            Some(3 | 4) => Ok(false),
            _ => Err(failure("systemctl is-active", &output)),
        }
    }

    /// Connects to a started generation and checks that it is the host it
    /// should be. A just-started host may not be listening yet.
    pub async fn connect(
        &self,
        generation: &Generation,
    ) -> Result<(HostConnection, mpsc::Receiver<Frame>), HostError> {
        let mut attempt = 0;
        let (connection, frames) = loop {
            match HostConnection::connect(&generation.socket()).await {
                Ok(connected) => break connected,
                Err(error)
                    if attempt < 50
                        && matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => return Err(error.into()),
            }
        };
        let hello: Handshake = serde_json::from_value(
            connection
                .request("host.handshake", serde_json::json!({}))
                .await?,
        )?;
        if hello.protocol_version != 1
            || hello.role != generation.role.as_str()
            || hello.host_id != generation.id
        {
            return Err(HostError::Protocol(format!(
                "expected {} host {}, found {} host {} (protocol {})",
                generation.role.as_str(),
                generation.id,
                hello.role,
                hello.host_id,
                hello.protocol_version
            )));
        }
        Ok((connection, frames))
    }

    /// Forgets a generation whose unit has stopped.
    pub async fn remove(&self, generation: &Generation) -> Result<(), HostError> {
        Ok(tokio::fs::remove_dir_all(&generation.dir).await?)
    }

    /// Quit: stops every host of this data directory, of every role and
    /// generation. systemd stops each unit's whole control group, including
    /// descendants that left their PTY.
    pub async fn stop_all(&self) -> Result<(), HostError> {
        let pattern = format!("patterm-host-{}-*.service", self.scope);
        systemctl("systemctl", &["--user".into(), "stop".into(), pattern])
            .await
            .map(drop)
    }

    fn unit(&self, generation: &Generation) -> String {
        format!(
            "patterm-host-{}-{}-{}.service",
            self.scope,
            generation.role.as_str(),
            generation.id
        )
    }

    fn generation(&self, role: Role, id: String) -> Generation {
        Generation {
            role,
            dir: self.root.join(role.as_str()).join(&id),
            id,
        }
    }
}

/// The server's environment, for the processes hosts start.
pub fn child_environment() -> HashMap<String, String> {
    std::env::vars()
        .filter(|(key, _)| !UNIT_VARIABLES.contains(&key.as_str()))
        .collect()
}

fn is_generation_id(name: &str) -> bool {
    name.len() == 12
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Creates `directory` with mode 0700 if needed, and refuses one another
/// user owns or others can reach: its sockets accept terminal input.
async fn private_directory(directory: &Path) -> Result<(), HostError> {
    match tokio::fs::create_dir(directory).await {
        Ok(()) => {
            tokio::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).await?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = tokio::fs::symlink_metadata(directory).await?;
    if !metadata.is_dir()
        || metadata.uid() != nix::unistd::getuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(HostError::Setup(format!(
            "{} must be a private directory owned by the Patterm user",
            directory.display()
        )));
    }
    Ok(())
}

async fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<(), HostError> {
    let path = path.to_owned();
    let bytes = bytes.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)?
            .write_all(&bytes)
    })
    .await
    .map_err(|error| HostError::Io(io::Error::other(error)))??;
    Ok(())
}

async fn command(program: &str, args: &[&str]) -> Result<std::process::Output, HostError> {
    let output = tokio::time::timeout(
        SYSTEMCTL_TIMEOUT,
        Command::new(program).args(args).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| HostError::Setup(format!("{program} didn't finish in time")))?;
    Ok(output?)
}

async fn systemctl(program: &str, args: &[String]) -> Result<std::process::Output, HostError> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = command(program, &args).await?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failure(program, &output))
    }
}

fn failure(program: &str, output: &std::process::Output) -> HostError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    HostError::Setup(format!(
        "{program} failed ({}): {}; check the systemd user journal",
        output.status,
        stderr.trim()
    ))
}
