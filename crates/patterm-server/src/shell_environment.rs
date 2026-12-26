//! The owner's interactive shell environment, so harness discovery sees the
//! PATH entries and tool-manager shims that shell start-up adds, as a
//! terminal would. The TypeScript server's `ShellEnvironmentService`.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

type Environment = Arc<HashMap<String, String>>;

static RESOLVED: RwLock<Option<Environment>> = RwLock::const_new(None);

/// The environment as last read: the server's own, with the shell's on top.
pub async fn resolved() -> Environment {
    if let Some(environment) = RESOLVED.read().await.as_ref() {
        return Arc::clone(environment);
    }
    let mut resolved = RESOLVED.write().await;
    // Another caller may have read it while this one waited.
    if let Some(environment) = resolved.as_ref() {
        return Arc::clone(environment);
    }
    let (environment, _) = read().await;
    Arc::clone(resolved.insert(environment))
}

/// Reads the shell's environment again, such as after the owner installed
/// a CLI that added itself to PATH. Later [`resolved`] calls see it too. A
/// failed read keeps the last one.
pub async fn fresh() -> Environment {
    let (environment, complete) = read().await;
    let mut resolved = RESOLVED.write().await;
    if !complete && let Some(last) = resolved.as_ref() {
        return Arc::clone(last);
    }
    Arc::clone(resolved.insert(environment))
}

/// The environment, and whether the shell's part of it could be read.
async fn read() -> (Environment, bool) {
    let mut environment = crate::hosts::child_environment();
    let complete = match login::variables(&environment).await {
        Ok(variables) => {
            for (name, value) in variables {
                patterm_platform::environment::set(&mut environment, &name, value);
            }
            true
        }
        Err(error) => {
            tracing::debug!(%error, "the user's environment could not be read");
            false
        }
    };
    (Arc::new(environment), complete)
}

/// Windows keeps the user's variables in the registry, not in a shell's
/// start-up files.
#[cfg(windows)]
mod login {
    use std::collections::HashMap;
    use std::io;

    pub async fn variables(_: &HashMap<String, String>) -> io::Result<HashMap<String, String>> {
        tokio::task::spawn_blocking(patterm_platform::environment::login)
            .await
            .map_err(io::Error::other)?
    }
}

#[cfg(unix)]
mod login {
    use std::collections::HashMap;
    use std::io;
    use std::time::Duration;

    use crate::harnesses::run::{self, Run};

    /// macOS terminals open login shells, so PATH is often set only for those.
    const ARGUMENTS: [&str; 2] = if cfg!(target_os = "macos") {
        ["-ilc", "env -0"]
    } else {
        ["-ic", "env -0"]
    };
    const TIMEOUT: Duration = Duration::from_secs(4);
    const OUTPUT_LIMIT: usize = 1024 * 1024;

    pub async fn variables(
        environment: &HashMap<String, String>,
    ) -> io::Result<HashMap<String, String>> {
        let shell = patterm_platform::command::default_shell(environment);
        let output = run::capture(Run {
            executable: shell.as_ref(),
            args: &ARGUMENTS,
            environment,
            cwd: None,
            timeout: TIMEOUT,
            limit: OUTPUT_LIMIT,
        })
        .await;
        match output {
            Some(output) if output.code == Some(0) && !output.overflowed => {
                Ok(parse_nul_environment(&output.stdout))
            }
            _ => Err(io::Error::other(format!("{shell} didn't print it"))),
        }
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
            let parsed =
                parse_nul_environment(b"PATH=/a:/b\0EMPTY=\0bad-key=1\0=x\0MULTI=one\ntwo\0");
            assert_eq!(parsed.get("PATH").map(String::as_str), Some("/a:/b"));
            assert_eq!(parsed.get("EMPTY").map(String::as_str), Some(""));
            assert_eq!(parsed.get("MULTI").map(String::as_str), Some("one\ntwo"));
            assert_eq!(parsed.len(), 3);
        }
    }
}
