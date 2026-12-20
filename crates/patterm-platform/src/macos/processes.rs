//! Other processes, from libproc.

use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;

use nix::libc;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use crate::process::Working;

/// `proc_info.h` keeps these from the SDK, but they haven't changed since
/// launchd gained coalitions in OS X 10.10.
const PROC_PIDCOALITIONINFO: libc::c_int = 20;

#[repr(C)]
struct CoalitionInfo {
    resource: u64,
    jetsam: u64,
    reserved: [u64; 3],
}

/// One launchd job's processes. IDs are never used again before a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coalition(pub u64);

pub fn own_coalition() -> io::Result<Coalition> {
    // SAFETY: getpid can't fail.
    coalition(unsafe { libc::getpid() })
}

pub fn coalition(pid: i32) -> io::Result<Coalition> {
    // SAFETY: every bit pattern is a valid `CoalitionInfo`.
    unsafe { info::<CoalitionInfo>(pid, PROC_PIDCOALITIONINFO) }
        .map(|info| Coalition(info.resource))
}

impl Coalition {
    /// Its processes, without this one.
    fn others(self) -> Vec<i32> {
        let own = i32::try_from(std::process::id()).unwrap_or_default();
        pids()
            .unwrap_or_default()
            .into_iter()
            .filter(|pid| *pid != own && coalition(*pid).is_ok_and(|found| found == self))
            .collect()
    }

    /// Whether nothing but this process is left in it.
    pub fn is_empty(self) -> bool {
        self.others().is_empty()
    }

    /// Signals every process in it but this one and `except`.
    pub fn signal(self, signal: Signal, except: Option<i32>) {
        for pid in self.others() {
            if Some(pid) != except {
                let _ = kill(Pid::from_raw(pid), signal);
            }
        }
    }
}

/// As [`crate::process::working_directories`].
pub fn working_directories() -> io::Result<Vec<Working>> {
    Ok(pids()?
        .into_iter()
        .filter_map(|pid| {
            // SAFETY: every bit pattern is a valid `proc_vnodepathinfo`.
            let paths: libc::proc_vnodepathinfo =
                unsafe { info(pid, libc::PROC_PIDVNODEPATHINFO) }.ok()?;
            let directory = text(paths.pvi_cdir.vip_path.as_flattened());
            (!directory.is_empty()).then(|| Working {
                pid: pid.unsigned_abs(),
                name: name(pid),
                directory: PathBuf::from(std::ffi::OsStr::from_bytes(&directory)),
            })
        })
        .collect())
}

fn name(pid: i32) -> String {
    let mut buffer = [0 as libc::c_char; 64];
    // SAFETY: the buffer is as long as the call is told.
    unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    String::from_utf8_lossy(&text(&buffer)).into_owned()
}

/// A C string in a fixed buffer.
fn text(buffer: &[libc::c_char]) -> Vec<u8> {
    buffer
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| byte.cast_unsigned())
        .collect()
}

fn pids() -> io::Result<Vec<i32>> {
    // SAFETY: without a buffer the call only counts.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Room for processes started since.
    let mut pids = vec![0; usize::try_from(count).unwrap_or(0) + 256];
    let size = libc::c_int::try_from(pids.len() * size_of::<i32>()).map_err(io::Error::other)?;
    // SAFETY: the buffer is as long as the call is told.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids.retain(|pid| *pid > 0);
    Ok(pids)
}

/// # Safety
///
/// `T` must be the structure `flavor` fills, and valid for any bits.
unsafe fn info<T>(pid: i32, flavor: libc::c_int) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let size = libc::c_int::try_from(size_of::<T>()).map_err(io::Error::other)?;
    // SAFETY: the buffer is as long as the call is told, and the caller
    // promises that it is the one `flavor` fills.
    unsafe {
        if libc::proc_pidinfo(pid, flavor, 0, value.as_mut_ptr().cast(), size) != size {
            return Err(io::Error::last_os_error());
        }
        Ok(value.assume_init())
    }
}
