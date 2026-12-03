//! The credential OpenCode's shared MCP clients present to Patterm.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::Path;
use std::sync::Arc;

use uuid::Uuid;

use super::OpenCodeError;

/// The daemon runs one Patterm bridge and one helper per MCP server for all
/// of its sessions, so they carry this token instead of an agent's identity.
/// Patterm resolves the agent from the token plus the session id OpenCode
/// attaches to each tool call.
#[derive(Clone)]
pub struct BridgeToken(String);

impl BridgeToken {
    /// The token saved in Patterm's data directory, created on first use.
    /// Bridge clients the daemon already runs keep using it across a Patterm
    /// restart. The runtime lock serialises creation. It stays out of
    /// settings and exports.
    pub fn persistent(directory: &Path) -> Result<Self, OpenCodeError> {
        let path = directory.join("opencode-bridge-token");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
        match options.open(&path) {
            Ok(file) => read(file),
            Err(error) if error.kind() == ErrorKind::NotFound => create(&path),
            Err(error) => Err(unreadable(error)),
        }
    }

    pub fn matches(&self, candidate: &str) -> bool {
        self.0 == candidate
    }

    /// For `PATTERM_OPENCODE_BRIDGE` in the bridge's and helpers' environment.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn read(mut file: File) -> Result<BridgeToken, OpenCodeError> {
    let metadata = file.metadata().map_err(unreadable)?;
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: geteuid(2) takes no arguments and cannot fail.
        metadata.mode() & 0o077 == 0 && metadata.uid() == unsafe { libc::geteuid() }
    };
    #[cfg(not(unix))]
    let private = true;
    if !metadata.is_file() || !private {
        return Err(OpenCodeError::refused(
            "OpenCode bridge token must be an owner-only file",
        ));
    }
    let mut token = String::new();
    file.read_to_string(&mut token).map_err(unreadable)?;
    if Uuid::try_parse(&token).is_ok_and(|uuid| uuid.as_hyphenated().to_string() == token) {
        Ok(BridgeToken(token))
    } else {
        Err(OpenCodeError::refused(
            "Invalid saved OpenCode bridge token",
        ))
    }
}

fn create(path: &Path) -> Result<BridgeToken, OpenCodeError> {
    let token = Uuid::new_v4().to_string();
    let temporary = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temporary).and_then(|mut file| {
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(unreadable)?;
    Ok(BridgeToken(token))
}

fn unreadable(error: std::io::Error) -> OpenCodeError {
    OpenCodeError::Token(Arc::new(error))
}
