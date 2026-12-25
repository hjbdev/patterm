//! Protocol drivers for the agent CLIs Patterm hosts.
//!
//! Each driver owns one native CLI process and the protocol state today's
//! Integrated host keeps across server reconnects: pending prompts the user
//! must answer, prompt delivery, turn and status, and the CLI's controls.
//! Callers send typed commands and receive typed native events, each stamped
//! with a revision. A driver's `snapshot()` carries the revision it reflects,
//! so a reconnecting reader applies only later events.
//!
//! Drivers know nothing of Patterm's transcript model, database or server.

pub mod acp;
#[cfg(unix)]
pub mod auto_summary;
pub mod claude;
pub mod codex;
pub mod elicitation;
mod goals;
mod ndjson;
pub mod opencode;
pub mod projection;
pub mod task_output;

pub use ndjson::Capture;

/// Host sandbox credentials that must never reach supervised harness CLIs.
pub const STRIPPED_SANDBOX_ENV_VARS: &[&str] =
    &["SPRITES_TOKEN", "FLY_API_TOKEN", "PATTERM_SPRITES_TOKEN"];

/// Whether an environment variable carries host sandbox credentials that must
/// be scrubbed from child harness environments.
pub fn is_stripped_sandbox_env(key: &str) -> bool {
    STRIPPED_SANDBOX_ENV_VARS
        .iter()
        .any(|name| name.eq_ignore_ascii_case(key))
}

/// A driver event with the revision that orders it against snapshots.
#[derive(Debug, Clone)]
pub struct Event<T> {
    pub revision: u64,
    pub event: T,
}

/// Whether the CLI has acknowledged a prompt Patterm sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Accepted,
    Unknown,
}

/// One account quota window.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitReading {
    pub used_percent: f64,
    pub resets_at: Option<std::time::SystemTime>,
    /// Dates the reading, so an idle session's old quota cannot pass for new.
    pub observed_at: std::time::SystemTime,
}

/// Asked just before each attempt to send, so a prompt edited or withdrawn
/// while it waited goes out as it is now, or not at all.
pub type AdmitGuard = Box<dyn FnMut() -> Admission + Send>;

pub enum Admission {
    /// Send this text.
    Send(String),
    /// The user withdrew the message.
    Dropped,
    /// Whoever was to read a relayed message no longer waits for it.
    Revoked,
}

/// How the user answered an elicitation form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormAction {
    Accept,
    Decline,
    Cancel,
}

impl FormAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }
}

/// How the user answered a permission prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionReply {
    Once,
    Always,
    /// Optional feedback goes back to the model (Claude only).
    Reject(Option<String>),
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // State stays consistent between statements, so a panic elsewhere never
    // leaves it half-updated in a way that matters more than losing the agent.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Insertion-ordered set that forgets its oldest entries past a cap, for ids
/// a long session would otherwise accumulate without bound.
#[derive(Debug, Default)]
struct BoundedSet {
    order: std::collections::VecDeque<String>,
    items: std::collections::HashSet<String>,
}

impl BoundedSet {
    const CAP: usize = 1000;

    fn insert(&mut self, value: &str) {
        if self.items.contains(value) {
            self.order.retain(|item| item != value);
        } else {
            self.items.insert(value.to_owned());
        }
        self.order.push_back(value.to_owned());
        while self.order.len() > Self::CAP {
            if let Some(oldest) = self.order.pop_front() {
                self.items.remove(&oldest);
            }
        }
    }

    fn contains(&self, value: &str) -> bool {
        self.items.contains(value)
    }
}

/// Writes a file only its owner can read: context, memory and settings can
/// carry private conversation text.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Creates an owner-only `directory` if needed, then replaces `name` inside
/// it with an owner-only file in one rename, so no reader sees it half
/// written.
fn replace_private(
    directory: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)?;
    let destination = directory.join(name);
    let temporary = directory.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    let written =
        write_private(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, &destination));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map(|()| destination)
}

impl From<patterm_protocol::harness_host::PermissionReply> for PermissionReply {
    fn from(reply: patterm_protocol::harness_host::PermissionReply) -> Self {
        use patterm_protocol::harness_host::PermissionReply as Wire;
        match reply {
            Wire::Once => Self::Once,
            Wire::Always => Self::Always,
            Wire::Reject { message } => Self::Reject(message),
        }
    }
}

impl From<patterm_protocol::harness_host::FormAction> for FormAction {
    fn from(action: patterm_protocol::harness_host::FormAction) -> Self {
        use patterm_protocol::harness_host::FormAction as Wire;
        match action {
            Wire::Accept => Self::Accept,
            Wire::Decline => Self::Decline,
            Wire::Cancel => Self::Cancel,
        }
    }
}
