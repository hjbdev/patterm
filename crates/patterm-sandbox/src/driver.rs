//! Provider-independent sandbox driver contract covering ONLY instance
//! lifecycle, reconnect/liveness, streamed command execution / file transfer,
//! and verified destruction.
//!
//! Workspace preparation/retrieval ([`crate::source`]), Codex exec-server
//! bridging ([`crate::codex`]), workspace daemon/IPC ([`crate::daemon`]), and
//! Claude remote-only MCP ([`crate::claude_mcp`]) depend exclusively on
//! [`SandboxDriver`] and [`SandboxExecStream`], keeping all workspace and
//! harness logic provider-independent.

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Boxed `Send` future enabling object-safe `dyn SandboxDriver` and
/// `dyn SandboxExecStream` without requiring proc-macro trait crates.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Environment variables stripped from sandboxed harness child processes and
/// helper commands so provider tokens never leak outside the server runtime.
pub const STRIPPED_SANDBOX_ENV_VARS: &[&str] =
    &["SPRITES_TOKEN", "FLY_API_TOKEN", "PATTERM_SPRITES_TOKEN"];

/// Maximum combined stdout + stderr bytes buffered by a single one-shot
/// [`SandboxDriver::exec`] call (32 MiB).
pub const MAX_EXEC_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

const MAX_INSTANCE_NAME_LEN: usize = 63;

/// Removes sandbox provider token variables from a process environment list.
pub fn scrub_sandbox_env(env: &mut Vec<(String, String)>) {
    env.retain(|(key, _)| {
        !STRIPPED_SANDBOX_ENV_VARS
            .iter()
            .any(|stripped| key.eq_ignore_ascii_case(stripped))
    });
}

/// Constructs a DNS-safe sandbox instance name guaranteed to carry `prefix`.
pub fn make_owned_instance_name(prefix: &str, id_suffix: &str) -> Result<String> {
    validate_owned_prefix(prefix)?;
    let max_suffix_len = MAX_INSTANCE_NAME_LEN
        .checked_sub(prefix.len())
        .filter(|&n| n > 0)
        .ok_or_else(|| anyhow!("owned sandbox prefix '{prefix}' leaves no room for suffix"))?;

    let mut clean = String::new();
    let mut prev_dash = false;
    for ch in id_suffix.chars() {
        if clean.len() >= max_suffix_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            clean.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | '.' | ' ') && !clean.is_empty() && !prev_dash {
            clean.push('-');
            prev_dash = true;
        }
    }
    let clean = clean.trim_matches('-');
    if clean.is_empty() {
        bail!("sandbox id suffix '{id_suffix}' contains no usable alphanumeric characters");
    }
    let candidate = format!("{prefix}{clean}");
    validate_owned_instance_name(prefix, &candidate)?;
    Ok(candidate)
}

/// Enforces that `name` is a valid sandbox instance name owned by Patterm (`prefix`).
pub fn validate_owned_instance_name(prefix: &str, name: &str) -> Result<()> {
    validate_owned_prefix(prefix)?;
    if !name.starts_with(prefix) {
        bail!("refusing operation on non-owned sandbox '{name}': expected prefix '{prefix}'");
    }
    if name.len() <= prefix.len() {
        bail!("sandbox name '{name}' is missing an identifier after prefix '{prefix}'");
    }
    if name.len() > MAX_INSTANCE_NAME_LEN {
        bail!("sandbox name '{name}' exceeds {MAX_INSTANCE_NAME_LEN} characters");
    }
    let bytes = name.as_bytes();
    if !bytes
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        bail!("sandbox name '{name}' must start and end with a lowercase ASCII letter or digit");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        bail!("sandbox name '{name}' may contain only lowercase ASCII letters, digits, and '-'");
    }
    Ok(())
}

pub(crate) fn validate_owned_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty() {
        bail!("owned sandbox prefix must be non-empty");
    }
    if prefix.len() >= MAX_INSTANCE_NAME_LEN {
        bail!("owned sandbox prefix '{prefix}' is too long");
    }
    if !prefix
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        bail!(
            "owned sandbox prefix '{prefix}' must contain only lowercase ASCII letters, digits, and '-'"
        );
    }
    if !prefix
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        bail!("owned sandbox prefix '{prefix}' must start with a lowercase ASCII letter or digit");
    }
    Ok(())
}

/// Provider-agnostic record of a remote sandbox instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxInstance {
    pub name: String,
    pub id: Option<String>,
    pub status: Option<String>,
    pub url: Option<String>,
}

/// Output captured from a bounded one-shot remote command execution.
#[derive(Clone, Debug)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// One framed event emitted by a long-lived remote [`SandboxExecStream`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecStreamEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(i32),
}

/// Provider-independent bidirectional stdio stream connected to a running
/// process inside a remote sandbox instance.
pub trait SandboxExecStream: Send {
    /// Streams bytes into the remote process's stdin.
    fn send_stdin<'a>(&'a mut self, bytes: &'a [u8]) -> BoxFuture<'a, Result<()>>;

    /// Signals EOF on the remote process's stdin.
    fn send_stdin_eof(&mut self) -> BoxFuture<'_, Result<()>>;

    /// Receives the next stdout, stderr, or exit event; `None` indicates stream closure.
    fn recv(&mut self) -> BoxFuture<'_, Option<Result<ExecStreamEvent>>>;

    /// Closes the underlying transport cleanly.
    fn close(&mut self) -> BoxFuture<'_, ()>;
}

/// Minimal provider boundary for remote sandbox lifecycle, reconnect,
/// streamed command/file transfer, and verified destruction.
pub trait SandboxDriver: Send + Sync + fmt::Debug {
    /// Human-facing provider label (for example `"Sprites"`).
    fn provider_label(&self) -> &str;

    /// Required name prefix for all instances owned and mutated by this driver.
    fn owned_prefix(&self) -> &str;

    /// Verifies that the driver's configured credentials and endpoint work.
    fn verify_credentials(&self) -> BoxFuture<'_, Result<()>>;

    /// Creates a new owned sandbox instance (must enforce [`Self::owned_prefix`]).
    fn create_instance<'a>(
        &'a self,
        name: &'a str,
        labels: &'a [String],
        config: Option<Value>,
    ) -> BoxFuture<'a, Result<SandboxInstance>>;

    /// Fetches a sandbox instance's current record for reconnect or liveness.
    /// Returns `Ok(None)` when the instance does not exist (404).
    fn get_instance<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<SandboxInstance>>>;

    /// Lists only sandbox instances carrying [`Self::owned_prefix`].
    fn list_owned_instances(&self) -> BoxFuture<'_, Result<Vec<SandboxInstance>>>;

    /// Destroys an owned sandbox instance and returns `Ok(())` ONLY after
    /// verifying that the instance is absent (404).
    fn delete_instance<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Executes a command inside an owned sandbox instance with optional stdin
    /// bytes and bounded stdout/stderr output.
    fn exec<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
        stdin: Option<&'a [u8]>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ExecOutput>>;

    /// Executes a command while streaming `stdin_file` in bounded chunks so
    /// large uploads (Git bundles, helper binaries) stay constant-memory.
    #[allow(clippy::too_many_arguments)]
    fn exec_with_stdin_file<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
        stdin_file: &'a Path,
        max_stdin_bytes: u64,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ExecOutput>>;

    /// Opens a long-lived bidirectional stdio stream to a remote command
    /// (used by Codex `exec-server` and `patterm-ws-daemon`).
    fn open_exec_stream<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        cwd: Option<&'a str>,
        env: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Box<dyn SandboxExecStream>>>;
}
