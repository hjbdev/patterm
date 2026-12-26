//! Files and directories only this user can reach, and file identity.
//!
//! Linux and macOS use modes. Windows uses a protected access list naming this user,
//! SYSTEM and Administrators, who can read any file anyway, as root can.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Which file a path names, so a replaced or aliased file can be told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    pub volume: u64,
    pub index: u64,
}

/// Makes a file these options create readable by this user alone. On Windows
/// a file takes its directory's access list, so create it in a
/// [private directory](create_private_dir), or call [`restrict_file`].
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// Creates a file that mustn't exist yet, for this user alone whatever its
/// directory allows.
pub fn create_new_private(path: &Path) -> io::Result<File> {
    let file = private(OpenOptions::new().read(true).write(true).create_new(true)).open(path)?;
    #[cfg(windows)]
    crate::windows::security::restrict(path, false)?;
    Ok(file)
}

/// [`create_new_private`] without blocking.
pub async fn create_new_private_async(path: &Path) -> io::Result<tokio::fs::File> {
    let path = path.to_owned();
    blocking(move || create_new_private(&path))
        .await
        .map(tokio::fs::File::from_std)
}

/// [`create_private_dir`] without blocking.
pub async fn create_private_dir_async(directory: &Path) -> io::Result<()> {
    let directory = directory.to_owned();
    blocking(move || create_private_dir(&directory)).await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

/// Never follows a symlink at the end of the path, and never waits on a FIFO.
/// Linux refuses to open the link. Windows opens the link itself, whose
/// metadata isn't a regular file's, so check `is_file` on the handle.
pub fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        options,
        (nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits(),
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        options,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    options
}

/// Whether opening failed because [`no_follow`] met a symlink.
pub fn is_symlink_refusal(error: &io::Error) -> bool {
    #[cfg(unix)]
    return error.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32);
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

/// Creates `directory` and any missing parents, for this user alone.
pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
    }
    #[cfg(windows)]
    crate::windows::security::create_private_dir(directory)
}

/// Creates `directory` if needed, and makes an existing one private.
pub fn ensure_private_dir(directory: &Path) -> io::Result<()> {
    create_private_dir(directory)?;
    restrict_dir(directory)
}

/// Makes an existing directory this user's alone.
pub fn restrict_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    crate::windows::security::restrict(directory, true)
}

/// Makes an existing file this user's alone.
pub fn restrict_file(file: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    crate::windows::security::restrict(file, false)
}

/// Makes an open file this user's alone, and says whether it worked: some
/// filesystems ignore it.
pub fn make_private(file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(file.metadata()?.permissions().mode() & 0o7777 == 0o600)
    }
    #[cfg(windows)]
    {
        crate::windows::security::restrict(&opened_path(file)?, false)?;
        is_private(file)
    }
}

/// Whether this user owns an open file or directory, and no other ordinary
/// user can open it.
pub fn is_private(file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = file.metadata()?;
        Ok(metadata.mode() & 0o077 == 0 && metadata.uid() == nix::unistd::geteuid().as_raw())
    }
    #[cfg(windows)]
    crate::windows::security::is_private(file)
}

/// [`is_private`] for a directory, which must not be a symlink.
pub fn is_private_dir(directory: &Path) -> io::Result<bool> {
    if !std::fs::symlink_metadata(directory)?.is_dir() {
        return Ok(false);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut options,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS
            | windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    is_private(&options.open(directory)?)
}

/// An open file of either kind, the standard library's or tokio's.
#[cfg(unix)]
pub use std::os::fd::AsFd as AsFile;
#[cfg(windows)]
pub use std::os::windows::io::AsHandle as AsFile;

/// The real path of an open file. The system answers from the handle, so
/// nothing done to the path after opening can change it. Fails for a file
/// deleted since.
pub fn opened_path(file: &impl AsFile) -> io::Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut real = PathBuf::new();
        nix::fcntl::fcntl(file, nix::fcntl::FcntlArg::F_GETPATH(&mut real))?;
        // It still names a deleted file.
        if nix::sys::stat::fstat(file)?.st_nlink == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(real)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::fd::AsRawFd as _;
        let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_fd().as_raw_fd()))?;
        if !real.is_absolute() || real.to_string_lossy().ends_with(" (deleted)") {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(real)
    }
    #[cfg(windows)]
    crate::windows::security::opened_path(file.as_handle()).map(plain)
}

/// Makes `to` the same symlink as `from`.
pub fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    symlink(&std::fs::read_link(from)?, to)
}

/// Makes `link` a symlink to `target`, which may be relative to it. Windows
/// refuses without Developer Mode.
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    if link
        .parent()
        .is_some_and(|parent| parent.join(target).is_dir())
    {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Flushes a file's contents, or a directory's entries, to the disk.
pub fn sync(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true);
    // Windows only flushes what is open for writing, and opens a directory
    // only when asked to.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        options.write(true),
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS,
    );
    options.open(path)?.sync_all()
}

/// Removes a directory whose programs have just ended. Windows keeps their
/// files busy for a moment, so there it tries for two seconds.
pub async fn remove_dir_all(directory: &Path) -> io::Result<()> {
    let mut attempts = if cfg!(windows) { 20 } else { 0 };
    loop {
        match tokio::fs::remove_dir_all(directory).await {
            Err(error) if attempts > 0 && error.kind() != io::ErrorKind::NotFound => {
                attempts -= 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
}

/// Whether paths start at a drive, so nothing lies above a drive's root.
pub const HAS_DRIVES: bool = cfg!(windows);

/// The root of each drive, such as `C:\\`. None elsewhere.
pub fn drives() -> Vec<String> {
    if !HAS_DRIVES {
        return Vec::new();
    }
    (b'A'..=b'Z')
        .map(|letter| format!("{}:\\", char::from(letter)))
        .filter(|root| Path::new(root).is_dir())
        .collect()
}

/// Whether this user owns an open file.
pub fn is_owned(file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(file.metadata()?.uid() == nix::unistd::geteuid().as_raw())
    }
    #[cfg(windows)]
    crate::windows::security::is_owned(file)
}

/// Which file an open handle names, and how many names it has.
pub fn identity(file: &File) -> io::Result<(FileId, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = file.metadata()?;
        let id = FileId {
            volume: metadata.dev(),
            index: metadata.ino(),
        };
        Ok((id, metadata.nlink()))
    }
    #[cfg(windows)]
    crate::windows::security::identity(file)
}

/// Which file `path` names, following symlinks. Works for directories too.
pub fn path_identity(path: &Path) -> io::Result<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = std::fs::metadata(path)?;
        Ok(FileId {
            volume: metadata.dev(),
            index: metadata.ino(),
        })
    }
    #[cfg(windows)]
    identity(&open_attributes(path)?).map(|(id, _)| id)
}

/// Identifies one version of a file: replacing or changing it changes this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub id: FileId,
    pub size: u64,
    pub modified: (i64, i64),
    /// When its contents or attributes last changed. A program can set
    /// `modified` back, but not this.
    pub changed: (i64, i64),
}

/// The stamp of an open file.
pub fn stamp(file: &File) -> io::Result<Stamp> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.ctime(), metadata.ctime_nsec())
    };
    #[cfg(windows)]
    let changed = since_epoch(crate::windows::security::changed(file)?);
    Ok(Stamp {
        id: identity(file)?.0,
        size: metadata.len(),
        modified: modified(&metadata),
        changed,
    })
}

/// The stamp of the file `path` names, following symlinks. Needs no right to
/// read it.
pub fn path_stamp(path: &Path) -> io::Result<Stamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let metadata = std::fs::metadata(path)?;
        Ok(Stamp {
            id: FileId {
                volume: metadata.dev(),
                index: metadata.ino(),
            },
            size: metadata.len(),
            modified: modified(&metadata),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
    #[cfg(windows)]
    stamp(&open_attributes(path)?)
}

/// Opens a file or directory only to ask about it, which works even while
/// another program holds it.
#[cfg(windows)]
fn open_attributes(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Windows counts 100 ns steps from 1601.
#[cfg(windows)]
fn since_epoch(ticks: i64) -> (i64, i64) {
    const EPOCH: i64 = 116_444_736_000_000_000;
    let ticks = ticks - EPOCH;
    (
        ticks.div_euclid(10_000_000),
        ticks.rem_euclid(10_000_000) * 100,
    )
}

/// When a file last changed, as seconds and nanoseconds since 1970.
pub fn modified(metadata: &Metadata) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.mtime(), metadata.mtime_nsec())
    }
    #[cfg(windows)]
    since_epoch(std::os::windows::fs::MetadataExt::last_write_time(metadata) as i64)
}

/// The real path of an existing file, with every symlink resolved. Windows'
/// own answer starts with `\\?\`, which many programs refuse and which never
/// equals a path the user typed, so that goes wherever the short form works.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    let real = plain(real);
    Ok(real)
}

/// [`canonicalize`] without blocking.
pub async fn canonicalize_async(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let real = tokio::fs::canonicalize(path).await?;
    #[cfg(windows)]
    let real = plain(real);
    Ok(real)
}

#[cfg(windows)]
fn plain(path: PathBuf) -> PathBuf {
    /// Longer paths only open in the `\\?\` form.
    const LIMIT: usize = 260;
    let Some(rest) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) else {
        return path;
    };
    let short = match rest.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}"),
        None if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        None => return path,
    };
    if short.encode_utf16().count() >= LIMIT {
        return path;
    }
    PathBuf::from(short)
}

/// Gives `target` a second name that shares its contents. Symlinks need
/// Developer Mode on Windows, so it uses a hard link, which fails when the
/// two are on different drives.
pub fn link_file(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    std::fs::hard_link(target, link)
}

/// Whether the file can be run: an execute bit on Linux. Windows has none, so
/// any regular file counts and its extension decides.
pub fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let runs = nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok();
    #[cfg(not(unix))]
    let runs = true;
    metadata.is_file() && runs
}

/// Sets a file's permission bits. Windows has none.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Lets this user run a file. Windows needs nothing.
pub fn make_executable(path: &Path) -> io::Result<()> {
    set_mode(path, 0o700)
}

/// Bytes this user may still write to the disk holding the existing `path`.
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        let stats = nix::sys::statvfs::statvfs(path)?;
        #[allow(
            clippy::useless_conversion,
            reason = "statvfs counters are narrower than u64 on some Unix targets"
        )]
        Ok(u64::from(stats.blocks_available()) * u64::from(stats.fragment_size()))
    }
    #[cfg(windows)]
    crate::windows::security::free_bytes(path)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use super::*;

    #[test]
    fn a_private_directory_keeps_its_files_private() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("a/b");
        create_private_dir(&directory).unwrap();
        assert!(is_private_dir(&directory).unwrap());
        let path = directory.join("secret");
        let file = private(OpenOptions::new().read(true).write(true).create_new(true))
            .open(&path)
            .unwrap();
        assert!(is_private(&file).unwrap());
        assert!(is_owned(&file).unwrap());
        // Creating it again leaves it alone.
        create_private_dir(&directory).unwrap();
    }

    #[test]
    fn files_and_directories_sync() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        std::fs::write(&path, "x").unwrap();
        sync(&path).unwrap();
        sync(root.path()).unwrap();
    }

    #[test]
    fn restricting_a_shared_file_makes_it_private() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shared");
        std::fs::write(&path, "x").unwrap();
        restrict_file(&path).unwrap();
        assert!(is_private(&File::open(&path).unwrap()).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"x");
    }

    #[test]
    fn identity_follows_the_file_and_not_its_name() {
        let root = tempfile::tempdir().unwrap();
        let (one, two) = (root.path().join("one"), root.path().join("two"));
        std::fs::write(&one, "x").unwrap();
        std::fs::hard_link(&one, &two).unwrap();
        assert_eq!(path_identity(&one).unwrap(), path_identity(&two).unwrap());
        let (id, links) = identity(&File::open(&two).unwrap()).unwrap();
        assert_eq!((id, links), (path_identity(&one).unwrap(), 2));
        std::fs::remove_file(&two).unwrap();
        std::fs::write(&two, "x").unwrap();
        assert_ne!(path_identity(&one).unwrap(), path_identity(&two).unwrap());
        assert!(path_identity(root.path()).is_ok());
    }

    #[test]
    fn modified_agrees_with_the_standard_library() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let metadata = file.as_file().metadata().unwrap();
        let since = metadata
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        assert_eq!(
            modified(&metadata),
            (since.as_secs() as i64, i64::from(since.subsec_nanos()))
        );
        assert!(free_bytes(file.path().parent().unwrap()).unwrap() > 0);
    }
}
