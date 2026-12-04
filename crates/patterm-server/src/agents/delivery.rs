//! Patterm's MCP server in each harness's own configuration (TypeScript
//! `McpDelivery`), and the private files an agent session launches with.
//!
//! The agent's identity is a credential: it never reaches a process's
//! arguments, where `ps` and the `processes` table show it. Claude,
//! Antigravity and OpenCode helpers read it from a 0600 file in the
//! session's private directory; Codex's driver writes its own copy and names
//! it in app-server's environment. The user's own MCP servers join each
//! configuration with the MCP hub (M7).

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::config::ServerConfig;

/// The helper's environment variables, as `patterm-mcp` reads them.
const SOCKET: &str = "PATTERM_MCP_SOCKET";
const IDENTITY_FILE: &str = "PATTERM_MCP_IDENTITY_FILE";
const CODE_MODE: &str = "PATTERM_MCP_CODEMODE";

/// Harnesses without native code mode: Patterm declares its core tools plus
/// `help` and `execute` to them.
pub fn uses_code_mode(harness: &str) -> bool {
    crate::mcp::code_mode::CODE_MODE_HARNESSES.contains(&harness)
}

/// A session's private directory, `<data>/agents/<session_id>`, 0700. It
/// holds the identity and MCP configs until the session is closed.
#[derive(Clone, Debug)]
pub struct SessionFiles {
    pub dir: PathBuf,
}

impl SessionFiles {
    pub fn create(config: &ServerConfig, session_id: &str) -> std::io::Result<Self> {
        let root = config.agents_dir();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        let dir = root.join(session_id);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    Ok(())
                } else {
                    Err(error)
                }
            })?;
        // A directory left by an earlier run keeps only its owner out.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(Self { dir })
    }

    /// The session's directory, if it was made.
    pub fn existing(config: &ServerConfig, session_id: &str) -> Self {
        Self {
            dir: config.agents_dir().join(session_id),
        }
    }

    pub fn identity_file(&self) -> PathBuf {
        self.dir.join("identity")
    }

    /// Writes the identity, owner-only, replacing any earlier one in one
    /// rename so a helper never reads half of it.
    pub fn write_identity(&self, identity: &str) -> std::io::Result<PathBuf> {
        let path = self.identity_file();
        replace_private(&path, identity.as_bytes())?;
        Ok(path)
    }

    pub fn remove(&self) {
        if let Err(error) = std::fs::remove_dir_all(&self.dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, dir = %self.dir.display(), "an agent session's files could not be removed");
        }
    }
}

/// The helper as each harness runs it.
#[derive(Clone, Debug)]
pub struct Helper {
    pub binary: PathBuf,
    pub socket: PathBuf,
}

impl Helper {
    pub fn of(config: &ServerConfig) -> Self {
        Self {
            binary: config.mcp_binary.clone(),
            socket: config.mcp_socket(),
        }
    }

    fn env(&self, identity_file: &Path) -> Value {
        json!({
            SOCKET: self.socket.to_string_lossy(),
            IDENTITY_FILE: identity_file.to_string_lossy(),
            CODE_MODE: "1",
        })
    }

    /// Claude's `--mcp-config` file, written owner-only beside the identity:
    /// Patterm's server, then the user's (`external`, already in Claude's
    /// form behind Patterm's shims). Patterm's own entry always wins.
    pub fn claude_config(
        &self,
        files: &SessionFiles,
        external: serde_json::Map<String, Value>,
    ) -> std::io::Result<PathBuf> {
        let mut servers = external;
        servers.insert(
            "patterm".to_owned(),
            json!({
                "command": self.binary.to_string_lossy(),
                "args": [],
                "env": self.env(&files.identity_file()),
            }),
        );
        let config = json!({ "mcpServers": servers });
        let path = files.dir.join("mcp.json");
        replace_private(&path, serde_json::to_string_pretty(&config)?.as_bytes())?;
        Ok(path)
    }

    /// Antigravity's `mcpServers`, as ACP's `session/new` takes them.
    pub fn agy_servers(&self, files: &SessionFiles) -> Vec<Value> {
        let env = [
            (SOCKET, self.socket.to_string_lossy().into_owned()),
            (
                IDENTITY_FILE,
                files.identity_file().to_string_lossy().into_owned(),
            ),
            (CODE_MODE, "1".to_owned()),
        ];
        vec![json!({
            "name": "patterm",
            "command": self.binary.to_string_lossy(),
            "args": [],
            "env": env.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>(),
        })]
    }

    /// Codex's `-c` overrides. They reach `ps`, so values come from
    /// app-server's environment by name: the socket and code mode from
    /// [`Helper::codex_env`], the identity file's path from the host.
    pub fn codex_config(&self) -> Vec<String> {
        vec![
            format!(
                "mcp_servers.patterm.command={}",
                toml_string(&self.binary.to_string_lossy())
            ),
            "mcp_servers.patterm.args=[]".to_owned(),
            "mcp_servers.patterm.tool_timeout_sec=600".to_owned(),
            format!(
                "mcp_servers.patterm.env_vars=[{}, {}, {}]",
                toml_string(SOCKET),
                toml_string(IDENTITY_FILE),
                toml_string(CODE_MODE)
            ),
        ]
    }

    /// What Codex's environment adds for the helper; the host adds the
    /// identity file's path.
    pub fn codex_env(&self) -> Vec<(String, String)> {
        vec![
            (
                SOCKET.to_owned(),
                self.socket.to_string_lossy().into_owned(),
            ),
            (CODE_MODE.to_owned(), "1".to_owned()),
        ]
    }
}

fn toml_string(value: &str) -> String {
    // TOML basic strings take JSON's escapes for every character JSON
    // escapes, as the TypeScript server relied on.
    Value::String(value.to_owned()).to_string()
}

/// Replaces `path` with an owner-only file holding `bytes`, in one rename.
pub(crate) fn replace_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("a private file needs a directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("a private file needs a name"))?;
    let temporary = directory.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}
