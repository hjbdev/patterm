//! The harness role: Integrated agent sessions, each a driver and its
//! projection, served over the role's socket (`patterm_protocol::harness_host`).
//!
//! One controller at a time, as with terminals: the server. While it's
//! connected, every session it subscribed to streams its events. A
//! controller that falls 8 MiB behind is disconnected, never buffered
//! further; it reconnects and resubscribes from snapshots.

mod acp;
mod claude;
mod codex;
mod common;
mod opencode;
mod sessions;
mod socket;

use std::path::Path;

use anyhow::{Result, bail};

/// A refused `harness.start`, with the reason the server needs to tell
/// apart a launch it can retry differently. The message is for people.
#[derive(Debug)]
pub(super) struct StartRefusal {
    pub message: String,
    /// A stable [`harness_host`](patterm_protocol::harness_host) reason,
    /// never shown to users.
    pub reason: Option<&'static str>,
}

impl StartRefusal {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason: None,
        }
    }

    pub fn reasoned(message: impl Into<String>, reason: &'static str) -> Self {
        Self {
            message: message.into(),
            reason: Some(reason),
        }
    }
}

/// Serves the harness role until it's drained and empty or stopped.
pub fn run(socket: &Path, host_id: &str) -> Result<()> {
    if host_id.is_empty()
        || host_id.len() > 64
        || !host_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        bail!("host ID must contain 1–64 ASCII letters, digits, hyphens, or underscores");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("harness")
        .build()?;
    runtime.block_on(socket::serve(socket, host_id))
}
