//! Child processes, and how much of what they start ends with them.
//!
//! Linux and macOS give a child its own process group. Windows puts it in a job
//! object before its first instruction runs, so no grandchild escapes, not
//! even one that detaches.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::process::{Child, Command};

/// A child's whole group. Dropping it kills what is left, unless
/// [`leave`](Self::leave) was called.
#[derive(Debug)]
pub struct Group {
    #[cfg(unix)]
    id: Option<nix::unistd::Pid>,
    #[cfg(windows)]
    job: crate::windows::job::Job,
}

/// Starts `command` in a group of its own, and without a console window on
/// Windows.
pub fn spawn_group(command: &mut Command) -> io::Result<(Child, Group)> {
    #[cfg(unix)]
    {
        command.process_group(0).spawn().map(Group::led_by)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        let job = crate::windows::job::Job::new()?;
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        let adopted = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("the child has already exited"))
            .and_then(|handle| job.adopt_suspended(handle));
        if let Err(error) = adopted {
            let _ = child.start_kill();
            return Err(error);
        }
        Ok((child, Group { job }))
    }
}

/// [`spawn_group`], also without the caller's controlling terminal.
pub fn spawn_session(command: &mut Command) -> io::Result<(Child, Group)> {
    #[cfg(unix)]
    {
        // SAFETY: setsid is async-signal-safe after fork.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                Ok(())
            });
        }
        command.spawn().map(Group::led_by)
    }
    #[cfg(windows)]
    spawn_group(command)
}

/// Starts `command` in the caller's own group, where an interactive shell
/// keeps its controlling terminal. On Linux the returned group is empty, so
/// end the child itself. Windows has no such terminal, and a CLI there is
/// often a script whose program outlives it, so it gets a group after all.
pub fn spawn_attached(command: &mut Command) -> io::Result<(Child, Group)> {
    #[cfg(unix)]
    {
        Ok((command.spawn()?, Group { id: None }))
    }
    #[cfg(windows)]
    spawn_group(command)
}

/// Ends a child asked for with [`spawn_terminable`], and only that child.
#[derive(Clone, Debug)]
pub struct Terminator(Arc<Mutex<Option<Target>>>);

#[cfg(unix)]
type Target = u32;
#[cfg(windows)]
type Target = Group;

/// Starts `command` so that it can be asked to end. Its own children are its
/// to end. Keep a [`Terminator`] until the child has exited: Windows ends the
/// child with the last one.
pub fn spawn_terminable(command: &mut Command) -> io::Result<(Child, Terminator)> {
    #[cfg(unix)]
    let (child, target) = {
        let child = command.spawn()?;
        let id = child.id();
        (child, id)
    };
    #[cfg(windows)]
    let (child, target) = {
        let (child, group) = spawn_group(command)?;
        (child, Some(group))
    };
    Ok((child, Terminator(Arc::new(Mutex::new(target)))))
}

impl Terminator {
    /// Sends SIGTERM. Windows has no signal that asks, so the child can't
    /// clean up there, and everything it started ends with it.
    pub fn terminate(&self) {
        let target = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(unix)]
        if let Some(pid) = *target {
            terminate(pid);
        }
        #[cfg(windows)]
        if let Some(group) = &*target {
            group.kill();
        }
    }

    /// The child has been waited for, so there is nothing left to end. What
    /// it left running is its own business.
    pub fn exited(&self) {
        let target = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        #[cfg(unix)]
        let _ = target;
        #[cfg(windows)]
        if let Some(group) = target {
            group.leave();
        }
    }
}

impl Group {
    #[cfg(unix)]
    fn led_by(child: Child) -> (Child, Self) {
        let id = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .map(nix::unistd::Pid::from_raw);
        (child, Self { id })
    }

    /// Kills every process in the group. They may already be gone.
    pub fn kill(&self) {
        #[cfg(unix)]
        if let Some(id) = self.id {
            let _ = nix::sys::signal::killpg(id, nix::sys::signal::Signal::SIGKILL);
        }
        #[cfg(windows)]
        self.job.terminate();
    }

    /// Leaves anything still running alone.
    pub fn leave(self) {
        #[cfg(unix)]
        {
            let mut group = self;
            group.id = None;
        }
        #[cfg(windows)]
        self.job.release();
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The signal that ended a process, such as `SIGKILL`. Windows has none and
/// always gives an exit code.
pub fn signal_name(status: std::process::ExitStatus) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        status.signal().map(|number| {
            nix::sys::signal::Signal::try_from(number)
                .map_or_else(|_| number.to_string(), |signal| signal.as_str().to_owned())
        })
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// Files this process creates from now on are this user's alone. Windows has
/// no such default: create them in a [private directory] instead.
///
/// [private directory]: crate::fs::create_private_dir
pub fn private_by_default() {
    #[cfg(unix)]
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
}

/// Kills the group a process leads, such as one [`spawn_group`] started, when
/// only its ID is known. On Windows that is the process and its descendants.
pub fn kill_group(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(windows)]
    terminate(pid);
}

/// A running process and the directory it works in.
#[derive(Clone, Debug)]
pub struct Working {
    pub pid: u32,
    pub name: String,
    pub directory: std::path::PathBuf,
}

/// Every process whose working directory this user may see. Blocks.
pub fn working_directories() -> io::Result<Vec<Working>> {
    #[cfg(target_os = "macos")]
    return crate::macos::processes::working_directories();
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Ok(std::fs::read_dir("/proc")?
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let directory = std::fs::read_link(entry.path().join("cwd")).ok()?;
                let name = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
                Some(Working {
                    pid,
                    name: name.trim().to_owned(),
                    directory,
                })
            })
            .collect())
    }
    #[cfg(windows)]
    crate::windows::peb::working_directories()
}

/// An error's code as Node and C name it, such as `ENOENT`.
pub fn error_name(error: &io::Error) -> String {
    #[cfg(unix)]
    let name = error
        .raw_os_error()
        .map(|code| format!("{:?}", nix::errno::Errno::from_raw(code)));
    #[cfg(windows)]
    let name = error.raw_os_error().map(|code| {
        match error.kind() {
            io::ErrorKind::NotFound => "ENOENT",
            io::ErrorKind::PermissionDenied => "EACCES",
            io::ErrorKind::AlreadyExists => "EEXIST",
            io::ErrorKind::NotADirectory => "ENOTDIR",
            io::ErrorKind::IsADirectory => "EISDIR",
            io::ErrorKind::StorageFull => "ENOSPC",
            io::ErrorKind::ReadOnlyFilesystem => "EROFS",
            io::ErrorKind::ResourceBusy => "EBUSY",
            _ => return format!("Windows error {code}"),
        }
        .to_owned()
    });
    name.unwrap_or_else(|| "invalid input".to_owned())
}

/// Asks a process to end. Windows has no signal to ask with, so there it ends
/// at once, with the processes it started.
pub fn terminate(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
    #[cfg(windows)]
    {
        use std::process::Stdio;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::AsyncReadExt as _;

    use super::*;

    /// A command that starts another, which holds stdout open for a minute.
    fn nested() -> Command {
        let mut command;
        if cfg!(windows) {
            command = Command::new("cmd");
            command.args(["/c", "ping -n 60 127.0.0.1"]);
        } else {
            command = Command::new("sh");
            command.args(["-c", "sleep 60 & wait"]);
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped());
        command
    }

    #[tokio::test]
    async fn killing_a_group_ends_the_children_holding_its_output() {
        for by_drop in [false, true] {
            let (mut child, group) = spawn_group(&mut nested()).unwrap();
            let mut output = child.stdout.take().unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            if by_drop {
                drop(group);
            } else {
                group.kill();
            }
            let mut text = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), output.read_to_end(&mut text))
                .await
                .expect("a grandchild outlived its group")
                .unwrap();
            child.wait().await.unwrap();
        }
    }

    #[test]
    fn this_process_is_listed_with_its_directory() {
        let here = crate::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let own = working_directories()
            .unwrap()
            .into_iter()
            .find(|working| working.pid == std::process::id())
            .unwrap();
        assert!(crate::path::same(&own.directory, &here));
        assert!(own.name.starts_with("patterm"));
    }
}
