//! Background processes that outlive the one that started them, run by
//! launchd as systemd runs them on Linux.
//!
//! A [`Unit`] is a launchd job in the signed-in user's session, where agent
//! CLIs can reach the keychain. launchd gives each job a coalition, which
//! every process it starts belongs to, even one that detaches: macOS' control
//! group. launchd itself only ends the main process's group, so
//! [`Unit::stop`] and [`Membership`] end the rest.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::Signal;

use super::processes::{self, Coalition};

/// Names the unit a process was started as, for
/// [`assigned`](crate::supervision::assigned).
pub const UNIT_VARIABLE: &str = "PATTERM_HOST_UNIT";
/// How long a started unit gets to run.
const START: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);
/// How long what a unit leaves behind gets to end by itself.
const LEFTOVERS: Duration = Duration::from_secs(2);
/// launchctl's exit code for a job or session that isn't there.
const NOT_FOUND: i32 = 113;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit(String);

/// What launchd says about a job it knows.
#[derive(Debug, Default, PartialEq, Eq)]
struct Job {
    pid: Option<i32>,
    /// Known after the main process has ended, too.
    coalition: Option<Coalition>,
    runs: u32,
}

impl Unit {
    /// `name` may hold letters, digits, `-`, `_` and `.`.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    fn domain() -> String {
        format!("gui/{}", nix::unistd::getuid())
    }

    fn target(&self) -> String {
        format!("{}/{}", Self::domain(), self.0)
    }

    fn job(&self) -> io::Result<Option<Job>> {
        let output = launchctl(&["print", &self.target()])?;
        match output.status.code() {
            Some(0) => Ok(Some(parse(&String::from_utf8_lossy(&output.stdout)))),
            Some(NOT_FOUND) => Ok(None),
            _ => Err(failure("print", &output)),
        }
    }

    /// Whether the unit's main process runs.
    pub fn is_active(&self) -> io::Result<bool> {
        Ok(self.job()?.is_some_and(|job| job.pid.is_some()))
    }

    /// Starts `command` as this unit, writing its output to `log`. It gets the
    /// session's environment and what the command sets. Blocks until it runs.
    pub fn start(&self, command: &mut Command, log: Option<&Path>) -> io::Result<()> {
        // launchd has read the file once the job is loaded.
        let file = std::env::temp_dir().join(format!("{}.{}.plist", self.0, std::process::id()));
        let _ = std::fs::remove_file(&file);
        let loaded = crate::fs::create_new_private(&file)
            .and_then(|mut open| open.write_all(self.plist(command, log, false)?.as_bytes()))
            .and_then(|()| self.load(&file));
        let _ = std::fs::remove_file(&file);
        loaded
    }

    /// [`start`](Self::start), at every sign-in too, and again whenever it
    /// fails.
    pub fn start_and_keep(&self, command: &mut Command) -> io::Result<()> {
        let file = self.agent_file()?;
        if let Some(directory) = file.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let staged = file.with_extension("new");
        let _ = std::fs::remove_file(&staged);
        crate::fs::create_new_private(&staged)?
            .write_all(self.plist(command, None, true)?.as_bytes())?;
        std::fs::rename(&staged, &file)?;
        self.load(&file)
    }

    /// Where launchd finds the jobs it starts at sign-in.
    fn agent_file(&self) -> io::Result<PathBuf> {
        std::env::home_dir()
            .map(|home| home.join(format!("Library/LaunchAgents/{}.plist", self.0)))
            .ok_or_else(|| io::Error::other("the user has no home directory"))
    }

    fn load(&self, file: &Path) -> io::Result<()> {
        if let Some(job) = self.job()? {
            if job.pid.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is already running", self.0),
                ));
            }
            // launchd remembers a job that ended. One that crashed may have
            // left processes.
            self.stop(LEFTOVERS)?;
        }
        let path = file
            .to_str()
            .ok_or_else(|| invalid("the job file's path isn't UTF-8"))?;
        let output = launchctl(&["bootstrap", &Self::domain(), path])?;
        if !output.status.success() {
            if launchctl(&["print", &Self::domain()])?.status.code() == Some(NOT_FOUND) {
                return Err(io::Error::other(
                    "nobody is signed in to this Mac's desktop, where Patterm's service runs; sign in and try again",
                ));
            }
            return Err(failure("bootstrap", &output));
        }
        let deadline = Instant::now() + START;
        loop {
            match self.job()? {
                Some(Job { pid: Some(_), .. }) => return Ok(()),
                Some(Job { runs, .. }) if runs > 0 => {
                    return Err(io::Error::other(format!("{} ended at once", self.0)));
                }
                _ if Instant::now() > deadline => {
                    return Err(io::Error::other(format!("{} didn't start in time", self.0)));
                }
                _ => std::thread::sleep(POLL),
            }
        }
    }

    /// The membership of the unit's main process, which this must be. launchd
    /// has already placed it.
    pub fn join(&self) -> io::Result<Membership> {
        let own = i32::try_from(std::process::id()).ok();
        if own.is_none() || self.job()?.and_then(|job| job.pid) != own {
            return Err(io::Error::other(format!(
                "this process isn't launchd's {}",
                self.0
            )));
        }
        Ok(Membership(processes::own_coalition()?))
    }

    /// [`join`](Self::join). A unit started from another is never part of it.
    pub fn join_and_let_children_leave(&self) -> io::Result<Membership> {
        self.join()
    }

    /// Asks the unit to stop, then ends whatever is left in it after `grace`.
    /// Blocks until it has gone.
    pub fn stop(&self, grace: Duration) -> io::Result<()> {
        let Some(job) = self.job()? else {
            return Ok(());
        };
        let deadline = Instant::now() + grace;
        if let Some(coalition) = job.coalition {
            // launchd asks the main process itself.
            coalition.signal(Signal::SIGTERM, job.pid);
        }
        let unloaded = self.unload(grace);
        if let Some(coalition) = job.coalition {
            while !coalition.is_empty() && Instant::now() < deadline {
                std::thread::sleep(POLL);
            }
            coalition.signal(Signal::SIGKILL, None);
        }
        unloaded.or_else(|_| self.unload(Duration::from_secs(5)))
    }

    /// Has launchd stop and forget the job.
    fn unload(&self, time: Duration) -> io::Result<()> {
        let output = launchctl(&["bootout", &self.target()])?;
        let deadline = Instant::now() + time;
        while self.job()?.is_some() {
            if Instant::now() > deadline {
                return Err(if output.status.success() {
                    io::Error::other(format!("{} didn't stop", self.0))
                } else {
                    failure("bootout", &output)
                });
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    /// The job as launchd reads it, with the settings of
    /// deploy/patterm-server.service.
    fn plist(&self, command: &Command, log: Option<&Path>, keep: bool) -> io::Result<String> {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n",
        );
        let mut add = |text: String| {
            xml.push_str(&text);
            xml.push('\n');
        };
        add(format!("<key>Label</key>{}", string(self.0.as_ref())?));
        add("<key>ProgramArguments</key><array>".to_owned());
        for argument in std::iter::once(command.get_program()).chain(command.get_args()) {
            add(string(argument)?);
        }
        add("</array>".to_owned());
        if let Some(directory) = command.get_current_dir() {
            add(format!(
                "<key>WorkingDirectory</key>{}",
                string(directory.as_os_str())?
            ));
        }
        add("<key>EnvironmentVariables</key><dict>".to_owned());
        for (name, value) in command.get_envs() {
            if let Some(value) = value {
                add(format!("<key>{}</key>{}", escaped(name)?, string(value)?));
            }
        }
        add("</dict>".to_owned());
        if let Some(log) = log {
            for stream in ["StandardOutPath", "StandardErrorPath"] {
                add(format!("<key>{stream}</key>{}", string(log.as_os_str())?));
            }
        }
        if keep {
            add("<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>".to_owned());
        }
        // Without Interactive, macOS slows a background job and all it starts.
        // Its default of 256 open files is too few for a server or an agent.
        add("<key>RunAtLoad</key><true/>\n\
             <key>ProcessType</key><string>Interactive</string>\n\
             <key>ThrottleInterval</key><integer>5</integer>\n\
             <key>ExitTimeOut</key><integer>25</integer>\n\
             <key>Umask</key><integer>63</integer>\n\
             <key>SoftResourceLimits</key><dict><key>NumberOfFiles</key><integer>10240</integer></dict>\n\
             </dict>\n</plist>"
            .to_owned());
        Ok(xml)
    }
}

/// Held for the unit's life. Dropping it ends what the unit started and left
/// running, as systemd does when a unit's main process ends.
#[derive(Debug)]
pub struct Membership(Coalition);

impl Drop for Membership {
    fn drop(&mut self) {
        self.0.signal(Signal::SIGTERM, None);
        let deadline = Instant::now() + LEFTOVERS;
        while !self.0.is_empty() && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        self.0.signal(Signal::SIGKILL, None);
    }
}

fn launchctl(args: &[&str]) -> io::Result<std::process::Output> {
    Command::new("/bin/launchctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
}

fn failure(action: &str, output: &std::process::Output) -> io::Error {
    io::Error::other(format!(
        "launchctl {action} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// The job's own lines of `launchctl print`; nested ones are indented more.
fn parse(text: &str) -> Job {
    let value = |name: &str| {
        text.lines().find_map(|line| {
            line.strip_prefix('\t')?
                .strip_prefix(name)?
                .strip_prefix(" = ")
        })
    };
    Job {
        pid: value("pid").and_then(|pid| pid.parse().ok()),
        runs: value("runs")
            .and_then(|runs| runs.parse().ok())
            .unwrap_or(0),
        coalition: text
            .split_once("\n\tresource coalition = {")
            .and_then(|(_, block)| block.split_once("\n\t}"))
            .and_then(|(block, _)| block.split_once("\n\t\tID = "))
            .and_then(|(_, id)| id.lines().next()?.parse().ok())
            .map(Coalition),
    }
}

fn string(text: &std::ffi::OsStr) -> io::Result<String> {
    Ok(format!("<string>{}</string>", escaped(text)?))
}

fn escaped(text: &std::ffi::OsStr) -> io::Result<String> {
    let text = text
        .to_str()
        .ok_or_else(|| invalid("a job's settings must be UTF-8"))?;
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => {
                let _ = write!(out, "&#{};", u32::from(character));
            }
            character if character.is_control() => {
                return Err(invalid("a job's settings can't hold control characters"));
            }
            character => out.push(character),
        }
    }
    Ok(out)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use super::*;

    #[test]
    fn a_job_is_read_from_its_own_lines() {
        let text = "gui/501/x = {\n\tstate = running\n\n\truns = 2\n\tpid = 4711\n\tresource coalition = {\n\t\tID = 99\n\t\tpid = 1\n\t}\n\tjetsam coalition = {\n\t\tID = 100\n\t}\n}\n";
        assert_eq!(
            parse(text),
            Job {
                pid: Some(4711),
                coalition: Some(Coalition(99)),
                runs: 2
            }
        );
        assert_eq!(parse("gui/501/x = {\n\t\tpid = 1\n}\n"), Job::default());
    }

    fn alive(pid: i32) -> bool {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
    }

    #[test]
    fn stopping_a_unit_ends_what_it_detached() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("pid <&>");
        let log = directory.path().join("log");
        let unit = Unit::new(format!("cloud.bayliss.patterm.test-{}", std::process::id()));
        assert!(!unit.is_active().unwrap());
        let mut command = Command::new("/bin/bash");
        // In a process group of its own, and deaf to SIGTERM and SIGHUP.
        command
            .args([
                "-c",
                "set -m; (trap '' TERM HUP; echo $BASHPID 2>/dev/null; exec sleep 60) & echo $! > \"$FILE\"; wait",
            ])
            .env("FILE", &file)
            .current_dir(directory.path());
        unit.start(&mut command, Some(&log)).unwrap();
        assert!(unit.is_active().unwrap());
        assert_eq!(
            unit.start(&mut command, Some(&log)).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        let started = || loop {
            if let Ok(pid) = std::fs::read_to_string(&file)
                .unwrap_or_default()
                .trim()
                .parse()
            {
                let _ = std::fs::remove_file(&file);
                break pid;
            }
            assert!(Instant::now() < deadline, "the unit wrote no PID");
            std::thread::sleep(POLL);
        };
        let pid: i32 = started();
        assert!(alive(pid));
        unit.stop(Duration::from_secs(1)).unwrap();
        assert!(!unit.is_active().unwrap());
        while alive(pid) {
            assert!(
                Instant::now() < deadline,
                "a detached process outlived its unit"
            );
            std::thread::sleep(POLL);
        }
        unit.stop(Duration::from_secs(1)).unwrap();

        // The same for what it left when it crashed.
        unit.start(&mut command, Some(&log)).unwrap();
        let pid = started();
        let main = unit.job().unwrap().unwrap().pid.unwrap();
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(main), Signal::SIGKILL).unwrap();
        while unit.is_active().unwrap() {
            std::thread::sleep(POLL);
        }
        assert!(alive(pid));
        unit.stop(Duration::from_secs(1)).unwrap();
        while alive(pid) {
            assert!(
                Instant::now() < deadline,
                "a detached process outlived its crashed unit"
            );
            std::thread::sleep(POLL);
        }
    }
}
