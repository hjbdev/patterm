use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

use super::SummaryError;

pub(super) struct Cli<'a> {
    pub executable: PathBuf,
    pub directory: tempfile::TempDir,
    pub environment: &'a HashMap<String, String>,
}

impl<'a> Cli<'a> {
    pub fn new(
        executable: &Path,
        environment: &'a HashMap<String, String>,
    ) -> Result<Self, SummaryError> {
        // Discovery can record a relative PATH entry, which would resolve
        // against the private directory rather than the service one.
        let executable = std::path::absolute(executable).map_err(|_| SummaryError::Start)?;
        let directory = tempfile::Builder::new()
            .prefix("patterm-summary-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|_| SummaryError::Directory)?;
        Ok(Self {
            executable,
            directory,
            environment,
        })
    }

    pub async fn run(
        &self,
        args: &[impl AsRef<OsStr>],
        input: &str,
        limit: usize,
    ) -> Result<String, SummaryError> {
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .current_dir(self.directory.path())
            .env_clear()
            .envs(self.environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // SAFETY: setsid is async-signal-safe after fork. It gives the child
        // a process group of its own and detaches it from the controlling TTY.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|_| SummaryError::Start)?;
        let mut group = ProcessGroup(child.id().map(|pid| pid as libc::pid_t));
        let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(SummaryError::Start);
        };

        // Keep the leader unreaped until every pipe closes. Descendants can
        // hold them open after it exits, and its PID still names their group.
        let output = tokio::try_join!(
            async {
                let _ = stdin.write_all(input.as_bytes()).await;
                drop(stdin);
                Ok(())
            },
            async {
                let mut output = Vec::new();
                (&mut stdout)
                    .take(limit as u64 + 1)
                    .read_to_end(&mut output)
                    .await
                    .map_err(|_| SummaryError::Io)?;
                if output.len() > limit {
                    return Err(SummaryError::OutputLimit);
                }
                Ok(output)
            },
            async {
                // Diagnostics can include credentials or input.
                tokio::io::copy(&mut stderr, &mut tokio::io::sink())
                    .await
                    .map_err(|_| SummaryError::Io)?;
                Ok(())
            }
        );
        let (_, output, ()) = match output {
            Ok(output) => output,
            Err(error) => {
                drop(group);
                let _ = child.wait().await;
                return Err(error);
            }
        };
        let status = child.wait().await.map_err(|_| SummaryError::Io)?;
        group.0 = None;
        if !status.success() {
            return Err(SummaryError::Exit);
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    }
}

struct ProcessGroup(Option<libc::pid_t>);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // SAFETY: the negative PID addresses the child's own process
            // group, created by setsid before exec.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "contract fixtures must succeed")]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn stdout_is_bounded_and_stderr_discarded() {
        let environment = HashMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let cli = Cli::new(Path::new("/bin/sh"), &environment).unwrap();
        let output = cli
            .run(&["-c", "head -c 100000 /dev/zero >&2; printf 1234"], "", 4)
            .await
            .unwrap();
        assert_eq!(output, "1234");
        assert!(matches!(
            cli.run(&["-c", "yes x"], "", 4).await,
            Err(SummaryError::OutputLimit)
        ));
        let failure = cli
            .run(&["-c", "echo synthetic-diagnostic >&2; exit 1"], "", 4)
            .await
            .unwrap_err();
        assert!(matches!(failure, SummaryError::Exit));
        assert!(!failure.to_string().contains("synthetic-diagnostic"));
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn dropping_the_run_kills_descendants_after_the_leader_exits() {
        let environment = HashMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let cli = Cli::new(Path::new("/bin/sh"), &environment).unwrap();
        let marker = cli.directory.path().join("child-pid");
        let run = cli.run(&["-c", "sleep 30 & echo $! > child-pid; exit"], "", 10);
        let mut run = Box::pin(run);
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    _ = &mut run => panic!("descendant still holds the pipes"),
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
                if let Ok(pid) = std::fs::read_to_string(&marker)
                    && let Ok(pid) = pid.trim().parse::<i32>()
                {
                    break pid;
                }
            }
        })
        .await
        .unwrap();
        let stat = format!("/proc/{pid}/stat");
        let alive = || {
            std::fs::read_to_string(&stat).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, fields)| !fields.starts_with("Z "))
            })
        };
        assert!(alive());
        drop(run);
        tokio::time::timeout(Duration::from_secs(5), async {
            while alive() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
