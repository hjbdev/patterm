//! Running a harness CLI briefly to ask it something: its version, whether
//! it's signed in, which models it offers. Arguments are fixed by Patterm and
//! never carry secrets; output stays out of logs.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};

pub struct Run<'a> {
    pub executable: &'a Path,
    pub args: &'a [&'a str],
    /// The whole environment the CLI gets.
    pub environment: &'a HashMap<String, String>,
    /// The server's own when `None`.
    pub cwd: Option<&'a Path>,
    pub timeout: Duration,
    /// Bytes kept from each of stdout and stderr.
    pub limit: usize,
}

pub struct Output {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Whether either stream went past the limit.
    pub overflowed: bool,
}

impl Output {
    pub fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// stdout then stderr, as the TypeScript server joined them.
    pub fn combined(&self) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&self.stdout),
            String::from_utf8_lossy(&self.stderr)
        )
    }
}

/// Runs the CLI with no input and waits for it to exit. `None` when it
/// couldn't start or ran past the timeout, when it's killed.
pub async fn capture(run: Run<'_>) -> Option<Output> {
    capture_with(run, false).await
}

/// A one-shot quota probe gets its own process group, so a deadline can kill
/// helpers the CLI left behind. Generic probes keep the caller's group;
/// a foreground Bash `-ic` needs its controlling terminal and stops with
/// SIGTTIN in a new background group.
pub async fn capture_in_group(run: Run<'_>) -> Option<Output> {
    capture_with(run, true).await
}

async fn capture_with(run: Run<'_>, process_group: bool) -> Option<Output> {
    let mut command = patterm_platform::command::command(run.executable, run.environment);
    if let Some(cwd) = run.cwd {
        command.current_dir(cwd);
    }
    command
        .args(run.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (mut child, group) = if process_group {
        patterm_platform::process::spawn_group(&mut command)
    } else {
        patterm_platform::process::spawn_attached(&mut command)
    }
    .ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let finished = tokio::time::timeout(run.timeout, async {
        let (stdout, stderr, status) = tokio::join!(
            drain(stdout, run.limit),
            drain(stderr, run.limit),
            child.wait()
        );
        (stdout, stderr, status)
    })
    .await;
    if finished.is_ok() {
        group.leave();
    } else {
        group.kill();
    }
    match finished {
        Ok(((stdout, out_over), (stderr, err_over), Ok(status))) => Some(Output {
            code: status.code(),
            stdout,
            stderr,
            overflowed: out_over || err_over,
        }),
        Ok((_, _, Err(_))) => None,
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
    }
}

/// Reads a pipe to its end, keeping at most `limit` bytes.
pub(crate) async fn drain(mut pipe: impl AsyncRead + Unpin, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut overflowed = false;
    let mut chunk = [0_u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = limit.saturating_sub(kept.len());
                overflowed |= read > room;
                kept.extend_from_slice(&chunk[..read.min(room)]);
            }
        }
    }
    (kept, overflowed)
}

pub use patterm_platform::command::find as find_executable;
