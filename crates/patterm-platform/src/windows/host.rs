//! Background processes that outlive the one that started them, which Linux
//! leaves to systemd and macOS to launchd.
//!
//! A [`Unit`] is named like a systemd unit. Its process joins a job object of
//! that name, so any process of this user can tell whether the unit runs and
//! end everything in it, and it all ends if the main process dies. A named
//! event asks it to stop first, as SIGTERM would.

use std::fs::OpenOptions;
use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    OpenJobObjectW,
};
use windows_sys::Win32::System::SystemServices::{JOB_OBJECT_QUERY, JOB_OBJECT_TERMINATE};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};

use super::job::Job;
use super::security::Private;
use super::{check, owned, wide};

/// Names the unit a process was started as, for
/// [`assigned`](crate::supervision::assigned).
pub const UNIT_VARIABLE: &str = "PATTERM_HOST_UNIT";
/// How long a started unit gets to join its job.
const START: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit(String);

impl Unit {
    /// `name` may hold letters, digits, `-`, `_` and `.`.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// `Global`, so a server in another session of this user, such as one
    /// over SSH, sees the same units. Creating these kinds of object there
    /// needs no privilege.
    fn job_name(&self) -> Vec<u16> {
        wide(format!(r"Global\{}", self.0))
    }

    fn stop_name(&self) -> Vec<u16> {
        wide(format!(r"Global\{}.stop", self.0))
    }

    fn open(&self) -> io::Result<Option<Job>> {
        // SAFETY: the name is NUL-terminated and outlives the call.
        let handle = unsafe {
            OpenJobObjectW(
                JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE,
                0,
                self.job_name().as_ptr(),
            )
        };
        match owned(handle) {
            Ok(handle) => Ok(Some(Job::from_handle(handle))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether the unit's main process runs.
    pub fn is_active(&self) -> io::Result<bool> {
        Ok(self.open()?.is_some())
    }

    /// Starts `command` as this unit, free of this process's own job and
    /// console, writing its output to `log`. Its process must call
    /// [`join`](Self::join). Blocks until it has, or it exits.
    pub fn start(&self, command: &mut Command, log: Option<&Path>) -> io::Result<()> {
        let output = || match log {
            Some(log) => OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .map(Stdio::from),
            None => Ok(Stdio::null()),
        };
        command
            .stdin(Stdio::null())
            .stdout(output()?)
            .stderr(output()?);
        // A hidden console rather than none: console programs it starts then
        // share it instead of each opening a window.
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        let started = command
            .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
            .spawn();
        let mut child = match started {
            // This process's job doesn't let children leave it.
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                command.creation_flags(flags).spawn()?
            }
            started => started?,
        };
        let deadline = Instant::now() + START;
        while !self.is_active()? {
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!(
                    "{} ended at once: {status}",
                    self.0
                )));
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                return Err(io::Error::other(format!("{} didn't start in time", self.0)));
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    /// Makes this process the unit's main one. Fails if the unit runs.
    pub fn join(&self) -> io::Result<Membership> {
        self.join_with(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    /// [`join`](Self::join) for a unit that starts other units: those leave
    /// its job, so they outlive it. Its other children still end with it.
    pub fn join_and_let_children_leave(&self) -> io::Result<Membership> {
        self.join_with(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK)
    }

    fn join_with(&self, limits: u32) -> io::Result<Membership> {
        let private = Private::new(false)?;
        let attributes = private.attributes();
        // SAFETY: the names and attributes outlive the calls, and the last
        // error is read straight after the call that set it.
        let (stop, job) = unsafe {
            let stop = owned(CreateEventW(&attributes, 1, 0, self.stop_name().as_ptr()))?;
            let handle = CreateJobObjectW(&attributes, self.job_name().as_ptr());
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            let job = owned(handle)?;
            if existed {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is already running", self.0),
                ));
            }
            (stop, Job::from_handle(job))
        };
        job.limit(limits)?;
        // SAFETY: the pseudo handle needs no closing.
        job.assign(unsafe { GetCurrentProcess() })?;
        Ok(Membership { stop, _job: job })
    }

    /// Asks the unit to stop, then ends whatever is left in it after `grace`.
    /// Blocks until it has gone.
    pub fn stop(&self, grace: Duration) -> io::Result<()> {
        if !self.is_active()? {
            return Ok(());
        }
        // SAFETY: the name outlives the call, and the handle is owned.
        let asked = owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, self.stop_name().as_ptr()) })
            // SAFETY: the event is open.
            .and_then(|stop| check(unsafe { SetEvent(stop.as_raw_handle()) }));
        if asked.is_ok() && self.gone_within(grace)? {
            return Ok(());
        }
        if let Some(job) = self.open()? {
            job.terminate();
        }
        if self.gone_within(Duration::from_secs(5))? {
            return Ok(());
        }
        Err(io::Error::other(format!("{} didn't stop", self.0)))
    }

    fn gone_within(&self, time: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + time;
        while self.is_active()? {
            if Instant::now() > deadline {
                return Ok(false);
            }
            std::thread::sleep(POLL);
        }
        Ok(true)
    }
}

/// Ends a child's whole tree when dropped, except units it started.
#[derive(Debug)]
pub struct ChildJob(#[expect(dead_code, reason = "held for its drop")] Job);

/// Starts a child in a job of its own, without a console window.
pub fn spawn_in_job(command: &mut Command) -> io::Result<(Child, ChildJob)> {
    let job = Job::new()?;
    job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .spawn()?;
    if let Err(error) = job.adopt_suspended(child.as_raw_handle()) {
        let _ = child.kill();
        return Err(error);
    }
    Ok((child, ChildJob(job)))
}

/// Held for the unit's life. Dropping it ends this process and everything the
/// unit started, so keep it until the process is done.
#[derive(Debug)]
pub struct Membership {
    stop: OwnedHandle,
    _job: Job,
}

impl Membership {
    /// Blocks until someone calls [`Unit::stop`].
    pub fn wait(&self) -> io::Result<()> {
        // SAFETY: the event stays open for the call.
        match unsafe { WaitForSingleObject(self.stop.as_raw_handle(), INFINITE) } {
            WAIT_OBJECT_0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use super::*;

    const NAME: &str = "PATTERM_TEST_UNIT";
    const STUBBORN: &str = "PATTERM_TEST_STUBBORN";

    /// The unit's main process, when the tests below start it.
    #[test]
    fn unit_process() {
        let Ok(name) = std::env::var(NAME) else {
            return;
        };
        let membership = Unit::new(name).join().unwrap();
        membership.wait().unwrap();
        if std::env::var_os(STUBBORN).is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    fn start(unit: &Unit, stubborn: bool) -> io::Result<()> {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "windows::host::tests::unit_process"])
            .env(NAME, &unit.0);
        if stubborn {
            command.env(STUBBORN, "1");
        }
        unit.start(&mut command, None)
    }

    #[test]
    fn a_unit_runs_once_and_stops_even_when_it_ignores_the_request() {
        for stubborn in [false, true] {
            let unit = Unit::new(format!("patterm-test-{}-{stubborn}", std::process::id()));
            assert!(!unit.is_active().unwrap());
            start(&unit, stubborn).unwrap();
            assert!(unit.is_active().unwrap());
            assert_eq!(
                unit.join().unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
            unit.stop(Duration::from_secs(1)).unwrap();
            assert!(!unit.is_active().unwrap());
            unit.stop(Duration::from_secs(1)).unwrap();
        }
    }
}
