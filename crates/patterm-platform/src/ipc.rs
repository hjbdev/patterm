//! Local sockets between this user's processes, named by a path.
//!
//! Linux and macOS listen on the path. Windows maps it to a named pipe that only this
//! user can open, whose name carries a secret kept beside the path, so no
//! other account can guess it and listen first. `patterm-mcp` and the
//! TypeScript server derive the same name.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use unix::{Listener, ReadHalf, Stream, WriteHalf, connect, split};
#[cfg(windows)]
pub use windows::{Listener, ReadHalf, Stream, WriteHalf, connect, split};

/// Where a process that takes an endpoint by name, such as the terminal
/// host, should listen for `path`.
pub fn endpoint(path: &Path) -> io::Result<PathBuf> {
    #[cfg(unix)]
    return Ok(path.to_owned());
    #[cfg(windows)]
    windows::pipe_name(path).map(PathBuf::from)
}

/// Whether a socket can be named by `path`. Linux allows 107 bytes and
/// macOS 103, which is kept to on both. Windows' pipe names don't grow with the path.
pub fn fits(path: &Path) -> bool {
    cfg!(windows) || path.as_os_str().len() <= 103
}

/// Takes `path` from a listener that is stopping, so nothing new connects.
/// Windows' pipe goes when the listener is dropped.
pub fn unpublish(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path),
            Ok(_) => Err(io::Error::other(format!(
                "{} exists and is not a socket",
                path.display()
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
    #[cfg(windows)]
    {
        let _ = path;
        Ok(())
    }
}

/// Whether something listens on `path`. Windows only.
#[cfg(windows)]
pub fn is_listening(path: &Path) -> bool {
    windows::pipe_name(path).is_ok_and(|name| Path::new(&name).exists())
}

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
    use std::path::{Path, PathBuf};

    pub use tokio::net::UnixStream as Stream;
    pub use tokio::net::unix::{OwnedReadHalf as ReadHalf, OwnedWriteHalf as WriteHalf};

    pub struct Listener {
        inner: tokio::net::UnixListener,
        path: PathBuf,
        id: crate::fs::FileId,
    }

    impl Listener {
        /// Listens on `path` for this user alone, replacing a socket nothing
        /// serves any more. Refuses a live one, and any other kind of file.
        pub fn bind(path: &Path) -> io::Result<Self> {
            match std::fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_socket() => {
                    match std::os::unix::net::UnixStream::connect(path) {
                        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                            std::fs::remove_file(path)?;
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::AddrInUse,
                                format!("{} is already in use", path.display()),
                            ));
                        }
                    }
                }
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "{} exists and is not a socket",
                        path.display()
                    )));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let inner = tokio::net::UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                inner,
                path: path.to_owned(),
                id: crate::fs::path_identity(path)?,
            })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            self.inner.accept().await.map(|(stream, _)| stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            // Another listener may have taken the path over since.
            if crate::fs::path_identity(&self.path).is_ok_and(|id| id == self.id) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        Stream::connect(path).await
    }

    pub fn split(stream: Stream) -> (ReadHalf, WriteHalf) {
        stream.into_split()
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use sha2::{Digest as _, Sha256};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    use crate::windows::security::Private;

    const PREFIX: &str = r"\\.\pipe\";
    const BUFFER: u32 = 64 * 1024;
    const BUSY_RETRIES: usize = 100;

    /// The pipe for `path`, or `path` itself when it already names one.
    pub fn pipe_name(path: &Path) -> io::Result<String> {
        if let Some(name) = path.to_str().filter(|name| name.starts_with(PREFIX)) {
            return Ok(name.to_owned());
        }
        let full = std::path::absolute(path)?.to_string_lossy().to_lowercase();
        let full = Path::new(&full);
        let (Some(directory), Some(name)) = (full.parent(), full.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a socket path needs a directory and a name",
            ));
        };
        let digest = Sha256::new()
            .chain_update(key(directory)?)
            .chain_update(full.to_string_lossy().as_bytes())
            .finalize();
        Ok(format!(
            "{PREFIX}patterm-{}-{}",
            &hex::encode(digest)[..32],
            name.to_string_lossy()
        ))
    }

    /// The directory's secret, created on first use.
    fn key(directory: &Path) -> io::Result<String> {
        let file = directory.join(".ipc-key");
        let read = || {
            std::fs::read_to_string(&file)
                .map(|key| key.trim().to_owned())
                .ok()
                .filter(|key| !key.is_empty())
        };
        if let Some(key) = read() {
            return Ok(key);
        }
        crate::fs::create_private_dir(directory)?;
        let temporary = directory.join(format!(".ipc-key.{}", uuid::Uuid::new_v4()));
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        std::fs::write(&temporary, key)?;
        // A hard link publishes the whole key at once, and never replaces one
        // another process published first.
        let linked = crate::fs::restrict_file(&temporary)
            .and_then(|()| std::fs::hard_link(&temporary, &file));
        let _ = std::fs::remove_file(&temporary);
        match linked {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        read().ok_or_else(|| io::Error::other("the IPC key could not be read"))
    }

    pub struct Listener {
        name: PathBuf,
        /// The instance the next client gets. The pipe lives while any
        /// instance does, so it vanishes with this process.
        next: NamedPipeServer,
    }

    impl Listener {
        /// Listens for `path`. Refuses a pipe any process already serves.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let name = PathBuf::from(pipe_name(path)?);
            let next = instance(&name, true)?;
            Ok(Self { name, next })
        }

        /// Cancelling this loses no client.
        pub async fn accept(&mut self) -> io::Result<Stream> {
            let connected = self.next.connect().await;
            // A fresh instance first, so there is always one to connect to.
            // A client that left before this point fails `connected`.
            let next = instance(&self.name, false)?;
            let stream = std::mem::replace(&mut self.next, next);
            connected?;
            Ok(Stream::Server(stream))
        }
    }

    fn instance(name: &Path, first: bool) -> io::Result<NamedPipeServer> {
        let private = Private::new(false)?;
        let mut attributes = private.attributes();
        // SAFETY: the attributes and the descriptor they point to outlive the
        // call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .in_buffer_size(BUFFER)
                .out_buffer_size(BUFFER)
                .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        let name = pipe_name(path)?;
        let mut tries = 0;
        loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => return Ok(Stream::Client(client)),
                // Every instance has a client until the listener adds one.
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && tries < BUSY_RETRIES =>
                {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[derive(Debug)]
    pub enum Stream {
        Client(NamedPipeClient),
        Server(NamedPipeServer),
    }

    /// Runs a poll method on whichever end this is.
    macro_rules! each {
        ($stream:expr, $end:ident => $call:expr) => {
            match $stream.get_mut() {
                Stream::Client($end) => {
                    let $end = Pin::new($end);
                    $call
                }
                Stream::Server($end) => {
                    let $end = Pin::new($end);
                    $call
                }
            }
        };
    }

    impl AsyncRead for Stream {
        fn poll_read(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match each!(self, end => end.poll_read(context, buffer)) {
                // The other end closed, which a socket reports as the end.
                Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
                    Poll::Ready(Ok(()))
                }
                polled => polled,
            }
        }
    }

    impl AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            context: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            each!(self, end => end.poll_write(context, bytes))
        }

        fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            each!(self, end => end.poll_flush(context))
        }

        fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            each!(self, end => end.poll_shutdown(context))
        }
    }

    /// Set once the write half is gone, and who to wake then.
    #[derive(Debug, Default)]
    struct Closed {
        closed: AtomicBool,
        reader: Mutex<Option<Waker>>,
    }

    #[derive(Debug)]
    pub struct ReadHalf {
        inner: tokio::io::ReadHalf<Stream>,
        state: Arc<Closed>,
    }

    /// Dropping it ends the connection. A pipe can't close one direction
    /// alone, so the read half then reports the end too, where a socket's
    /// would wait for the other side to close.
    #[derive(Debug)]
    pub struct WriteHalf {
        inner: tokio::io::WriteHalf<Stream>,
        state: Arc<Closed>,
    }

    pub fn split(stream: Stream) -> (ReadHalf, WriteHalf) {
        let (read, write) = tokio::io::split(stream);
        let state = Arc::<Closed>::default();
        let reader = ReadHalf {
            inner: read,
            state: Arc::clone(&state),
        };
        (
            reader,
            WriteHalf {
                inner: write,
                state,
            },
        )
    }

    impl AsyncRead for ReadHalf {
        fn poll_read(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let polled = Pin::new(&mut self.inner).poll_read(context, buffer);
            if polled.is_ready() {
                return polled;
            }
            *self
                .state
                .reader
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(context.waker().clone());
            // Checked after the waker is stored, so a drop in between is seen.
            if self.state.closed.load(Ordering::SeqCst) {
                return Poll::Ready(Ok(()));
            }
            Poll::Pending
        }
    }

    impl AsyncWrite for WriteHalf {
        fn poll_write(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.inner).poll_write(context, bytes)
        }

        fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(context)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(context)
        }
    }

    impl Drop for WriteHalf {
        fn drop(&mut self) {
            self.state.closed.store(true, Ordering::SeqCst);
            let waker = self
                .state
                .reader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    #[tokio::test]
    async fn a_listener_serves_clients_in_turn_and_refuses_a_second_listener() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("control.sock");
        assert_eq!(
            connect(&path).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let mut listener = Listener::bind(&path).unwrap();
        for _ in 0..3 {
            let (client, server) = tokio::join!(connect(&path), listener.accept());
            let (mut read, mut write) = split(client.unwrap());
            let mut server = server.unwrap();
            write.write_all(b"ping").await.unwrap();
            let mut four = [0; 4];
            server.read_exact(&mut four).await.unwrap();
            assert_eq!(&four, b"ping");
            server.write_all(b"pong").await.unwrap();
            drop(server);
            let mut text = Vec::new();
            read.read_to_end(&mut text).await.unwrap();
            assert_eq!(text, b"pong");
        }
        assert!(Listener::bind(&path).is_err());
        drop(listener);
        assert!(connect(&path).await.is_err());
        Listener::bind(&path).unwrap();
    }

    #[tokio::test]
    async fn dropping_the_write_half_ends_the_connection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("control.sock");
        let mut listener = Listener::bind(&path).unwrap();
        let (client, server) = tokio::join!(connect(&path), listener.accept());
        let (mut read, write) = split(client.unwrap());
        let reader = tokio::spawn(async move {
            let mut text = Vec::new();
            read.read_to_end(&mut text).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(write);
        let mut server = server.unwrap();
        let mut text = Vec::new();
        let ended = tokio::time::timeout(Duration::from_secs(5), server.read_to_end(&mut text));
        ended.await.unwrap().unwrap();
        drop(server);
        let ended = tokio::time::timeout(Duration::from_secs(5), reader);
        ended.await.unwrap().unwrap().unwrap();
    }
}
