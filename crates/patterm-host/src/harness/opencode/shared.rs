//! The OpenCode daemon client every OpenCode session in a host shares.
//!
//! OpenCode runs one daemon per machine for all its sessions, so a host
//! keeps one client for it: the first launch sets it up and later ones must
//! ask for the same daemon. Sessions hold the client; the slot only points
//! at it, so it goes when the last session stops. The daemon itself keeps
//! running: other clients' sessions use it too.

use std::sync::{Arc, Mutex, Weak};

use patterm_harness::opencode::{
    BridgeToken, DaemonConfig, InstalledMcp, McpInstall, OpenCodeDaemon, OpenCodeLaunch,
};
use patterm_protocol::harness_host;
use serde_json::Value;
use tokio::sync::watch;

use super::super::sessions::lock;

#[derive(Default)]
pub(in crate::harness) struct Slot {
    daemon: Mutex<Weak<Daemon>>,
    /// Kept between clients: the daemon keeps the servers they installed.
    installed_mcp: InstalledMcp,
}

/// One host generation's client for the daemon, while sessions use it.
pub(super) struct Daemon {
    spec: harness_host::OpenCodeDaemon,
    pub client: OpenCodeDaemon,
    /// The user's MCP servers as the latest launch gave them. The client
    /// reads them at each launch and each restore, so it never keeps them
    /// longer.
    servers: Arc<Mutex<Vec<(String, Value)>>>,
    /// Why the client is unusable, once it is. Every session on it fails.
    failed: watch::Sender<Option<String>>,
}

impl Slot {
    /// The client for `spec`: the running one, or a new one when none is.
    pub(super) fn daemon(
        &self,
        spec: &harness_host::OpenCodeDaemon,
    ) -> Result<Arc<Daemon>, String> {
        let mut slot = lock(&self.daemon);
        if let Some(daemon) = slot.upgrade().filter(|daemon| !daemon.is_failed()) {
            if daemon.spec != *spec {
                return Err(
                    "OpenCode sessions on one harness host must share the daemon settings of the first; restart the host to change them"
                        .into(),
                );
            }
            return Ok(daemon);
        }
        let token =
            BridgeToken::persistent(&spec.token_directory).map_err(|error| error.to_string())?;
        let servers = Arc::new(Mutex::new(Vec::new()));
        let source = {
            let (shim, socket, servers) = (spec.shim.clone(), spec.socket.clone(), servers.clone());
            Box::new(move || McpInstall {
                shim: shim.clone(),
                socket: socket.clone(),
                servers: lock(&servers).clone(),
            })
        };
        let mut config = DaemonConfig::new(
            spec.state_home.clone(),
            spec.home.clone(),
            spec.env.clone(),
            token,
            source,
        );
        config.installed_mcp = self.installed_mcp.clone();
        let daemon = Arc::new(Daemon {
            spec: spec.clone(),
            client: OpenCodeDaemon::new(config),
            servers,
            failed: watch::Sender::new(None),
        });
        *slot = Arc::downgrade(&daemon);
        Ok(daemon)
    }
}

impl Slot {
    /// Restarts the machine's OpenCode server, as the user asked. The client
    /// the host's sessions are on does it, whatever the request's settings,
    /// so their stream sees the restart and reconnects; with none, a client
    /// made for the request does it and goes with it.
    pub(in crate::harness) async fn restart(
        &self,
        request: harness_host::OpenCodeRestart,
    ) -> Result<String, String> {
        let live = lock(&self.daemon)
            .upgrade()
            .filter(|daemon| !daemon.is_failed());
        let daemon = match live {
            Some(daemon) => daemon,
            None => self.daemon(&request.daemon)?,
        };
        let held = daemon.clone();
        let executable = request.executable;
        // As for a launch: a panic leaves the client's state unknown.
        match tokio::spawn(async move { held.client.restart_service(&executable).await }).await {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => {
                daemon.fail("the shared OpenCode client failed");
                Err("the shared OpenCode client failed while restarting the server".into())
            }
        }
    }
}

impl Slot {
    /// The directory a native session records now, through the client the
    /// host's sessions are on, or one made for the request when there is
    /// none, which goes with it.
    pub(in crate::harness) async fn session_directory(
        &self,
        request: harness_host::OpenCodeSessionDirectory,
    ) -> Result<Option<std::path::PathBuf>, String> {
        let live = lock(&self.daemon)
            .upgrade()
            .filter(|daemon| !daemon.is_failed());
        let daemon = match live {
            Some(daemon) => daemon,
            None => self.daemon(&request.daemon)?,
        };
        daemon
            .client
            .session_directory(&request.executable, &request.cwd, &request.session_id)
            .await
            .map_err(|error| error.to_string())
    }
}

impl Daemon {
    /// Installs the launch's MCP servers and creates or resumes its native
    /// session. A launch shares the client's directory gates and caches,
    /// so one that panics leaves them unknown: the client is failed, with
    /// every session on it, and the next launch starts a new one.
    pub(super) async fn launch(
        self: &Arc<Self>,
        launch: OpenCodeLaunch,
        servers: Vec<(String, Value)>,
    ) -> Result<String, String> {
        *lock(&self.servers) = servers;
        let daemon = self.clone();
        match tokio::spawn(async move { daemon.client.launch(&launch).await }).await {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => {
                self.fail("the shared OpenCode client failed");
                Err("the shared OpenCode client failed; start the agent again".into())
            }
        }
    }

    pub(super) fn fail(&self, reason: &str) {
        self.failed.send_if_modified(|failed| {
            let first = failed.is_none();
            if first {
                *failed = Some(reason.to_owned());
            }
            first
        });
    }

    fn is_failed(&self) -> bool {
        self.failed.borrow().is_some()
    }

    /// Resolves with the reason once the client fails.
    pub(super) fn failed(&self) -> watch::Receiver<Option<String>> {
        self.failed.subscribe()
    }
}
