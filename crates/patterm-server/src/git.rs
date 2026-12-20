//! Runs `git`, bounded in time and output.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use axum::http::StatusCode;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

use crate::error::AppError;

const TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_OUTPUT: usize = 32 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// Git ran and failed; the message is its stderr, else its stdout.
    #[error("{message}")]
    Failed { message: String, code: Option<i32> },
    #[error("git didn't finish in time")]
    Timeout,
    #[error("git printed more than {MAX_OUTPUT} bytes")]
    TooLarge,
    #[error("git could not run: {0}")]
    Io(#[from] std::io::Error),
}

impl GitError {
    /// As an API error: Git's refusal is the request's fault.
    pub fn into_http(self) -> AppError {
        let status = match self {
            Self::Failed { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        AppError::http(status, self.to_string())
    }
}

/// Git's output as text.
pub async fn run(cwd: &Path, args: &[&str]) -> Result<String, GitError> {
    let output = bytes(cwd, args, MAX_OUTPUT, true).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Like [`run`], but a query with no answer (exit status 1, as from
/// `merge-base` or `rev-parse -q --verify`) is `None`.
pub async fn query(cwd: &Path, args: &[&str]) -> Result<Option<String>, GitError> {
    match run(cwd, args).await {
        Ok(output) => Ok(Some(output)),
        Err(GitError::Failed { code: Some(1), .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Raw output, for blobs that may not be text. A failure never repeats
/// what Git printed on stdout, which may be file contents.
pub async fn blob(cwd: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>, GitError> {
    bytes(cwd, args, limit, false).await
}

pub async fn root(cwd: &Path) -> Result<String, GitError> {
    let root = run(cwd, &["rev-parse", "--show-toplevel"]).await?;
    Ok(patterm_platform::path::stored(root.trim()))
}

pub async fn branch(cwd: &Path) -> Result<Option<String>, GitError> {
    let branch = run(cwd, &["branch", "--show-current"]).await?;
    Ok(Some(branch.trim().to_owned()).filter(|branch| !branch.is_empty()))
}

async fn bytes(
    cwd: &Path,
    args: &[&str],
    limit: usize,
    echo_stdout: bool,
) -> Result<Vec<u8>, GitError> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let finished = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        // One byte past the limit says the output didn't fit.
        let mut stdout = (&mut stdout).take(limit as u64 + 1);
        let mut stderr = (&mut stderr).take(64 * 1024);
        let (read, _) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
        read?;
        if out.len() > limit {
            return Err(GitError::TooLarge);
        }
        let status = child.wait().await?;
        Ok((status, out, err))
    };
    let (status, out, err) = tokio::time::timeout(TIMEOUT, finished)
        .await
        .map_err(|_| GitError::Timeout)??;
    if status.success() {
        return Ok(out);
    }
    let stderr = String::from_utf8_lossy(&err).trim().to_owned();
    let message = if stderr.is_empty() && echo_stdout {
        String::from_utf8_lossy(&out).trim().to_owned()
    } else {
        stderr
    };
    Err(GitError::Failed {
        message: if message.is_empty() {
            format!("git {} failed ({status})", args.first().unwrap_or(&""))
        } else {
            message
        },
        code: status.code(),
    })
}
