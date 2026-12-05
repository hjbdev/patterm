//! Runs an agent's command with secrets in its environment, for every
//! harness alike. Patterm starts it, so values never pass through the
//! agent's own shell, and masks them in the output before anything is kept
//! or returned. Also writes secrets into dotenv files (`secret_write`).

use std::collections::HashMap;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Serialize;
use tokio::io::AsyncReadExt as _;
use tokio::sync::Notify;

use super::fail;
use crate::error::AppResult;
use crate::paths::normalise;

/// Output kept per stream, after masking. A command that prints more keeps
/// its last part, where errors usually are.
const OUTPUT_LIMIT: usize = 64 * 1024;
/// Commands one session may run at once.
const RUNS_PER_SESSION: usize = 4;
pub const DEFAULT_RUN_SECONDS: u32 = 50;
pub const MAX_RUN_SECONDS: u32 = 600;

/// One variable for a command, and how its output names the value.
pub struct RunEnv {
    pub name: String,
    pub value: String,
    /// Shown in place of the value, such as `stripe_test` or
    /// `stripe_test url`.
    pub label: String,
    /// What to hide: the value, or a proxy URL's token.
    pub mask: String,
}

pub struct RunInput {
    pub session_id: String,
    pub command: String,
    pub cwd: PathBuf,
    pub env: Vec<RunEnv>,
    pub timeout_seconds: u32,
}

#[derive(Debug, Serialize)]
pub struct RunResult {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

/// What `secret_write` did: how git leaves the file out, or a warning.
pub struct Written {
    pub excluded: Option<String>,
    pub warning: Option<String>,
}

/// The commands running per session, each with the signal that ends it.
#[derive(Default)]
pub struct Runner {
    running: Mutex<HashMap<String, HashMap<u64, Arc<Notify>>>>,
    next: AtomicU64,
}

impl Runner {
    pub async fn run(&self, input: RunInput) -> AppResult<RunResult> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let abort = Arc::new(Notify::new());
        {
            let mut running = self.lock();
            let own = running.entry(input.session_id.clone()).or_default();
            if own.len() >= RUNS_PER_SESSION {
                return Err(fail(format!(
                    "At most {RUNS_PER_SESSION} secret_run commands run at once"
                )));
            }
            own.insert(id, Arc::clone(&abort));
        }
        // The MCP socket drops this future when the agent cancels the call
        // or disconnects, so the slot is given back on drop, and `run`
        // kills the command's group on drop.
        let _slot = Slot {
            runner: self,
            session_id: &input.session_id,
            id,
        };
        run(&input, &abort).await
    }

    /// Ends every command of the sessions for which `is_live` is false.
    pub fn stop(&self, is_live: impl Fn(&str) -> bool) {
        for (session, children) in self.lock().iter() {
            if is_live(session) {
                continue;
            }
            for abort in children.values() {
                abort.notify_one();
            }
        }
    }

    /// The sessions with commands running.
    pub fn sessions(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HashMap<u64, Arc<Notify>>>> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A command's place in its session's limit, given back when the run ends
/// or is dropped.
struct Slot<'a> {
    runner: &'a Runner,
    session_id: &'a str,
    id: u64,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut running = self.runner.lock();
        if let Some(own) = running.get_mut(self.session_id) {
            own.remove(&self.id);
            if own.is_empty() {
                running.remove(self.session_id);
            }
        }
    }
}

/// Kills a command's whole process group when dropped: when the run ends,
/// and when its caller stops waiting. Anything the command left running in
/// the background holds the secrets too.
struct Group(Option<i32>);

impl Drop for Group {
    fn drop(&mut self) {
        end_group(self.0);
    }
}

async fn run(input: &RunInput, abort: &Notify) -> AppResult<RunResult> {
    // The owner's login-shell environment, as a terminal has it.
    let base = crate::shell_environment::resolved().await;
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(&input.command)
        .current_dir(&input.cwd)
        .env_clear()
        // The command must not reach Patterm as the agent.
        .envs(base.iter().filter(|(key, _)| !key.starts_with("PATTERM_")))
        .envs(input.env.iter().map(|entry| (&entry.name, &entry.value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so the shell's children end with it.
        .process_group(0);
    // The error names only its code: some quote the environment.
    let mut child = command.spawn().map_err(|error| {
        fail(format!(
            "Could not start the command ({})",
            error_code(&error)
        ))
    })?;
    let group = child.id().and_then(|pid| i32::try_from(pid).ok());
    let _group = Group(group);
    let masks = mask_set(
        input
            .env
            .iter()
            .map(|entry| (entry.mask.as_str(), entry.label.as_str())),
    );
    let mut stdout = Masker::new(Arc::clone(&masks));
    let mut stderr = Masker::new(masks);
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let (mut out_buffer, mut err_buffer) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
    let deadline = tokio::time::sleep(Duration::from_secs(u64::from(input.timeout_seconds)));
    tokio::pin!(deadline);
    let mut timed_out = false;
    let mut aborted = false;
    let mut status = None;
    // A command that ran out of time or whose agent stopped ends, and so
    // does its output, which a child it left behind may hold open. The call
    // returns once the command has exited and its output closed.
    let status = loop {
        if out.is_none()
            && err.is_none()
            && let Some(status) = status
        {
            break status;
        }
        tokio::select! {
            read = read_some(&mut out, &mut out_buffer), if out.is_some() => match read {
                Some(bytes) => stdout.write(&out_buffer[..bytes]),
                None => out = None,
            },
            read = read_some(&mut err, &mut err_buffer), if err.is_some() => match read {
                Some(bytes) => stderr.write(&err_buffer[..bytes]),
                None => err = None,
            },
            exited = child.wait(), if status.is_none() => {
                status = Some(exited.map_err(|error| {
                    fail(format!("Could not start the command ({})", error_code(&error)))
                })?);
            }
            () = &mut deadline, if !aborted => {
                timed_out = true;
                aborted = true;
                end_group(group);
                (out, err) = (None, None);
            }
            () = abort.notified(), if !aborted => {
                aborted = true;
                end_group(group);
                (out, err) = (None, None);
            }
        }
    };
    end_group(group);
    let (stdout, stdout_dropped) = stdout.end();
    let (stderr, stderr_dropped) = stderr.end();
    Ok(RunResult {
        exit_code: status.code(),
        signal: status.signal().map(signal_name),
        timed_out,
        stdout,
        stderr,
        truncated: stdout_dropped || stderr_dropped,
    })
}

async fn read_some<R: tokio::io::AsyncRead + Unpin>(
    stream: &mut Option<R>,
    buffer: &mut [u8],
) -> Option<usize> {
    match stream.as_mut()?.read(buffer).await {
        Ok(0) | Err(_) => None,
        Ok(bytes) => Some(bytes),
    }
}

/// Kills the command's process group. It may already be gone.
fn end_group(group: Option<i32>) {
    if let Some(group) = group {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(group),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

fn signal_name(number: i32) -> String {
    nix::sys::signal::Signal::try_from(number)
        .map_or_else(|_| number.to_string(), |signal| signal.as_str().to_owned())
}

/// An error's code as Node names it, such as `ENOENT`.
fn error_code(error: &std::io::Error) -> String {
    error.raw_os_error().map_or_else(
        || "invalid input".to_owned(),
        |code| format!("{:?}", nix::errno::Errno::from_raw(code)),
    )
}

/// Raw and common encodings of each value, longest first: the value, its
/// `encodeURIComponent`, base64 and JSON-escaped forms. Forms under four
/// characters are left alone.
pub fn mask_set<'a>(entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Arc<Vec<Mask>> {
    let mut masks: Vec<Mask> = Vec::new();
    for (value, label) in entries {
        let text = format!("[secret:{label}]").into_bytes();
        let json = serde_json::to_string(value).unwrap_or_default();
        let json = json
            .strip_prefix('"')
            .and_then(|json| json.strip_suffix('"'))
            .unwrap_or_default()
            .to_owned();
        for form in [
            value.to_owned(),
            encode_uri_component(value),
            BASE64.encode(value),
            json,
        ] {
            if form.encode_utf16().count() >= 4
                && !masks.iter().any(|mask| mask.needle == form.as_bytes())
            {
                masks.push(Mask {
                    needle: form.into_bytes(),
                    label: text.clone(),
                });
            }
        }
    }
    // Stable, so equal lengths keep their order.
    masks.sort_by_key(|mask| std::cmp::Reverse(mask.needle.len()));
    Arc::new(masks)
}

pub struct Mask {
    needle: Vec<u8>,
    label: Vec<u8>,
}

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Collects a stream's output, masks values in it, and keeps the last
/// [`OUTPUT_LIMIT`] bytes. It masks as it goes, holding back the last few
/// bytes, which may be the start of a value split across writes, so
/// nothing kept ever holds a value.
pub struct Masker {
    masks: Arc<Vec<Mask>>,
    carry: Vec<u8>,
    kept: std::collections::VecDeque<u8>,
    dropped: bool,
    keep: usize,
}

impl Masker {
    pub fn new(masks: Arc<Vec<Mask>>) -> Self {
        let keep = masks
            .iter()
            .map(|mask| mask.needle.len().saturating_sub(1))
            .max()
            .unwrap_or(0);
        Self {
            masks,
            carry: Vec::new(),
            kept: std::collections::VecDeque::new(),
            dropped: false,
            keep,
        }
    }

    pub fn write(&mut self, chunk: &[u8]) {
        let mut input = std::mem::take(&mut self.carry);
        input.extend_from_slice(chunk);
        let text = self.mask(input);
        let cut = text.len().saturating_sub(self.keep);
        self.append(&text[..cut]);
        self.carry = text[cut..].to_vec();
    }

    /// The kept output as text, and whether any was dropped.
    pub fn end(mut self) -> (String, bool) {
        let carry = std::mem::take(&mut self.carry);
        self.append(&carry);
        let bytes: Vec<u8> = self.kept.into_iter().collect();
        (String::from_utf8_lossy(&bytes).into_owned(), self.dropped)
    }

    fn append(&mut self, bytes: &[u8]) {
        self.kept.extend(bytes);
        if self.kept.len() > OUTPUT_LIMIT {
            let over = self.kept.len() - OUTPUT_LIMIT;
            self.kept.drain(..over);
            self.dropped = true;
        }
    }

    fn mask(&self, input: Vec<u8>) -> Vec<u8> {
        let mut text = input;
        for mask in self.masks.iter() {
            let Some(mut at) = find(&text, &mask.needle, 0) else {
                continue;
            };
            let mut replaced = Vec::with_capacity(text.len());
            let mut from = 0;
            loop {
                replaced.extend_from_slice(&text[from..at]);
                replaced.extend_from_slice(&mask.label);
                from = at + mask.needle.len();
                match find(&text, &mask.needle, from) {
                    Some(next) => at = next,
                    None => break,
                }
            }
            replaced.extend_from_slice(&text[from..]);
            text = replaced;
        }
        text
    }
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < from + needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

/// `target` from the agent's working folder: an absolute path as it is,
/// a relative one resolved against `cwd` as Node's `path.resolve` does.
pub fn place(cwd: Option<&str>, target: Option<&str>) -> AppResult<PathBuf> {
    if let Some(target) = target.filter(|target| Path::new(target).is_absolute()) {
        return Ok(PathBuf::from(target));
    }
    let Some(cwd) = cwd else {
        return Err(fail(
            "Your session has no working folder; give an absolute path",
        ));
    };
    Ok(normalise(&Path::new(cwd).join(target.unwrap_or("."))))
}

/// Writes `NAME=value` lines into a dotenv file, replacing ones already
/// there, with mode 0600, and keeps it out of git.
pub async fn write(file: &Path, entries: &[(String, String)]) -> AppResult<Written> {
    let shown = file.display();
    // A symlink would put the secret in a file the git checks never see.
    match tokio::fs::symlink_metadata(file).await {
        Ok(meta) if meta.file_type().is_symlink() => return Err(symlink_refusal(file)),
        Ok(meta) if !meta.is_file() => return Err(fail(format!("{shown} is not a file"))),
        _ => {}
    }
    let mut lines: Vec<String> = match read_no_follow(file).await {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
            if lines.last().is_some_and(String::is_empty) {
                lines.pop();
            }
            lines
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => {
            return Err(symlink_refusal(file));
        }
        Err(error) => return Err(io_failure(file, &error)),
    };
    for (name, value) in entries {
        let line = format!("{name}={}", dotenv_quote(value));
        let pattern = regex::Regex::new(&format!(r"^(export\s+)?{name}\s*="))?;
        match lines.iter().position(|text| pattern.is_match(text)) {
            Some(at) => lines[at] = line,
            None => lines.push(line),
        }
    }
    if let Some(folder) = file.parent() {
        tokio::fs::create_dir_all(folder)
            .await
            .map_err(|error| io_failure(folder, &error))?;
    }
    let mut text = lines.join("\n");
    text.push('\n');
    // Git leaves the file out before any secret is in it.
    let written = exclude_from_git(file).await?;
    let target = file.to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || write_in_place(&target, text.as_bytes()))
        .await
        .map_err(std::io::Error::other)
        .and_then(|outcome| outcome)
        .map_err(|error| io_failure(file, &error))?;
    match outcome {
        Placed::Written => Ok(written),
        Placed::Symlink => Err(symlink_refusal(file)),
        Placed::NotAFile => Err(fail(format!("{shown} is not a file"))),
        Placed::NotOurs => Err(fail(format!("{shown} belongs to another user"))),
        Placed::Linked => Err(fail(format!(
            "{shown} has other hard links, which would hold the secret too; write to a file of its own"
        ))),
        Placed::Mode => Err(fail(format!("Could not make {shown} private to you"))),
    }
}

/// How `write_in_place` went.
enum Placed {
    Written,
    Symlink,
    NotAFile,
    NotOurs,
    Linked,
    Mode,
}

fn symlink_refusal(file: &Path) -> crate::error::AppError {
    fail(format!(
        "{} is a symlink; write to the file it points to",
        file.display()
    ))
}

/// The file's bytes, refusing (ELOOP) rather than following a symlink.
async fn read_no_follow(file: &Path) -> std::io::Result<Vec<u8>> {
    let file = file.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        let mut bytes = Vec::new();
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(file)?
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Writes `text` into `target` in place, through one handle opened
/// without following symlinks. A new file is created 0600; an existing
/// one must be a regular file of ours, and is made 0600, and checked,
/// before it is emptied and written, so the secret is never in a file
/// others can open from then on. A file with other hard links is refused.
/// Someone who already had it open for reading keeps that handle: the mode
/// guards later opens only.
fn write_in_place(target: &Path, text: &[u8]) -> std::io::Result<Placed> {
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt as _;
    let open = |create: bool| {
        let mut options = std::fs::OpenOptions::new();
        options
            .write(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC);
        if create {
            options.create_new(true).mode(0o600);
        }
        options.open(target)
    };
    let opened = match open(false) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match open(true) {
            // Created meanwhile: open it as an existing file.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => open(false),
            other => other,
        },
        other => other,
    };
    let mut out = match opened {
        Ok(out) => out,
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => return Ok(Placed::Symlink),
        Err(error) if error.raw_os_error() == Some(nix::libc::EISDIR) => {
            return Ok(Placed::NotAFile);
        }
        Err(error) => return Err(error),
    };
    let meta = out.metadata()?;
    if !meta.is_file() {
        return Ok(Placed::NotAFile);
    }
    if meta.uid() != nix::unistd::geteuid().as_raw() {
        return Ok(Placed::NotOurs);
    }
    // Another name for the same file would get the secret too, and Git
    // checked only this one.
    if meta.nlink() > 1 {
        return Ok(Placed::Linked);
    }
    // fchmod on the handle, which also makes a new file's mode exact
    // whatever the umask.
    out.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    if out.metadata()?.mode() & 0o7777 != 0o600 {
        return Ok(Placed::Mode);
    }
    out.set_len(0)?;
    out.write_all(text)?;
    out.sync_all()?;
    Ok(Placed::Written)
}

fn io_failure(path: &Path, error: &std::io::Error) -> crate::error::AppError {
    fail(format!("{}: {}", error_code(error), path.display()))
}

fn dotenv_quote(value: &str) -> String {
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./:@+-".contains(c))
    {
        return value.to_owned();
    }
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

/// Keeps a written secrets file out of commits, unless git already tracks
/// it, which the agent must sort out with the owner.
async fn exclude_from_git(file: &Path) -> AppResult<Written> {
    let none = Written {
        excluded: None,
        warning: None,
    };
    let folder = file.parent().unwrap_or(Path::new("/"));
    // Git runs in the file's folder, so its pathspecs are the file name.
    // The exclude entry is from the top, built from git's own prefix for
    // the folder.
    let Some(prefix) = git(folder, &["rev-parse", "--show-prefix"]).await else {
        return Ok(none);
    };
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let relative = format!("{prefix}{name}");
    if git(folder, &["ls-files", "--error-unmatch", "--", &name])
        .await
        .is_some()
    {
        return Ok(Written {
            excluded: None,
            warning: Some(format!(
                "git tracks {relative}; the secret will be committed unless it is untracked"
            )),
        });
    }
    if git(folder, &["check-ignore", "-q", "--", &name])
        .await
        .is_some()
    {
        return Ok(Written {
            excluded: Some("existing ignore rules".to_owned()),
            warning: None,
        });
    }
    let Some(exclude) = git(folder, &["rev-parse", "--git-path", "info/exclude"]).await else {
        return Err(fail("git could not name its exclude file"));
    };
    // Relative to the folder git ran in.
    let exclude = normalise(&folder.join(exclude));
    if let Some(parent) = exclude.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_failure(parent, &error))?;
    }
    let current = tokio::fs::read_to_string(&exclude)
        .await
        .unwrap_or_default();
    let entry = format!("/{}", gitignore_literal(&relative));
    if !current.split('\n').any(|line| line == entry) {
        let lead = if !current.is_empty() && !current.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let addition = format!("{lead}{entry}\n");
        let path = exclude.clone();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)?
                .write_all(addition.as_bytes())
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|written| written)
        .map_err(|error| io_failure(&exclude, &error))?;
    }
    if git(folder, &["check-ignore", "-q", "--", &name])
        .await
        .is_none()
    {
        return Ok(Written {
            excluded: None,
            warning: Some(format!(
                "git does not ignore {relative}; keep it out of commits yourself"
            )),
        });
    }
    Ok(Written {
        excluded: Some(".git/info/exclude".to_owned()),
        warning: None,
    })
}

/// A git command's trimmed output, or `None` when it fails.
async fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let output = tokio::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A path as a gitignore pattern that matches only itself.
fn gitignore_literal(relative: &str) -> String {
    let mut escaped = String::with_capacity(relative.len());
    for c in relative.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '?') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    if escaped.starts_with(['!', '#']) {
        escaped.insert(0, '\\');
    }
    if let Some(stripped) = escaped.strip_suffix(' ') {
        escaped = format!("{stripped}\\ ");
    }
    escaped
}
