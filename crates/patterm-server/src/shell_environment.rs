//! The owner's interactive shell environment, so harness discovery sees the
//! PATH entries and tool-manager shims that shell start-up adds, as a
//! terminal would. The TypeScript server's `ShellEnvironmentService`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::OnceCell;

use crate::harnesses::run::{self, Run};

type Environment = Arc<HashMap<String, String>>;

const TIMEOUT: Duration = Duration::from_secs(4);
const OUTPUT_LIMIT: usize = 1024 * 1024;

static RESOLVED: OnceCell<Environment> = OnceCell::const_new();

/// The environment read once at start-up: the server's own, with the
/// shell's on top.
pub async fn resolved() -> Environment {
    RESOLVED.get_or_init(read).await.clone()
}

/// Reads the shell's environment again, such as after the owner installed
/// a CLI that added itself to PATH.
pub async fn fresh() -> Environment {
    read().await
}

async fn read() -> Environment {
    let mut environment = crate::hosts::child_environment();
    let shell = environment
        .get("SHELL")
        .filter(|shell| !shell.is_empty())
        .cloned()
        .unwrap_or_else(|| "/bin/sh".to_owned());
    let output = run::capture(Run {
        executable: shell.as_ref(),
        args: &["-ic", "env -0"],
        environment: &environment,
        cwd: None,
        timeout: TIMEOUT,
        limit: OUTPUT_LIMIT,
    })
    .await;
    match output {
        Some(output) if output.code == Some(0) && !output.overflowed => {
            environment.extend(parse_nul_environment(&output.stdout));
        }
        _ => tracing::debug!(%shell, "the shell's environment could not be read"),
    }
    Arc::new(environment)
}

/// `env -0` output: `NAME=value` entries separated by NUL. Entries without
/// a valid name are skipped.
fn parse_nul_environment(output: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(output)
        .split('\0')
        .filter_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            let valid = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            valid.then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nul_separated_variables() {
        let parsed = parse_nul_environment(b"PATH=/a:/b\0EMPTY=\0bad-key=1\0=x\0MULTI=one\ntwo\0");
        assert_eq!(parsed.get("PATH").map(String::as_str), Some("/a:/b"));
        assert_eq!(parsed.get("EMPTY").map(String::as_str), Some(""));
        assert_eq!(parsed.get("MULTI").map(String::as_str), Some("one\ntwo"));
        assert_eq!(parsed.len(), 3);
    }
}
