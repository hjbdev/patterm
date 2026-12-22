//! Access lists, file identity and free space.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::{AsRawHandle as _, BorrowedHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorDacl,
    GetTokenInformation, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_BASIC_INFO, FileBasicInfo,
    GetDiskFreeSpaceExW, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW,
};
use windows_sys::Win32::System::SystemServices::ACCESS_DENIED_ACE_TYPE;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{check, owned, wide};
use crate::fs::FileId;

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// The creator, whom Windows replaces with the owner on each new child.
const CREATOR_OWNER: &str = "S-1-3-0";

/// Memory a Win32 call allocated with `LocalAlloc`.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that says to free it this way.
        unsafe { LocalFree(self.0) };
    }
}

/// The account that owns a process, as its SID's text.
pub fn process_user(process: HANDLE) -> io::Result<String> {
    let mut token = ptr::null_mut();
    // SAFETY: `token` outlives the call, and the handle is owned from here.
    let token: OwnedHandle = unsafe {
        check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        owned(token)?
    };
    let mut length = 0;
    // SAFETY: a null buffer of no bytes only asks for the length.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut length,
        );
    }
    // u64s, so TOKEN_USER's pointer is aligned.
    let mut buffer = vec![0_u64; (length as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds `length` bytes, and the SID points into it.
    unsafe {
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        ))?;
        sid_text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// This user's SID.
pub fn current_user() -> io::Result<&'static str> {
    static USER: OnceLock<String> = OnceLock::new();
    if let Some(user) = USER.get() {
        return Ok(user);
    }
    // SAFETY: the pseudo handle needs no closing.
    let user = process_user(unsafe { GetCurrentProcess() })?;
    Ok(USER.get_or_init(|| user))
}

pub fn is_system(sid: &str) -> bool {
    sid == SYSTEM
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = ptr::null_mut();
    // SAFETY: the caller vouches for `sid`; the text is NUL-terminated.
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut text))?;
        let _free = Local(text.cast());
        let length = (0..).take_while(|index| *text.add(*index) != 0).count();
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
            text, length,
        )))
    }
}

/// A protected access list for this user, SYSTEM and Administrators.
/// `Protected` drops what the parent directory would add.
pub(crate) struct Private(Local);

impl Private {
    /// For a file, or a directory whose children inherit the list.
    pub fn new(directory: bool) -> io::Result<Self> {
        let inherit = if directory { "OICI" } else { "" };
        let user = current_user()?;
        let text = wide(format!(
            "D:P(A;{inherit};FA;;;{user})(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)"
        ));
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text is NUL-terminated; the result is freed on drop.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(Local(descriptor)))
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: 0,
        }
    }

    fn list(&self) -> io::Result<*mut ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut list = ptr::null_mut();
        // SAFETY: the descriptor is valid while `self` lives, and so is the
        // list inside it.
        check(unsafe {
            GetSecurityDescriptorDacl(self.0.0, &mut present, &mut list, &mut defaulted)
        })?;
        Ok(list)
    }
}

pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    if directory.is_dir() {
        return Ok(());
    }
    if let Some(parent) = directory
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        create_private_dir(parent)?;
    }
    let private = Private::new(true)?;
    let path = wide(std::path::absolute(directory)?);
    // SAFETY: the path and the attributes outlive the call.
    match check(unsafe { CreateDirectoryW(path.as_ptr(), &private.attributes()) }) {
        Err(error)
            if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) && directory.is_dir() =>
        {
            Ok(())
        }
        result => result,
    }
}

pub fn restrict(path: &Path, directory: bool) -> io::Result<()> {
    let private = Private::new(directory)?;
    let path = wide(std::path::absolute(path)?);
    // SAFETY: every pointer outlives the call.
    let code = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            private.list()?,
            ptr::null(),
        )
    };
    win32(code)
}

fn win32(code: u32) -> io::Result<()> {
    if code == 0 {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(code as i32))
}

/// An open file's owner, and its access list. A null list lets anyone in.
fn security(file: &File) -> io::Result<(String, *mut ACL, Local)> {
    let (mut owner, mut list) = (ptr::null_mut(), ptr::null_mut());
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the out pointers outlive the call. `owner` and `list` point
    // into the descriptor, which the caller holds.
    unsafe {
        win32(GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut list,
            ptr::null_mut(),
            &mut descriptor,
        ))?;
        let descriptor = Local(descriptor);
        Ok((sid_text(owner)?, list, descriptor))
    }
}

/// Files an elevated process creates belong to Administrators.
fn ours(owner: &str) -> io::Result<bool> {
    Ok(owner == current_user()? || owner == ADMINISTRATORS)
}

pub fn is_owned(file: &File) -> io::Result<bool> {
    ours(&security(file)?.0)
}

pub fn is_private(file: &File) -> io::Result<bool> {
    let (owner, list, _descriptor) = security(file)?;
    if list.is_null() || !ours(&owner)? {
        return Ok(false);
    }
    let user = current_user()?;
    // SAFETY: the list lives in `_descriptor`, and GetAce returns entries
    // inside it. Allowed and denied entries share one layout.
    unsafe {
        for index in 0..u32::from((*list).AceCount) {
            let mut entry = ptr::null_mut();
            check(GetAce(list, index, &mut entry))?;
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            let header = (*entry).Header;
            if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
                || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
            {
                continue;
            }
            // 0 is an ordinary allowed entry. Others carry conditions this
            // doesn't read, so they count as someone else's.
            if header.AceType != 0 {
                return Ok(false);
            }
            let sid = sid_text((&raw const (*entry).SidStart).cast_mut().cast())?;
            if ![user, SYSTEM, ADMINISTRATORS, CREATOR_OWNER].contains(&sid.as_str()) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub fn identity(file: &File) -> io::Result<(FileId, u64)> {
    // SAFETY: an all-zero value is valid, and it outlives the call.
    let information = unsafe {
        let mut information: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        check(GetFileInformationByHandle(
            file.as_raw_handle(),
            &mut information,
        ))?;
        information
    };
    let id = FileId {
        volume: u64::from(information.dwVolumeSerialNumber),
        index: u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow),
    };
    Ok((id, u64::from(information.nNumberOfLinks)))
}

pub fn opened_path(file: BorrowedHandle<'_>) -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 1024];
    loop {
        // SAFETY: the buffer and its length match.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        match length {
            0 => return Err(io::Error::last_os_error()),
            length if length < buffer.len() => {
                return Ok(PathBuf::from(OsString::from_wide(&buffer[..length])));
            }
            needed => buffer.resize(needed + 1, 0),
        }
    }
}

/// When a file's contents or attributes last changed, in Windows' own units.
pub fn changed(file: &File) -> io::Result<i64> {
    // SAFETY: an all-zero value is valid, outlives the call, and its real
    // size is given.
    unsafe {
        let mut information: FILE_BASIC_INFO = std::mem::zeroed();
        check(GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut information).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ))?;
        Ok(information.ChangeTime)
    }
}

pub fn free_bytes(path: &Path) -> io::Result<u64> {
    // The call takes a directory.
    let directory = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let directory = wide(std::path::absolute(directory)?);
    let mut free = 0;
    // SAFETY: the path and `free` outlive the call.
    check(unsafe {
        GetDiskFreeSpaceExW(
            directory.as_ptr(),
            &mut free,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    })?;
    Ok(free)
}
