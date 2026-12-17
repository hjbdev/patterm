//! Per-session Antigravity controls. `session/load` restores agy's transcript
//! but not its model, reasoning or mode, so Patterm keeps them and applies
//! them again. Only preferences live here: never credentials or prompts.
//! The files are carried over at cutover (`harness/acp/settings/`), so the
//! name and shape stay as the TypeScript host wrote them.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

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

/// Reads the controls of a resumed native session. The stable file wins; only
/// when it is missing are older Rust per-session files under
/// `<data>/agents/<session>/settings/` considered, so a saved Ask policy is
/// not lost at the cutover. Links and unexpected entries are ignored.
pub(crate) fn read_resume(
    directory: &Path,
    session_id: &str,
) -> std::io::Result<(SavedControls, bool)> {
    match read_file(&path(directory, session_id)) {
        Ok(controls) => Ok((controls, false)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match legacy_path(directory, session_id)? {
                Some(legacy) => read_file(&legacy).map(|controls| (controls, true)),
                None => Ok((SavedControls::default(), false)),
            }
        }
        Err(error) => Err(error),
    }
}

fn read_file(path: &Path) -> std::io::Result<SavedControls> {
    let bytes = std::fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(std::io::Error::other)
}

fn legacy_path(directory: &Path, session_id: &str) -> std::io::Result<Option<PathBuf>> {
    let Some(agents) = legacy_agents_directory(directory) else {
        return Ok(None);
    };
    match std::fs::symlink_metadata(&agents) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(std::io::Error::other(
                "legacy Antigravity settings path is not a directory",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut chosen: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(&agents)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let settings = entry.path().join("settings");
        match std::fs::symlink_metadata(&settings) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let candidate = settings.join(name(session_id));
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_file() => {
                let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if chosen
                    .as_ref()
                    .is_none_or(|(at, path)| (modified, &candidate) > (*at, path))
                {
                    chosen = Some((modified, candidate));
                }
            }
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(chosen.map(|(_, path)| path))
}

// `<data>/harness/acp/settings` is the shared location; before it, the Rust
// server kept one copy in each Patterm session's files.
fn legacy_agents_directory(directory: &Path) -> Option<PathBuf> {
    if directory.file_name()? != "settings"
        || directory.parent()?.file_name()? != "acp"
        || directory.parent()?.parent()?.file_name()? != "harness"
    {
        return None;
    }
    let data = directory.parent()?.parent()?.parent()?;
    Some(data.join("agents"))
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
    let hex = hex::encode(Sha256::digest(session_id.as_bytes()));
    format!("{hex}.json")
}
