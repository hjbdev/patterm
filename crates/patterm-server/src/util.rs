//! Shared lightweight helpers across the server.

use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Trims leading and trailing whitespace and line terminators matching
/// ECMA-262 `String.prototype.trim` (excludes U+0085, includes U+FEFF).
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// Acquires a mutex, recovering the inner value if a previous holder panicked.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub use patterm_platform::fs::{create_private_dir, ensure_private_dir};

/// Atomically writes `contents` to `path` via a unique private temp file,
/// `sync_all`, and rename.
pub fn write_private_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = patterm_platform::fs::private(&mut options).open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Writes `contents` to `path` for this user alone.
pub fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    patterm_platform::fs::private(&mut options)
        .open(path)?
        .write_all(contents)?;
    patterm_platform::fs::restrict_file(path)
}

/// Kills the process group led by `pid`. It may already be gone.
pub fn kill_process_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        patterm_platform::process::kill_group(pid);
    }
}
