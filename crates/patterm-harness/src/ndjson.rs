//! A CLI child process that speaks newline-delimited JSON on stdio.

use std::fs::File;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWriteExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// Debug-only record of every line to and from a CLI. Lines carry
/// conversation text, so nothing is recorded unless a path is given, and the
/// file is created owner-only.
#[derive(Debug, Clone)]
pub struct Capture(pub PathBuf);

/// What the child produced, in the order each stream produced it.
pub(crate) enum Output {
    Line(String),
    /// A stdout line longer than the limit; its bytes were dropped.
    Oversized,
    Stderr(String),
    Exited(Option<i32>),
}

pub(crate) struct Child {
    pid: Option<u32>,
    #[cfg(unix)]
    group: bool,
    writer: mpsc::UnboundedSender<String>,
    exited: Arc<AtomicBool>,
    capture: Option<Arc<Mutex<File>>>,
    #[cfg(not(unix))]
    kill: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl Child {
    /// Spawns `command` with piped stdio. `sink` sees every output event;
    /// it runs on the reader tasks, so it must not block. With `group`, the
    /// CLI leads its own process group and [`Child::terminate`] signals the
    /// whole group, for CLIs whose helpers must not outlive them.
    pub fn spawn(
        mut command: Command,
        group: bool,
        max_line: usize,
        capture: Option<&Capture>,
        sink: impl Fn(Output) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Windows ends only the CLI itself, not its tree: a known gap.
        #[cfg(not(unix))]
        let _ = group;
        #[cfg(unix)]
        if group {
            command.process_group(0);
        }
        let capture = capture.map(open_capture).transpose()?;
        let mut child = command.spawn()?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(std::io::Error::other("child stdio was not piped"));
        };
        let sink = Arc::new(sink);
        let exited = Arc::new(AtomicBool::new(false));

        let (writer, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(mut line) = lines.recv().await {
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let out = sink.clone();
        let recorded = capture.clone();
        tokio::spawn(read_lines(stdout, max_line, move |line| {
            if let (Some(file), Output::Line(text)) = (&recorded, &line) {
                record(file, '<', text);
            }
            out(line);
        }));
        let err = sink.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    err(Output::Stderr(line));
                }
            }
        });

        #[cfg(not(unix))]
        let (kill, mut killed) = tokio::sync::oneshot::channel::<()>();
        let done = exited.clone();
        tokio::spawn(async move {
            #[cfg(not(unix))]
            let status = tokio::select! {
                status = child.wait() => status,
                _ = &mut killed => { let _ = child.start_kill(); child.wait().await }
            };
            #[cfg(unix)]
            let status = child.wait().await;
            done.store(true, Ordering::SeqCst);
            sink(Output::Exited(status.ok().and_then(|status| status.code())));
        });

        Ok(Self {
            pid,
            #[cfg(unix)]
            group,
            writer,
            exited,
            capture,
            #[cfg(not(unix))]
            kill: Mutex::new(Some(kill)),
        })
    }

    /// Queues one line for stdin. False once stdin has closed.
    pub fn send(&self, line: String) -> bool {
        if let Some(file) = &self.capture {
            record(file, '>', &line);
        }
        self.writer.send(line).is_ok()
    }

    pub fn writable(&self) -> bool {
        !self.writer.is_closed() && !self.exited.load(Ordering::SeqCst)
    }

    /// Asks the CLI to exit. Its own children are its to end: on POSIX only
    /// the CLI process is signalled, as today.
    pub fn terminate(&self) {
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid.and_then(|pid| libc::pid_t::try_from(pid).ok()) {
            // SAFETY: kill(2) touches no memory. The pid is our child's; it is
            // reaped just before `exited` is set, a window too short for reuse.
            unsafe {
                libc::kill(if self.group { -pid } else { pid }, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        if let Some(kill) = crate::lock(&self.kill).take() {
            let _ = kill.send(());
        }
    }
}

fn open_capture(capture: &Capture) -> std::io::Result<Arc<Mutex<File>>> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(Arc::new(Mutex::new(options.open(&capture.0)?)))
}

fn record(file: &Mutex<File>, direction: char, line: &str) {
    let _ = writeln!(crate::lock(file), "{direction} {line}");
}

async fn read_lines(stream: impl AsyncRead + Unpin, max_line: usize, emit: impl Fn(Output)) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let buffer = match reader.fill_buf().await {
            Ok([]) | Err(_) => return,
            Ok(buffer) => buffer,
        };
        let (chunk, end) = match buffer.iter().position(|byte| *byte == b'\n') {
            Some(index) => (&buffer[..index], Some(index + 1)),
            None => (buffer, None),
        };
        if !oversized {
            line.extend_from_slice(chunk);
            if line.len() > max_line {
                oversized = true;
                line = Vec::new();
                emit(Output::Oversized);
            }
        }
        let consumed = end.unwrap_or(buffer.len());
        reader.consume(consumed);
        if end.is_some() {
            if !oversized {
                let text = String::from_utf8_lossy(&line);
                if !text.trim().is_empty() {
                    emit(Output::Line(text.trim().to_owned()));
                }
            }
            line.clear();
            oversized = false;
        }
    }
}
