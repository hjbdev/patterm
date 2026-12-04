//! Patterm's bridge and the user's MCP servers, installed per directory
//! through the daemon's runtime API.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hyper::Method;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::task::JoinSet;

use super::transport::{Cli, component, location};
use super::{MCP_UNAVAILABLE, OpenCodeError, Shared, rows, text};
use crate::lock;

/// What a directory gets, as a launch would install it now.
pub struct McpInstall {
    /// Patterm's MCP shim as a stdio command.
    pub shim: Vec<String>,
    /// The socket the shim reaches Patterm on, `PATTERM_MCP_SOCKET`.
    pub socket: String,
    /// The user's servers as OpenCode MCP configs, by name. A helper among
    /// them carries the bridge token, never an agent's identity: the daemon
    /// runs one for every session.
    pub servers: Vec<(String, Value)>,
}

pub type McpSource = Box<dyn Fn() -> McpInstall + Send + Sync>;

/// The bridge's server name. One Patterm has one MCP socket, so every
/// session it launches shares the name.
pub fn bridge_name(socket: &str) -> String {
    let digest = hex(&Sha256::digest(socket.as_bytes()));
    format!("patterm_{}", &digest[..12])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Shared {
    /// A directory's bridge and MCP clients are shared, so launches and
    /// restores in it run one at a time: a later one reuses the first's
    /// installation instead of racing a second connect.
    pub(super) async fn in_directory<T>(&self, cwd: &Path, task: impl Future<Output = T>) -> T {
        let gate = lock(&self.state)
            .directories
            .entry(cwd.to_owned())
            .or_default()
            .clone();
        let result = {
            let _held = gate.lock().await;
            task.await
        };
        let mut state = lock(&self.state);
        // The map's reference and this one: nobody else is waiting.
        if Arc::strong_count(&gate) == 2 {
            state.directories.remove(cwd);
        }
        result
    }

    /// OpenCode drops a directory's services after an idle hour and boots
    /// them again from the user's own config, without Patterm's bridge and
    /// servers. A prompt restores them first, or fails before sending. The
    /// check waits behind any launch or restore in the directory, so it
    /// never sees a half-finished installation. OpenCode could still drop
    /// the directory between this check and the send; its sweep runs once a
    /// minute, so that is left to the next prompt.
    pub(super) async fn ensure_mcp(
        &self,
        launched: &Cli,
        session: &str,
    ) -> Result<(), OpenCodeError> {
        let restore = async {
            // `session_move` serves the session from another directory, which
            // never had the tools, so the check runs where the session is
            // now. A session that cannot be read is checked where it was
            // launched.
            let info = self
                .get(launched, &format!("/api/session/{}", component(session)))
                .await
                .unwrap_or_default();
            let moved = text(&info["data"]["location"], "directory")
                .map(Path::new)
                .filter(|located| *located != launched.cwd && located.exists());
            let at = Cli {
                executable: launched.executable.clone(),
                cwd: moved.unwrap_or(&launched.cwd).to_owned(),
            };
            self.in_directory(&at.cwd, async {
                let install = (self.config.mcp)();
                if self.mcp_ready(&at, &install).await? {
                    return Ok(());
                }
                // What was installed before is gone, whatever the cache says.
                lock(&self.state)
                    .installed_mcp
                    .retain(|(directory, _), _| *directory != at.cwd);
                let failed = self.install_mcp(&at, &install, false).await?;
                if failed.is_empty() {
                    return Ok(());
                }
                Err(OpenCodeError::refused(format!(
                    "{} did not reconnect; fix or turn {} off in Patterm's MCP settings",
                    failed.join(", "),
                    if failed.len() == 1 { "it" } else { "them" }
                )))
            })
            .await
        };
        restore.await.map_err(|error| match error {
            OpenCodeError::Command {
                definitive: true, ..
            } => error,
            error => OpenCodeError::definitive(format!("{MCP_UNAVAILABLE} ({error})")),
        })
    }

    // The bridge is connected and every server Patterm installs is there
    // and was connected. A server OpenCode itself reports as failed is left
    // as at launch; a disabled one is Patterm's staged config that never
    // connected.
    async fn mcp_ready(&self, at: &Cli, install: &McpInstall) -> Result<bool, OpenCodeError> {
        let listed = self.mcp_statuses(at).await?;
        let status = |name: &str| status(&listed, name);
        Ok(status(&bridge_name(&install.socket)) == Some("connected")
            && install
                .servers
                .iter()
                .all(|(name, _)| status(name).is_some_and(|status| status != "disabled")))
    }

    async fn mcp_statuses(&self, at: &Cli) -> Result<Value, OpenCodeError> {
        self.get(at, &format!("/api/mcp?{}", location(&at.cwd)))
            .await
    }

    /// Installs the bridge and the user's servers in a directory and
    /// connects them. Runs inside the directory's queue. Returns the user's
    /// servers that did not install; the bridge must.
    pub(super) async fn install_mcp(
        &self,
        at: &Cli,
        install: &McpInstall,
        reconnect: bool,
    ) -> Result<Vec<String>, OpenCodeError> {
        let Some(shared) = self.this.upgrade() else {
            return Err(OpenCodeError::refused("OpenCode client was closed"));
        };
        let bridge = bridge_name(&install.socket);
        let query = location(&at.cwd);
        // Servers are staged disabled: configuration writes share a native
        // lock, so a handshake inside one would hold up every other write.
        // Tools stay directly listed, outside OpenCode's code mode.
        let staged = json!({ "config": {
            "type": "local", "command": install.shim, "disabled": true, "codemode": false,
            "environment": {
                "PATTERM_MCP_SOCKET": install.socket,
                "PATTERM_OPENCODE_BRIDGE": self.config.token.as_str(),
            },
        } });
        // The bridge is missing when the daemon has not seen this directory
        // since it started, or has dropped the directory's services since.
        let before = self.mcp_statuses(at).await?;
        let dropped = status(&before, &bridge).is_none();
        self.api(
            at,
            Method::PUT,
            &format!("/api/experimental/mcp/{bridge}?{query}"),
            Some(staged),
        )
        .await?;

        let mut failed = Vec::new();
        let mut pending = Vec::new();
        for (name, config) in &install.servers {
            let key = (at.cwd.clone(), name.clone());
            let digest = hex(&Sha256::digest(config.to_string().as_bytes()));
            let route = format!("/api/experimental/mcp/{}", component(name));
            let changed = dropped || lock(&self.state).installed_mcp.get(&key) != Some(&digest);
            if changed {
                let mut config = config.clone();
                if let Some(config) = config.as_object_mut() {
                    config.insert("disabled".into(), Value::Bool(true));
                    // A bridge to a user's server answers only to the bridge
                    // token, which stays with the host.
                    let runs_shim = config
                        .get("command")
                        .and_then(Value::as_array)
                        .and_then(|command| command.first())
                        .and_then(Value::as_str)
                        .is_some_and(|first| {
                            install.shim.first().is_some_and(|shim| shim == first)
                        });
                    if runs_shim
                        && let Some(environment) = config
                            .entry("environment")
                            .or_insert_with(|| json!({}))
                            .as_object_mut()
                    {
                        environment.insert(
                            "PATTERM_OPENCODE_BRIDGE".into(),
                            Value::String(self.config.token.as_str().to_owned()),
                        );
                    }
                }
                let put = self
                    .api(
                        at,
                        Method::PUT,
                        &format!("{route}?{query}"),
                        Some(json!({ "config": config })),
                    )
                    .await;
                if put.is_err() {
                    lock(&self.state).installed_mcp.remove(&key);
                    failed.push(name.clone());
                    continue;
                }
            }
            if changed || reconnect {
                pending.push((name.clone(), key, digest, route));
            }
        }

        let listed = self.mcp_statuses(at).await?;
        // Handshakes overlap: only the connect calls run concurrently.
        let mut connects = JoinSet::new();
        for (name, key, digest, route) in pending {
            // An empty Patterm cache does not mean the native client is new:
            // an unchanged disabled PUT leaves a surviving connection
            // untouched.
            let connect = reconnect || status(&listed, &name) == Some("disabled");
            let (shared, at, route) = (
                shared.clone(),
                at.clone(),
                format!("{route}/connect?{query}"),
            );
            connects.spawn(async move {
                let connected =
                    !connect || shared.api(&at, Method::POST, &route, None).await.is_ok();
                (name, key, digest, connected)
            });
        }
        let bridged = self.connect_bridge(at, &bridge, &listed).await;
        while let Some(Ok((name, key, digest, connected))) = connects.join_next().await {
            let mut state = lock(&self.state);
            if connected {
                state.installed_mcp.insert(key, digest);
            } else {
                state.installed_mcp.remove(&key);
                failed.push(name);
            }
        }
        bridged.map(|()| failed)
    }

    async fn connect_bridge(
        &self,
        at: &Cli,
        bridge: &str,
        listed: &Value,
    ) -> Result<(), OpenCodeError> {
        let query = location(&at.cwd);
        let mut listed = listed.clone();
        for attempt in 0.. {
            if attempt > 0 {
                listed = self.mcp_statuses(at).await?;
            }
            match status(&listed, bridge) {
                Some("connected") => return Ok(()),
                Some("disabled") if attempt == 0 => {
                    self.api(
                        at,
                        Method::POST,
                        &format!("/api/experimental/mcp/{bridge}/connect?{query}"),
                        None,
                    )
                    .await?;
                }
                Some("pending") if attempt < 20 => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                other => {
                    return Err(OpenCodeError::refused(format!(
                        "OpenCode MCP bridge did not connect ({})",
                        other.unwrap_or("missing")
                    )));
                }
            }
        }
        Ok(())
    }
}

fn status<'a>(listed: &'a Value, name: &str) -> Option<&'a str> {
    rows(listed)
        .iter()
        .find(|server| server["name"] == name)
        .map(|server| server["status"]["status"].as_str().unwrap_or_default())
}
