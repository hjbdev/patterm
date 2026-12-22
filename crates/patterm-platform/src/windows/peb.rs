//! Other processes' working directories, which Windows keeps only in each
//! process's own memory. Debuggers and Process Explorer read them this way;
//! the layout is stable but undocumented.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

use super::{check, owned};
use crate::process::Working;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: i32,
        information: *mut BasicInformation,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct BasicInformation {
    exit_status: usize,
    peb: usize,
    affinity: usize,
    priority: usize,
    pid: usize,
    parent: usize,
}

/// `PEB.ProcessParameters`, after the flags, mutant, image base and loader.
const PARAMETERS: usize = 4 * size_of::<usize>();
/// `RTL_USER_PROCESS_PARAMETERS.CurrentDirectory`: four 32-bit fields, then
/// the console handle, its flags and the three standard handles.
const DIRECTORY: usize = 16 + 5 * size_of::<usize>();
/// `UNICODE_STRING.MaximumLength` can't pass this many bytes.
const LONGEST: usize = u16::MAX as usize;

pub fn working_directories() -> io::Result<Vec<Working>> {
    // SAFETY: the snapshot handle is owned from here.
    let snapshot = unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(snapshot)
    };
    let mut found = Vec::new();
    // SAFETY: an all-zero entry is valid once its size is set.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot and the entry outlive the calls.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if let Ok(directory) = working_directory(entry.th32ProcessID) {
            let end = entry
                .szExeFile
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(entry.szExeFile.len());
            found.push(Working {
                pid: entry.th32ProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..end]),
                directory,
            });
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    Ok(found)
}

/// Fails for another user's process, and one of another bitness.
fn working_directory(pid: u32) -> io::Result<PathBuf> {
    // SAFETY: the handle is owned at once.
    let process =
        owned(unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) })?;
    let mut basic = BasicInformation::default();
    // SAFETY: class 0 fills a BasicInformation, whose size is given.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            0,
            &mut basic,
            size_of::<BasicInformation>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 || basic.peb == 0 {
        return Err(io::Error::other("the process can't be read"));
    }
    let mut pointer = [0_usize; 1];
    read(&process, basic.peb + PARAMETERS, &mut pointer)?;
    // A UNICODE_STRING: its length in bytes, then its text's address.
    let mut text = [0_usize; 2];
    read(&process, pointer[0] + DIRECTORY, &mut text)?;
    let length = text[0] & LONGEST;
    let mut units = vec![0_u16; length / 2];
    read(&process, text[1], &mut units)?;
    while units.len() > 3 && units.last() == Some(&u16::from(b'\\')) {
        units.pop();
    }
    Ok(PathBuf::from(OsString::from_wide(&units)))
}

/// Fills `into` from `address` in the other process. `T` is a plain integer.
fn read<T: Copy>(process: &OwnedHandle, address: usize, into: &mut [T]) -> io::Result<()> {
    let length = size_of_val(into);
    let mut copied = 0;
    // SAFETY: the buffer takes `length` bytes, any of which make a valid T.
    // The system checks the address, which is in the other process.
    check(unsafe {
        ReadProcessMemory(
            process.as_raw_handle(),
            address as *const _,
            into.as_mut_ptr().cast(),
            length,
            &mut copied,
        )
    })?;
    if copied == length {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}
