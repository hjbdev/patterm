//! Comparing paths kept as text.
//!
//! Linux compares them byte for byte. Windows ignores case and takes `/` for
//! `\\`: git reports `C:/x` for `C:\\x`. Store what [`stored`] returns and
//! compare [`key`]s, never raw text.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The form to store for a new row: absolute, and on Windows with
/// backslashes and a capital drive letter.
pub fn stored(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    let native = native(path);
    let full = std::path::absolute(&native)
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or(native);
    let mut full = full.replace('/', "\\");
    if full.as_bytes().get(1) == Some(&b':') {
        full[..1].make_ascii_uppercase();
    }
    while full.len() > 3 && full.ends_with('\\') {
        full.pop();
    }
    full
}

/// Equal keys name the same path.
pub fn key(path: &str) -> String {
    if cfg!(windows) {
        stored(path).to_lowercase()
    } else {
        path.to_owned()
    }
}

/// Whether both name the same path.
pub fn same(one: impl AsRef<Path>, other: impl AsRef<Path>) -> bool {
    let (one, other) = (one.as_ref(), other.as_ref());
    one == other || (cfg!(windows) && key(&one.to_string_lossy()) == key(&other.to_string_lossy()))
}

/// Whether two parts of a path have the same name.
pub fn same_part(one: &OsStr, other: &OsStr) -> bool {
    one == other || (cfg!(windows) && one.eq_ignore_ascii_case(other))
}

/// The last part of a path kept as text.
pub fn name(path: &str) -> Option<&str> {
    path.rsplit(|c| c == '/' || (cfg!(windows) && c == '\\'))
        .find(|part| !part.is_empty())
}

/// Whether `child` is `parent` or lies beneath it, by name.
pub fn contains(parent: &Path, child: &Path) -> bool {
    if !cfg!(windows) {
        return child.starts_with(parent);
    }
    let key = |path: &Path| PathBuf::from(key(&path.to_string_lossy()));
    key(child).starts_with(key(parent))
}

/// [`contains`] for paths kept as text, which may name nothing real. A
/// trailing separator on `parent` matches nothing but itself.
pub fn text_contains(parent: &str, child: &str) -> bool {
    let (parent, child) = (key(parent), key(child));
    child == parent
        || child
            .strip_prefix(&parent)
            .is_some_and(|rest| rest.starts_with(std::path::MAIN_SEPARATOR))
}

/// Agents started from Git Bash or Cygwin record `/c/Users/x` for
/// `C:\\Users\\x`. Gives those, and `\\\\?\\C:\\x`, their native form.
pub fn native(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    from_posix(path).unwrap_or_else(|| path.to_owned())
}

fn from_posix(path: &str) -> Option<String> {
    let drive = |text: &str| {
        let bytes = text.as_bytes();
        bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':')
    };
    for prefix in [r"\\?\", r"\\.\", "//?/", "//./"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return drive(rest).then(|| rest.to_owned());
        }
    }
    let rest = path.strip_prefix('/')?;
    let rest = rest.strip_prefix("cygdrive/").unwrap_or(rest);
    let letter = rest.chars().next().filter(char::is_ascii_alphabetic)?;
    let after = &rest[1..];
    if !after.is_empty() && !after.starts_with('/') {
        return None;
    }
    Some(format!(
        "{}:\\{}",
        letter.to_ascii_uppercase(),
        after.trim_start_matches('/').replace('/', "\\")
    ))
}

/// A path relative to a root as agents and the client see it: with `/`.
pub fn slashed(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_bash_and_verbatim_paths_have_native_forms() {
        assert_eq!(from_posix("/c/Users/x").as_deref(), Some(r"C:\Users\x"));
        assert_eq!(from_posix("/cygdrive/d").as_deref(), Some("D:\\"));
        assert_eq!(from_posix(r"\\?\C:\x").as_deref(), Some(r"C:\x"));
        assert_eq!(from_posix("/usr/bin"), None);
        assert_eq!(from_posix(r"C:\x"), None);
    }

    #[test]
    fn only_windows_folds_case_and_separators() {
        let (one, other) = (r"C:\Work\App", "c:/work/app/");
        assert_eq!(same(one, other), cfg!(windows));
        assert_eq!(
            contains(Path::new(other), Path::new(r"C:\WORK\app\src")),
            cfg!(windows)
        );
        assert!(contains(Path::new("/a"), Path::new("/a/b")));
        assert!(!contains(Path::new("/a"), Path::new("/ab")));
    }
}
