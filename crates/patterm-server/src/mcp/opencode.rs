//! OpenCode's shared bridge. One OpenCode daemon serves every OpenCode
//! agent in a directory through one Patterm MCP helper, so its calls carry
//! the daemon's bridge token and the OpenCode session ID instead of an
//! agent's identity (TypeScript `OpenCodeServerService.resolveIdentity`).
//!
//! The harness host creates the token in the data directory when it first
//! starts OpenCode; the server only reads it.

use std::fs::OpenOptions;
use std::io::Read as _;
use std::path::Path;

use laravel::db;
use serde_json::Value;

use crate::config::ServerConfig;
use crate::database::APP_READ;
use crate::mcp::refused;

const INVALID: &str = "Invalid OpenCode bridge identity";

/// The agent identity behind an OpenCode tool call: the session must belong
/// to exactly one running Patterm agent.
pub async fn identity(
    token: Option<&Value>,
    session_id: Option<&Value>,
) -> laravel::Result<String> {
    let config = laravel::resolve::<ServerConfig>().await?;
    let token = token.and_then(Value::as_str);
    let session_id = session_id
        .and_then(Value::as_str)
        .filter(|id| id.starts_with("ses"));
    let (Some(token), Some(session_id)) = (token, session_id) else {
        return Err(refused(INVALID));
    };
    if !saved_token(&config.data_dir).is_some_and(|saved| saved == token) {
        return Err(refused(INVALID));
    }
    #[derive(db::FromRow)]
    struct Row {
        mcp_identity: String,
    }
    let identities = db::connection(APP_READ)?
        .query(
            "select sessions.mcp_identity from sessions
             join processes on processes.id = sessions.process_id
             where sessions.harness = 'opencode' and sessions.resume_id = ?
               and sessions.exited_at is null and processes.status = 'running'
               and sessions.mcp_identity is not null",
        )
        .bind(session_id)
        .select_as::<Row>()
        .await?;
    match identities.as_slice() {
        [row] => Ok(row.mcp_identity.clone()),
        _ => Err(refused(
            "OpenCode session is not attached to one active Patterm agent",
        )),
    }
}

/// Whether `token` is the bridge's, for its catalogue requests.
pub async fn is_bridge(token: Option<&Value>) -> laravel::Result<bool> {
    let config = laravel::resolve::<ServerConfig>().await?;
    Ok(token
        .and_then(Value::as_str)
        .is_some_and(|token| saved_token(&config.data_dir).is_some_and(|saved| saved == token)))
}

/// The saved token, when the file is this user's alone and holds a UUID.
fn saved_token(data_dir: &Path) -> Option<String> {
    let path = data_dir.join("opencode-bridge-token");
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, nix::libc::O_NOFOLLOW);
    let mut file = options.open(&path).ok()?;
    let metadata = file.metadata().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != nix::unistd::geteuid().as_raw() {
            tracing::warn!("the OpenCode bridge token is not an owner-only file");
            return None;
        }
    }
    if !metadata.is_file() {
        return None;
    }
    let mut token = String::new();
    file.read_to_string(&mut token).ok()?;
    uuid::Uuid::try_parse(&token)
        .ok()
        .filter(|uuid| uuid.as_hyphenated().to_string() == token)
        .map(|_| token)
}
