//! This user's environment as Windows builds it from the registry.

use std::collections::HashMap;
use std::io;
use std::os::windows::io::AsRawHandle as _;
use std::ptr;

use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{check, owned};

pub fn login() -> io::Result<HashMap<String, String>> {
    let mut token = ptr::null_mut();
    let mut block = ptr::null_mut();
    // SAFETY: both outputs outlive their calls, and the token is owned.
    let _token = unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        ))?;
        let token = owned(token)?;
        check(CreateEnvironmentBlock(&mut block, token.as_raw_handle(), 0))?;
        token
    };
    let mut variables = HashMap::new();
    let mut next = block.cast::<u16>().cast_const();
    // SAFETY: the block is a run of NUL-terminated UTF-16 strings that ends
    // with an empty one, and nothing reads it once it is destroyed.
    unsafe {
        loop {
            let length = (0..).take_while(|index| *next.add(*index) != 0).count();
            if length == 0 {
                break;
            }
            let entry = String::from_utf16_lossy(std::slice::from_raw_parts(next, length));
            // Names such as `=C:` hold each drive's directory.
            if let Some((name, value)) = entry.split_once('=')
                && !name.is_empty()
            {
                variables.insert(name.to_owned(), value.to_owned());
            }
            next = next.add(length + 1);
        }
        DestroyEnvironmentBlock(block);
    }
    Ok(variables)
}
