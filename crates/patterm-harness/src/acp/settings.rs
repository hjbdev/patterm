//! Per-session Antigravity controls. `session/load` restores agy's transcript
//! but not its model, reasoning or mode, so Patterm keeps them and applies
//! them again. Only preferences live here: never credentials or prompts.
//! The files are carried over at cutover (`harness/acp/settings/`), so the
//! name and shape stay as the TypeScript host wrote them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedControls {
    /// `Some(None)` is a saved "none", written as null: restoring it applies
    /// nothing, where an absent value lets the launch choose.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_policy: Option<McpPolicy>,
}

// Keeps a null apart from a missing field.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Whether agy's Auto mode approves calls to the MCP servers Patterm gave it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpPolicy {
    #[default]
    Allow,
    Ask,
}

pub(crate) fn read(directory: &Path, session_id: &str) -> std::io::Result<SavedControls> {
    match std::fs::read(path(directory, session_id)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SavedControls::default()),
        Err(error) => Err(error),
    }
}

pub(crate) fn write(
    directory: &Path,
    session_id: &str,
    controls: &SavedControls,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(controls).map_err(std::io::Error::other)?;
    crate::replace_private(directory, &name(session_id), &bytes).map(drop)
}

fn path(directory: &Path, session_id: &str) -> PathBuf {
    directory.join(name(session_id))
}

fn name(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{hex}.json")
}
