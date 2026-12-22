//! Job objects: Windows' way to end a tree of processes together.

use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle, RawHandle};
use std::ptr;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

use super::{check, owned};

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Resumes every thread of a process. Documented only for drivers, but
    /// stable since Windows XP. The standard library doesn't keep the thread
    /// handle `ResumeThread` needs.
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Closing the last handle ends every process in the job.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: no name and default security.
        let job = Self(owned(unsafe {
            CreateJobObjectW(ptr::null(), ptr::null())
        })?);
        job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        Ok(job)
    }

    pub fn from_handle(handle: OwnedHandle) -> Self {
        Self(handle)
    }

    pub fn limit(&self, flags: u32) -> io::Result<()> {
        // SAFETY: an all-zero value is valid and outlives the call, which
        // gets its real size.
        check(unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = flags;
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })
    }

    pub fn assign(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: both handles are open for the call.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) })
    }

    /// Takes in a process started suspended, then lets it run.
    pub fn adopt_suspended(&self, process: RawHandle) -> io::Result<()> {
        self.assign(process)?;
        // SAFETY: the handle is open and has full access, as its creator's.
        let status = unsafe { NtResumeProcess(process) };
        if status < 0 {
            return Err(io::Error::other(format!(
                "the process could not be resumed (NTSTATUS {status:#x})"
            )));
        }
        Ok(())
    }

    pub fn terminate(&self) {
        // SAFETY: the handle is open. Failing means the job is already empty.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    /// Closes the job without ending what runs in it.
    pub fn release(self) {
        let _ = self.limit(0);
    }
}
